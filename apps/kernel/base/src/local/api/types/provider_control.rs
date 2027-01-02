use super::*;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchProviderRunRequest {
    pub session_id: String,
    pub agent_id: Option<String>,
    pub adapter_key: String,
    pub provider: String,
    pub account_profile: String,
    pub model: String,
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub native_tui: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_checkpoint_binding: Option<crate::provider::NativeCheckpointBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchProviderRunsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<usize>,
    pub launches: Vec<LaunchProviderRunRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRunBatchLaunchResult {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub provider_run: PublicProviderRun,
    #[serde(default)]
    pub reused: bool,
}

/// What the person, or an agent above, decides for an agent stopped by the provider's usage limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UsageLimitStopAction {
    /// Resume when usage is back.
    ResumeWhenBack,
    /// Leave the agent stopped.
    NotNow,
    /// Take back an armed resume.
    Cancel,
    /// Move the turn to another account of the same provider and go on now.
    ContinueOn { account_profile: String },
}

/// When a settings change takes effect in the agent's provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsApplies {
    /// The agent was idle, or its provider takes the setting in place.
    #[default]
    Now,
    /// The running turn goes on in a new provider process at its next finished step.
    AtStepBoundary,
    /// The provider cannot go on in a new process: the next turn starts with the change.
    AtTurnEnd,
}

impl SettingsApplies {
    pub fn is_now(&self) -> bool {
        *self == Self::Now
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAgentConfigRequest {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    #[serde(default)]
    pub clear_execution_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    #[serde(default)]
    pub clear_permission_level: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    #[serde(default)]
    pub clear_max_context_tokens: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub clear_workspace_id: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(default)]
    pub clear_worktree_id: bool,
    /// The agent's lasting instructions; given alone, an empty text removes them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Settles the agent's usage-limit stop; given alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<UsageLimitStopAction>,
    /// Why an agent asked for the change; shown with the change in history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetAgentSettingsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub agent: String,
}

/// The settings an owner can inspect, including on a sub-agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettings {
    pub id: String,
    pub session_id: String,
    pub agent_ref: String,
    pub alias: Option<String>,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub account_profile: String,
    pub execution_mode_override: Option<AgentExecutionMode>,
    pub permission_level_override: Option<AgentPermissionLevel>,
    pub worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_profile: Option<crate::agent::PendingAgentProfile>,
    /// The agent's lasting instructions with who changed them last; room lists leave them out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<crate::agent::AgentInstructions>,
}

impl AgentSettings {
    pub(crate) fn of(
        agent: &crate::agent::AgentInstance,
        instructions: Option<crate::agent::AgentInstructions>,
    ) -> Self {
        Self {
            instructions,
            id: agent.id().to_string(),
            session_id: agent.session_id().to_string(),
            agent_ref: agent.agent_ref().to_string(),
            alias: agent.alias().map(str::to_string),
            provider: agent.provider().to_string(),
            model: agent.model().map(str::to_string),
            effort: agent.effort().map(str::to_string),
            service_tier: agent.service_tier().map(str::to_string),
            account_profile: agent.provider_account_profile().to_string(),
            execution_mode_override: agent.execution_mode_override(),
            permission_level_override: agent.permission_level_override(),
            worktree_id: agent.worktree_id().map(str::to_string),
            pending_profile: agent.pending_profile().cloned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAgentProfileRequest {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub clear_effort: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_service_tier: bool,
    /// Why an agent asked for the change; shown with the change in history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentSubstituteAction {
    Add {
        provider: String,
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_profile: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_id: Option<String>,
    },
    Remove {
        index: usize,
    },
    Move {
        from_index: usize,
        to_index: usize,
    },
    Clear {},
    SetTimeout {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAgentSubstitutesRequest {
    pub session_id: String,
    pub agent_id: String,
    pub action: AgentSubstituteAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderRunRequest {
    pub provider_run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProviderRunSelectionRequest {
    pub session_id: String,
    pub provider_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default)]
    pub clear_variant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderCatalogRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional provider-profile overrides. Providers omitted here resolve to
    /// the owner's registered default; values are stable registry profile IDs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub account_profiles: BTreeMap<String, String>,
    #[serde(default)]
    pub execution_location: ProviderCatalogExecutionLocation,
}

impl Default for GetProviderCatalogRequest {
    fn default() -> Self {
        Self {
            provider: None,
            account_profiles: BTreeMap::new(),
            execution_location: ProviderCatalogExecutionLocation::Local,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderCatalogExecutionLocation {
    Local,
    Worker { kernel_ref: String },
    Slice { slice_ref: String },
}

impl Default for ProviderCatalogExecutionLocation {
    fn default() -> Self {
        Self::Local
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderCommandCatalogsRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderAuthStatusRequest {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartProviderLoginRequest {
    pub provider: String,
    pub account_profile: String,
    /// Optional client-selected enrollment method (public names such as
    /// `device_code` or `terminal`). `None` keeps the provider's historical
    /// default. Validated against what the provider adapter supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderLoginStatusRequest {
    pub login_id: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendProviderLoginInputRequest {
    pub login_id: String,
    pub data_base64: String,
}

impl std::fmt::Debug for SendProviderLoginInputRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SendProviderLoginInputRequest")
            .field("login_id", &self.login_id)
            .field("data_base64", &"[REDACTED]")
            .finish()
    }
}

/// Types the value of one Vault entry into the running API-key login. The
/// value never leaves the kernel: neither the request nor its answer carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendProviderLoginVaultEntryRequest {
    pub login_id: String,
    pub credential_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelProviderLoginRequest {
    pub login_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderLoginProcessState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLoginStatus {
    pub provider: String,
    pub account_profile: String,
    pub login_id: String,
    pub state: ProviderLoginProcessState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction: Option<crate::session::RuntimeInteraction>,
    /// Ephemeral PTY output. It is never written to durable state or logs.
    pub terminal_output_base64: String,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
}

impl std::fmt::Debug for ProviderLoginStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderLoginStatus")
            .field("provider", &self.provider)
            .field("account_profile", &self.account_profile)
            .field("login_id", &self.login_id)
            .field("state", &self.state)
            .field("message", &self.message)
            .field("interaction", &self.interaction)
            .field("terminal_output_base64", &"[REDACTED]")
            .field("started_at_ms", &self.started_at_ms)
            .field("updated_at_ms", &self.updated_at_ms)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogoutProviderRequest {
    pub provider: String,
    pub account_profile: String,
    /// Also revoke the login at the provider. Without it, a login shared with other machines is
    /// only removed here, because revoking ends the session on every machine holding it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub end_everywhere: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListProviderAccountProfilesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetProviderAccountProfileRequest {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateProviderAccountProfileRequest {
    pub provider: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProviderAccountProfileRequest {
    pub provider: String,
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportNativeProviderAccountProfileRequest {
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameProviderAccountProfileRequest {
    pub provider: String,
    pub account_profile: String,
    pub label: String,
    /// Propagate this rename to the same account on the owner's other machines.
    #[serde(default)]
    pub everywhere: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProviderAccountClaudeModeRequest {
    pub provider: String,
    pub account_profile: String,
    pub claude_mode: crate::account_profile::ClaudeAccountMode,
    /// Propagate this Claude mode change to the same account on the owner's other machines.
    #[serde(default)]
    pub everywhere: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetDefaultProviderAccountProfileRequest {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshProviderAccountProfileRequest {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveProviderAccountProfileRequest {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteProviderAccountProfileDataRequest {
    pub provider: String,
    pub account_profile: String,
    pub confirmation_profile_id: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProviderAccountCredentialRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub provider: String,
    pub account_profile: String,
    pub value: String,
    #[serde(default)]
    pub run: bool,
    #[serde(default)]
    pub overwrite: bool,
}

impl std::fmt::Debug for SetProviderAccountCredentialRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SetProviderAccountCredentialRequest")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("provider", &self.provider)
            .field("account_profile", &self.account_profile)
            .field("value", &"[REDACTED]")
            .field("run", &self.run)
            .field("overwrite", &self.overwrite)
            .finish()
    }
}

impl Drop for SetProviderAccountCredentialRequest {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.value);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListProviderProcessesRequest {
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeardownProviderProcessesRequest {
    pub provider: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// MP-08 / MP-10 / MP-11: public hashes for rare client inventory reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCatalogRevisions {
    pub provider_accounts: String,
    pub provider_catalog: String,
    pub provider_commands: String,
    pub terminal_commands: String,
}

/// MP-08 / MP-10: only catalogs whose content hash differs are returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetClientCatalogSnapshotRequest {
    #[serde(default)]
    pub scope: GetProviderCatalogRequest,
    pub known: Option<ClientCatalogRevisions>,
    /// Optional IANA time zone of the owner's screen (e.g. "Europe/Madrid").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_time_zone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientCatalogSnapshot {
    pub revisions: ClientCatalogRevisions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_accounts: Option<Vec<crate::account_profile::ProviderAccountProfile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_catalog: Option<crate::provider::OpenCodeProviderCatalog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_commands:
        Option<std::collections::BTreeMap<String, crate::provider::ProviderCommandCatalog>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_commands: Option<super::TerminalCommandCatalog>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyProviderAccountToKernelRequest {
    pub provider: String,
    pub account_profile: String,
    pub operation_id: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    #[serde(default)]
    pub replace: bool,
}

/// A receiving kernel discovers only metadata for eligible, independently owned copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListProviderAccountCopyOffersRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyProviderAccountFromKernelRequest {
    pub provider: String,
    pub account_profile: String,
    pub operation_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopSessionProcessesRequest {
    pub session_id: String,
    pub target: crate::runtime::process_resources::ProcessControlTarget,
}

/// Start now: a command waiting for room starts whatever the room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSessionProcessNowRequest {
    pub session_id: String,
    pub process_id: String,
}
