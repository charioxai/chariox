// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};

pub const DEFAULT_LOCAL_USER_ID: &str = "local";

pub fn default_session_owner_user_id() -> String {
    DEFAULT_LOCAL_USER_ID.to_string()
}

pub fn default_session_members() -> Vec<SessionMember> {
    vec![SessionMember::local()]
}

fn default_session_invite_max_uses() -> Option<u32> {
    Some(1)
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollaborationLevel {
    Private,
    Transparent,
    Full,
}

impl Default for CollaborationLevel {
    fn default() -> Self {
        Self::Private
    }
}

impl CollaborationLevel {
    pub fn can_view_agent_trace(self) -> bool {
        matches!(self, Self::Transparent | Self::Full)
    }

    pub fn can_view_agent_parameters(self) -> bool {
        matches!(self, Self::Full)
    }

    pub fn can_prompt_agent_directly(self) -> bool {
        matches!(self, Self::Full)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAgentDefaults {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
}

impl Default for SessionAgentDefaults {
    fn default() -> Self {
        Self {
            provider: "default".to_string(),
            model: None,
            effort: None,
            effort_inherited: false,
            service_tier: None,
            account_profile: None,
            execution_mode: None,
            permission_level: None,
        }
    }
}

impl SessionAgentDefaults {
    pub fn new(provider: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            ..Self::default()
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_effort(mut self, effort: impl Into<String>) -> Self {
        self.effort = Some(effort.into());
        self.effort_inherited = false;
        self
    }

    pub fn with_effort_inherited(mut self, inherited: bool) -> Self {
        self.effort_inherited = inherited && self.effort.is_some();
        self
    }

    pub fn with_service_tier(mut self, service_tier: impl Into<String>) -> Self {
        let value = service_tier.into();
        let trimmed = value.trim();
        self.service_tier = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }

    pub fn with_account_profile(mut self, account_profile: impl Into<String>) -> Self {
        self.account_profile = Some(account_profile.into());
        self
    }

    pub fn with_execution_mode(
        mut self,
        execution_mode: crate::provider::AgentExecutionMode,
    ) -> Self {
        self.execution_mode = Some(execution_mode);
        self
    }

    pub fn with_permission_level(
        mut self,
        permission_level: crate::provider::AgentPermissionLevel,
    ) -> Self {
        self.permission_level = Some(permission_level);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_subscribe: bool,
    /// When true, create the Room with no initial default idle agent so the caller can spawn
    /// only the specific agent(s) it needs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_default_agent: bool,
    pub workspace_id: String,
    pub worktree_id: String,
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_defaults: Option<SessionAgentDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
    #[serde(default)]
    pub metaagent: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default = "default_session_owner_user_id")]
    pub owner_user_id: String,
    #[serde(default)]
    pub project_selection: super::SessionProjectSelection,
    /// Steps the kernel runs on the new Room after creating it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<super::RoomSetupRequest>,
    #[serde(skip)]
    pub default_project_name_hint: Option<String>,
    /// The Room agent that asked for this Room. The kernel sets it from the verified caller; it is never on the wire.
    #[serde(skip)]
    pub created_by_agent_id: Option<String>,
    /// Row 1134: the assistant whose thread this hidden Room hosts. Set by `CreateAssistant`, never on the wire.
    #[serde(skip)]
    pub assistant: Option<super::SessionAssistant>,
}

impl CreateSessionRequest {
    pub fn new(workspace_id: impl Into<String>, worktree_id: impl Into<String>) -> Self {
        Self {
            no_subscribe: false,
            no_default_agent: false,
            workspace_id: workspace_id.into(),
            worktree_id: worktree_id.into(),
            alias: None,
            agent_defaults: None,
            slice_ref: None,
            kernel_ref: None,
            worktree_placement: None,
            workspace_live_sync_mode: None,
            metaagent: false,
            hidden: false,
            owner_user_id: default_session_owner_user_id(),
            project_selection: super::SessionProjectSelection::Default {},
            setup: None,
            default_project_name_hint: None,
            created_by_agent_id: None,
            assistant: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    pub fn with_hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    pub fn with_agent_defaults(mut self, agent_defaults: SessionAgentDefaults) -> Self {
        self.agent_defaults = Some(agent_defaults);
        self
    }

    pub fn with_slice_ref(mut self, slice_ref: impl Into<String>) -> Self {
        self.slice_ref = Some(slice_ref.into());
        self
    }

    pub fn with_kernel_ref(mut self, kernel_ref: impl Into<String>) -> Self {
        self.kernel_ref = Some(kernel_ref.into());
        self
    }

    pub fn with_worktree_placement(
        mut self,
        placement: crate::agent::GitWorktreePlacement,
    ) -> Self {
        self.worktree_placement = Some(placement);
        self
    }

    pub fn with_workspace_live_sync_mode(
        mut self,
        mode: crate::config::WorkspaceLiveSyncMode,
    ) -> Self {
        self.workspace_live_sync_mode = Some(mode);
        self
    }

    pub fn with_setup(mut self, setup: super::RoomSetupRequest) -> Self {
        self.setup = Some(setup);
        self
    }

    pub fn with_no_default_agent(mut self, no_default_agent: bool) -> Self {
        self.no_default_agent = no_default_agent;
        self
    }

    pub fn with_metaagent(mut self, metaagent: bool) -> Self {
        self.metaagent = metaagent;
        self
    }

    pub fn with_owner_user_id(mut self, owner_user_id: impl Into<String>) -> Self {
        self.owner_user_id = owner_user_id.into();
        self
    }

    pub fn with_project_selection(
        mut self,
        project_selection: super::SessionProjectSelection,
    ) -> Self {
        self.project_selection = project_selection;
        self
    }

    pub fn with_default_project_name_hint(mut self, name: Option<String>) -> Self {
        self.default_project_name_hint = name;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMember {
    user_id: String,
    joined_at_ms: u64,
    invited_by_user_id: Option<String>,
    #[serde(default)]
    collaboration_level: CollaborationLevel,
}

impl SessionMember {
    pub fn new(
        user_id: impl Into<String>,
        joined_at_ms: u64,
        invited_by_user_id: Option<String>,
        collaboration_level: CollaborationLevel,
    ) -> Self {
        Self {
            user_id: user_id.into(),
            joined_at_ms,
            invited_by_user_id,
            collaboration_level,
        }
    }

    pub fn local() -> Self {
        Self::new(DEFAULT_LOCAL_USER_ID, 0, None, CollaborationLevel::Private)
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn joined_at_ms(&self) -> u64 {
        self.joined_at_ms
    }

    pub fn invited_by_user_id(&self) -> Option<&str> {
        self.invited_by_user_id.as_deref()
    }

    pub fn collaboration_level(&self) -> CollaborationLevel {
        self.collaboration_level
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInvite {
    invite_id: String,
    session_id: String,
    created_by_user_id: String,
    created_at_ms: u64,
    expires_at_ms: Option<u64>,
    #[serde(default = "default_session_invite_max_uses")]
    max_uses: Option<u32>,
    #[serde(default)]
    used_count: u32,
    revoked_at_ms: Option<u64>,
    #[serde(default)]
    collaboration_level: CollaborationLevel,
}

impl SessionInvite {
    pub fn new(
        invite_id: impl Into<String>,
        session_id: impl Into<String>,
        created_by_user_id: impl Into<String>,
        created_at_ms: u64,
        expires_at_ms: Option<u64>,
        max_uses: Option<u32>,
        collaboration_level: CollaborationLevel,
    ) -> Self {
        Self {
            invite_id: invite_id.into(),
            session_id: session_id.into(),
            created_by_user_id: created_by_user_id.into(),
            created_at_ms,
            expires_at_ms,
            max_uses,
            used_count: 0,
            revoked_at_ms: None,
            collaboration_level,
        }
    }

    pub fn invite_id(&self) -> &str {
        &self.invite_id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn created_by_user_id(&self) -> &str {
        &self.created_by_user_id
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn expires_at_ms(&self) -> Option<u64> {
        self.expires_at_ms
    }

    pub fn max_uses(&self) -> Option<u32> {
        self.max_uses
    }

    pub fn used_count(&self) -> u32 {
        self.used_count
    }

    pub fn revoked_at_ms(&self) -> Option<u64> {
        self.revoked_at_ms
    }

    pub fn collaboration_level(&self) -> CollaborationLevel {
        self.collaboration_level
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked_at_ms.is_some()
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires_at_ms| expires_at_ms <= now_ms)
    }

    pub fn is_exhausted(&self) -> bool {
        self.max_uses
            .is_some_and(|max_uses| self.used_count >= max_uses)
    }

    pub fn mark_used(&mut self) {
        self.used_count = self.used_count.saturating_add(1);
    }

    pub fn revoke(&mut self, revoked_at_ms: u64) {
        self.revoked_at_ms = Some(revoked_at_ms);
    }
}
