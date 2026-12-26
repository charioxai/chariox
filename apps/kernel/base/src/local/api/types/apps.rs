use super::*;

/// Builds source on this kernel; filesystem watching belongs to the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginAppDevPushRequest {
    pub session_id: String,
    pub request_id: String,
    pub directory: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDevPushRequest {
    pub session_id: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppDevPushFailureCode {
    SourceUnavailable,
    BuildFailed,
    InstallFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginAppPublisherEnrollmentRequest {
    pub session_id: String,
    pub request_id: String,
    pub publisher_id: String,
    pub key_id: String,
    pub public_key_base64: String,
    /// Exact decimal revision; kept as text across JavaScript transports.
    pub expected_revision: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppPublisherEnrollmentRequest {
    pub request_id: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppPublisherEnrollmentPhase {
    Pending,
    Approved,
    Denied,
    Cancelled,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPublisherEnrollmentSummary {
    pub request_id: String,
    pub phase: AppPublisherEnrollmentPhase,
    pub publisher_id: String,
    pub key_id: String,
    pub key_fingerprint: String,
    /// Historical approval only; later revocation can supersede this revision.
    pub approved_revision: Option<String>,
    pub interaction_id: Option<String>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginAppInstallRequest {
    #[serde(default)]
    pub source: chariox_app_runtime::installation::channel::AcquisitionSource,
    pub session_id: String,
    pub request_id: String,
    pub upload_handle: String,
    pub expected_package_digest: String,
}
/// Replaces the release of the caller's installation, fenced on the
/// generation the caller read; progress uses the install operation requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginAppUpdateRequest {
    #[serde(default)]
    pub source: chariox_app_runtime::installation::channel::AcquisitionSource,
    pub session_id: String,
    pub request_id: String,
    pub installation_id: String,
    pub expected_generation: String,
    pub upload_handle: String,
    pub expected_package_digest: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInstallOperationRequest {
    pub request_id: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppInstallOperationPhase {
    Preparing,
    AwaitingApproval,
    /// Protocol 381: approved and waiting to start, usually for a free App
    /// worker slot (at most four Apps run at once).
    Queued,
    Starting,
    Committed,
    Cancelled,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppInstallOperationSummary {
    pub request_id: String,
    pub phase: AppInstallOperationPhase,
    pub installation_id: Option<String>,
    pub generation: Option<String>,
    /// Expected upload digest while preparing; authority requires verification.
    pub package_digest: String,
    pub interaction_id: Option<String>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListAppInstallationsRequest {
    /// A collaborator sees only Apps bound to this Room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub after: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInstallationRequest {
    pub installation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginAppPackageUploadRequest {
    pub request_id: String,
    pub expected_size: u64,
    pub sha256: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutAppPackageUploadChunkRequest {
    pub handle: String,
    pub offset: u64,
    pub data_base64: String,
    pub chunk_sha256: String,
}

impl std::fmt::Debug for PutAppPackageUploadChunkRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PutAppPackageUploadChunkRequest")
            .field("handle", &self.handle)
            .field("offset", &self.offset)
            .field("encoded_bytes", &self.data_base64.len())
            .field("chunk_sha256", &self.chunk_sha256)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppPackageUploadRequest {
    pub handle: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPackageUploadSummary {
    pub handle: String,
    pub phase: AppPackageUploadPhase,
    pub expected_size: u64,
    pub accepted_bytes: u64,
    pub sha256: String,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppPackageUploadPhase {
    Receiving,
    Finalized,
    Aborted,
}

/// Client projection only. Approval handles and host paths remain private.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppReleaseSummary {
    pub version: String,
    pub publisher_id: String,
    pub package_digest: String,
    pub schema_version: u32,
    /// The signed manifest's `displayName`; clients fall back to `app_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The signed manifest's icon as a PNG or SVG `data:` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Signed window mode (`single` | `multiple`) from `manifest.ui.windowMode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mode: Option<chariox_app_package::WindowMode>,
    /// Signed deep-link patterns (`chariox-app://` and optional HTTPS matchers) from `manifest.ui.links`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<chariox_app_package::UiLinkPattern>,
    /// Whether this release declares a UI view; false for headless/background Apps.
    #[serde(default = "default_has_view", skip_serializing_if = "is_true")]
    pub has_view: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppInstallationSummary {
    pub channel: chariox_app_runtime::installation::channel::InstallationChannel,
    pub dev_room_id: Option<String>,
    pub installation_id: String,
    pub app_id: String,
    /// Decimal strings preserve generations beyond JavaScript's safe integers.
    pub generation: String,
    pub active_release: Option<AppReleaseSummary>,
    /// `display_name` and `icon` of the active release, for list rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Signed `window_mode` and `links` of the active release, for desktop/Room launch & link matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mode: Option<chariox_app_package::WindowMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<chariox_app_package::UiLinkPattern>,
    /// Whether the active (or retained) release declares a UI view; false for background Apps.
    #[serde(default = "default_has_view", skip_serializing_if = "is_true")]
    pub has_view: bool,
    pub pending_generation: Option<String>,
    pub admission_paused: bool,
    /// Protocol 363: an uninstalled installation that still holds its data; an
    /// update of it reinstalls the App into that data.
    pub data_kept: bool,
    /// Protocol 1101 (row 2350): the installed active release uses an older App
    /// contract and cannot run until updated to a compatible release.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_update: bool,
    /// The outgoing events its active release declares, so a notification picker can list them.
    /// Filled by `ListAppInstallations` and `GetAppInstallation`; empty without an active release.
    #[serde(default)]
    pub events: Vec<AppEventSummary>,
    /// What agents can do with this App, as its active release declares it, and the switch each
    /// group stands at. Filled with `events`; absent when it declares none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_groups: Vec<AppAgentGroup>,
}

fn default_has_view() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEventSummary {
    pub name: String,
    /// The payload schema's title, or the event name.
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppUpdateSummary {
    pub base_generation: String,
    pub generation: String,
    pub release: AppReleaseSummary,
    pub phase: AppUpdatePhase,
    pub decision: AppCapabilityDecisionStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppUpdatePhase {
    Staged,
    Quiescing,
    Prepared,
    Committed,
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCapabilityDecisionStatus {
    Pending,
    Approved,
    Declined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRequestErrorCode {
    InvalidRequest,
    Unauthorized,
    NotFound,
    Busy,
    LimitExceeded,
    Conflict,
    DigestMismatch,
    StorageUnavailable,
    /// Protocol 416: this command identity was evicted; it must never execute again.
    ReceiptExpired,
    /// The publisher id belongs to the kernel (`local_dev`, the Apps pushed
    /// from a developer Room); it cannot be enrolled as a publisher.
    ReservedPublisher,
    /// Only the person can do this; an agent asked.
    PersonOnly,
    /// Protocol 1101 (row 2350): the installed active release targets an older
    /// App contract than this kernel runs and must be updated first.
    AppUpdateRequired,
}

/// Protocol 345: owner-scoped App worker control. The kernel derives the
/// owner; requests cannot name an owner, generation or host path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppWorkerRequest {
    pub installation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppWorkerAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlAppWorkerRequest {
    pub installation_id: String,
    pub action: AppWorkerAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppWorkerPhase {
    NotStarted,
    Starting,
    Running,
    /// Stopped while idle; the next use starts it on demand.
    Dormant,
    Stopped,
    Failed,
    /// Automatic restarts are exhausted; an explicit start clears quarantine.
    Quarantined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppWorkerSummary {
    pub installation_id: String,
    pub phase: AppWorkerPhase,
    /// False after a user stop; on-demand use does not restart it.
    pub enabled: bool,
    pub failure: Option<String>,
    pub updated_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListAppAutomationsRequest {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Protocol 345: App automations route one App event to one workflow endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigureAppAutomationRequest {
    pub installation_id: String,
    pub automation_id: String,
    /// Zero creates; replacements name the current revision.
    pub expected_revision: u64,
    pub event_name: String,
    pub session_id: String,
    pub publication_ref: String,
    pub queue_ref: Option<String>,
    pub scheduled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisableAppAutomationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub installation_id: String,
    pub automation_id: String,
    pub expected_revision: u64,
}

/// Protocol 1011: stops an App automation delivering without ending it. The
/// owner resumes it with `ConfigureAppAutomation`, which checks its target again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseAppAutomationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub installation_id: String,
    pub automation_id: String,
    pub expected_revision: u64,
}

/// Protocol 348: the App's own `log.write` entries, oldest first, after an
/// optional sequence (for paging and following).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAppLogsRequest {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppLogEntrySummary {
    pub sequence: String,
    pub at_ms: u64,
    pub level: String,
    pub message: String,
    pub fields: serde_json::Value,
}

/// Protocol 353: routes one external event type to an App's declared
/// incoming (or both-direction) event. The route grants the App nothing else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAppInboxRouteRequest {
    pub installation_id: String,
    pub route_id: String,
    pub event_name: String,
    pub source_event_type: String,
    pub source_event_version: u32,
    /// Protocol 358: the owner's event generator connection that feeds the
    /// route. The kernel checks it with the generator and subscribes to
    /// `source_event_type` there; without it only `TestAppInboxRoute` feeds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<AppInboxConnection>,
}

/// Protocol 359: lets one installation act through one of the owner's event
/// generator connections, within the actions its signed manifest declares.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAppConnectionRequest {
    pub installation_id: String,
    pub generator_id: String,
    pub connection_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAppConnectionRequest {
    pub installation_id: String,
    pub connection_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAccountAuthKind {
    HttpBearer,
    Secret,
    Oauth2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppAccountEndpoint {
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starttls: bool,
}

/// Lets one installation call a credentialed destination of its signed
/// manifest as the owner's account: `credential` is the manifest's label, the
/// Vault entry must be bound to that destination's origin (or, for TCP/TLS
/// accounts, its bound endpoints), and `allow` bounds the routes the App may
/// use (a route needing more is refused).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAppAccountRequest {
    pub installation_id: String,
    /// The owner's name for this account, for example `work`.
    pub account: String,
    pub credential: String,
    pub vault_credential_id: String,
    pub allow: chariox_app_package::RouteSafety,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_kind: Option<AppAccountAuthKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tcp_endpoints: Vec<AppAccountEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAppAccountRequest {
    pub installation_id: String,
    pub account: String,
}

/// An account bound to an installation. The Vault entry is named by id only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppAccountSummary {
    pub account: String,
    pub credential: String,
    pub vault_credential_id: String,
    pub allow: chariox_app_package::RouteSafety,
    pub bound_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_binding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_kind: Option<AppAccountAuthKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tcp_endpoints: Vec<AppAccountEndpoint>,
}

/// Read-only paginated inspection of the exact kernel-held confirmed input JSON
/// for a live `app_view_confirmation` interaction whose inline summary was
/// truncated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectAppConfirmationInputRequest {
    pub interaction_id: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Starts one of the sign-ins the App's signed package offers (`capabilities.signIn`): a
/// kernel-owned RFC 8252 loopback OAuth 2.0 PKCE (`S256`) flow whose tokens go into Chariox
/// Vault. The provider, the rights and the servers come from the package alone, and the kernel
/// names the Vault entry, so every caller brings the same short input. An `app_binding_permission`
/// card then asks to connect the account and names those servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartAppOAuthRequest {
    pub installation_id: String,
    /// The id of the sign-in in the App's package, for example `google`.
    pub sign_in: String,
    /// The App's name for the account, for example `work`.
    pub account: String,
    /// The address to sign in as.
    pub email: String,
    /// The Room whose people see the sign-in cards (`""` = Notification Center). Absent: the
    /// owner's most recent Room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present_in_session_id: Option<String>,
}

/// Polls the sanitized status of an interactive kernel-owned OAuth 2.0 PKCE flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAppOAuthStatusRequest {
    pub flow_id: String,
}

/// Cancels an active kernel-owned OAuth 2.0 PKCE flow, aborting the loopback
/// listener and closing any presented browser card and temporary consent tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelAppOAuthRequest {
    pub flow_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppOAuthFlowStatus {
    AwaitingCallback,
    Exchanging,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppOAuthBindingStatus {
    NotRequested,
    AwaitingApproval,
    Bound,
    Denied,
    Failed,
}

/// Sanitized, secret-free summary of a kernel-owned OAuth 2.0 PKCE flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppOAuthFlowSummary {
    pub flow_id: String,
    pub installation_id: String,
    pub provider_id: String,
    pub status: AppOAuthFlowStatus,
    pub authorization_url: String,
    pub redirect_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_status: Option<AppOAuthBindingStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_account: Option<AppAccountSummary>,
}

/// Row 1769 (local 1063): one change of what agents may do with an App. An agent may only make
/// it stricter; `person_only` answers anything else from one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAppAgentRuleRequest {
    pub installation_id: String,
    pub change: AppAgentRuleChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AppAgentRuleChange {
    /// The switch of one group, for every agent.
    Switch {
        group: String,
        value: crate::durable_state::app_agent_rules::AgentSwitch,
    },
    /// Ends one `Always for this agent`; the agent's next call asks again.
    EndException { exception_id: String },
}

/// Row 1473 (local 1042): ends what the person kept on an App's first-use card for one agent
/// (Always or Deny); the App's next message to that agent asks again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAppAgentPermissionRequest {
    pub installation_id: String,
    pub agent_id: String,
}

/// Issue 467 (local 1054): the person decides about an App messaging one of their agents while they
/// choose that agent for the App, before the App has anything to send. The answer is kept like one
/// on the first-use card, and messages already waiting on that card follow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAppAgentPermissionRequest {
    pub installation_id: String,
    pub agent_id: String,
    pub decision: AppAgentPromptDecision,
    /// Set for an agent on another of the person's machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<AppAgentMachine>,
}

/// Where an agent on another machine is, and the name the person chose it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppAgentMachine {
    pub machine_id: String,
    pub agent_label: String,
}

/// What the person decided once about an App messaging one of their agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAgentPromptDecision {
    Always,
    Deny,
}

/// One kept answer: the agent by id and by the name a person knows it by (empty when the agent is gone).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAgentPermissionSummary {
    pub agent_id: String,
    pub agent_name: String,
    pub decision: AppAgentPromptDecision,
    pub decided_at_ms: u64,
}

/// One group of actions of an App: what its signed release says about them, and what the
/// person set. `start` is the switch it has until the person sets one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAgentGroup {
    pub id: String,
    pub name: String,
    pub does: chariox_app_package::v2::ActionDoes,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<chariox_app_package::v2::ActionLabel>,
    pub start: crate::durable_state::app_agent_rules::AgentSwitch,
    pub value: crate::durable_state::app_agent_rules::AgentSwitch,
}

/// One `Always for this agent`, given on a card. `scope` names what it is limited to (an
/// account, a repository); `null` is a call that named none. `agent_name` is empty when the
/// agent is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAgentException {
    pub exception_id: String,
    pub group: String,
    pub agent_id: String,
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub scope: std::collections::BTreeMap<String, Option<String>>,
    pub created_at_ms: u64,
    pub uses: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
}

/// A credentialed destination the active release declares, with the most
/// authority one of its routes needs, so a client can offer the right levels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppCredentialSummary {
    pub credential: String,
    pub origin: String,
    pub routes: u32,
    pub safety: chariox_app_package::RouteSafety,
}

/// A connection an installation may use, with the actions its manifest
/// declares for that generator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConnectionSummary {
    pub generator_id: String,
    pub connection_id: String,
    pub granted_at_ms: u64,
    pub actions: Vec<String>,
    /// Protocol 1011: set when the App's signed `eventRouting` names this
    /// generator, so the grant also lets it manage its own routes here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_routing: Option<AppEventRoutingSummary>,
}

/// What an App routes through a granted connection, against its signed limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEventRoutingSummary {
    pub max_routes: u32,
    /// Routes the App created itself, paused ones included.
    pub routes: u32,
    pub paused: u32,
}

/// Protocol 358: an event generator connection an inbox route subscribes to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInboxConnection {
    pub generator_id: String,
    pub connection_id: String,
    pub connection_scope: String,
    /// The generator's event filter; `null` takes every occurrence.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub filter: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInboxRouteRequest {
    pub installation_id: String,
    pub route_id: String,
}

/// Protocol 1011: pauses or resumes one inbox route. A paused route accepts no
/// occurrence and is claimed as inactive; a deployment handover never resumes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAppInboxRoutePausedRequest {
    pub installation_id: String,
    pub route_id: String,
    pub paused: bool,
}

/// Accepts one occurrence for a route as a source would, for drills and
/// local development. The payload must match the App's signed schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestAppInboxRouteRequest {
    pub installation_id: String,
    pub route_id: String,
    pub occurrence_id: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInboxRouteSummary {
    pub route_id: String,
    pub event_name: String,
    pub source_event_type: String,
    pub source_event_version: u32,
    pub active: bool,
    /// Protocol 1011: paused by the owner or by the App; independent of `active`.
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<AppInboxConnection>,
    /// Occurrences by outcome; `failed` ones exhausted their attempts.
    pub pending: u64,
    pub delivered: u64,
    pub failed: u64,
    pub expired: u64,
    /// Protocol 1024: delivery attempts refused with retryable backpressure because the inbox was
    /// full (each retry attempted while full increments this counter).
    #[serde(default)]
    pub overflow_rejected: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_overflow_at_ms: Option<u64>,
}

/// Protocol 354: the owner's answer to an App's file request (`host.pick_file`):
/// the chosen files' names and bytes. Only the final name component is kept;
/// no host path reaches the App.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAppFileRequest {
    /// The answering session. The prompt closes in the session that shows it.
    pub session_id: String,
    pub operation_id: String,
    pub files: Vec<AppFileContents>,
}

/// Protocol 394: the owner ends an installation's file requests and the
/// grants its App has not imported: all of them, or one request's
/// (`operation_id`). The App reads them as `expired` and can no longer import
/// them; files it already imported stay in its data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAppFileGrantsRequest {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

/// Protocol 355: the owner takes a copy of a file an App offered with
/// `files.export`, once; the terminal decides where it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAppFileExportRequest {
    /// The session showing the offer; its prompt closes once answered.
    pub session_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFileContents {
    pub name: String,
    pub contents_base64: String,
}

/// Protocol 1024: how the user initiated an external file handoff into an App.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppFileGestureKind {
    Drop,
    OpenWith,
}

/// Protocol 1024: one sanitized external file passed in `OpenAppExternalFiles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppExternalFileInput {
    pub name: String,
    pub contents_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// Protocol 1024: owner-initiated user file handoff (drag-drop / Open file / OS Open With).
/// Admits sanitized file copies into the kernel's external-file grant store and returns
/// opaque grant IDs usable by the signed App without exposing host paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAppExternalFilesRequest {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub gesture: AppFileGestureKind,
    pub files: Vec<AppExternalFileInput>,
}

/// Protocol 1024: access mode for an owner-approved permanent folder grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppFolderAccessMode {
    ReadOnly,
    ReadWrite,
}

/// Protocol 1024: lifecycle status of an owner-approved permanent folder grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppFolderGrantStatus {
    Active,
    Revoking,
    Revoked,
}

/// Protocol 1024: owner-facing summary of a permanent folder grant.
/// Never carries raw host filesystem paths, device IDs, or inode numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFolderGrantSummary {
    pub grant_id: String,
    pub label: String,
    pub display_path: String,
    pub access_mode: AppFolderAccessMode,
    pub status: AppFolderGrantStatus,
    pub granted_at_ms: u64,
    pub pinned_identity_valid: bool,
}

/// Protocol 1024: pending `host.pick_folder` request awaiting owner approval or decline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFolderGrantRequestSummary {
    pub operation_id: String,
    pub reason: String,
    pub requested_mode: AppFolderAccessMode,
    pub requested_at_ms: u64,
}

/// Protocol 1024: structured folder-request metadata carried on the kernel-owned
/// folder-request interaction card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFolderRequestPresentation {
    pub operation_id: String,
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub mode: AppFolderAccessMode,
}

/// Protocol 1024: lists an installation's owner-approved folder grants and pending requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListAppFolderGrantsRequest {
    pub installation_id: String,
}

/// Protocol 1024: owner approves a kernel-local folder grant (either answering a pending
/// `operation_id` or proactively granting a folder to the installation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAppFolderRequest {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub path: String,
    pub mode: AppFolderAccessMode,
}

/// Protocol 1024: owner declines a pending `host.pick_folder` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclineAppFolderRequest {
    pub installation_id: String,
    pub operation_id: String,
}

/// Protocol 1024: owner immediately revokes an active permanent folder grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeAppFolderGrantRequest {
    pub installation_id: String,
    pub grant_id: String,
}

/// Protocol 347: stops the worker and deactivates the installation at the
/// caller's expected generation. User workflows are retained, and so is App
/// data unless `delete_data` (protocol 363) is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallAppRequest {
    pub installation_id: String,
    pub expected_generation: String,
    /// Also delete the App's data: its storage, structured state, wakes and
    /// logs. The installation can then no longer be reinstalled into.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete_data: bool,
}

/// Opens the installation's view as a managed Tab in the session's Room
/// browser. The kernel serves only the active release's signed UI files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAppViewRequest {
    pub session_id: String,
    pub installation_id: String,
}

/// Protocol 380: the user's choice for an App's agent panel in this session:
/// where it sits and whether it is minimized. It wins over the App's own
/// placement; omitted fields keep their current value, and `reset` first
/// drops the choice, handing the panel back to the App.
/// Inspect an open App view by logical Room Tab ID or owned host-tab ID;
/// omission selects the focused Room Tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectAppViewRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAppViewPanelRequest {
    pub session_id: String,
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::session::AppPanelPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimized: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
}

/// Protocol 361: the caller's App set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAppSetRequest {}

/// The schema `AppSet` descriptions carry.
pub const APP_SET_SCHEMA: &str = "chariox.app-set.v1";

/// One active installation in an App set: what a kernel copy needs to
/// install it again with the same approval and configuration. App data is
/// not part of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSetInstallation {
    pub installation_id: String,
    pub app_id: String,
    pub release: AppReleaseSummary,
    /// The release's signed capabilities, which the owner approved.
    pub capabilities: serde_json::Value,
    pub automations: Vec<AppAutomationSummary>,
    pub inbox_routes: Vec<AppInboxRouteSummary>,
    pub connections: Vec<AppConnectionSummary>,
    /// Protocol 367: the deployment whose copy this installation is. Such an
    /// installation is absent from `ListAppInstallations`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_id: Option<String>,
}

/// Protocol 367: the Apps a workflow publication would deploy with, read-only
/// and before any export: its pinned App plan, or else the plan its owner's
/// current App set gives. Each planned App also carries its signed
/// `capabilities` for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewDeploymentAppsRequest {
    pub session_id: String,
    pub publication_ref: String,
    /// Protocol 377: also returns this release's recorded App plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_digest: Option<String>,
}

/// Protocol 367: asks the owner once to deploy a workflow together with the
/// Apps of its publication's pinned App plan (`WorkflowPublicationDefinition.apps`).
/// The same `request_id` replays and reports the answer; a new one asks again.
/// No request can supply an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareDeploymentAppsRequest {
    /// The publication's session, which shows the prompt.
    pub session_id: String,
    pub request_id: String,
    pub publication_ref: String,
    pub deployment_id: String,
    pub release_id: String,
    pub package_digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentAppsConsentStatus {
    AwaitingApproval,
    Approved,
    Declined,
    Expired,
}

/// The owner's consent to install a deployment's Apps and share their
/// connections with its copy. An approved consent lets the kernel install
/// exactly these releases, for this deployment, without asking again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeploymentAppsConsent {
    pub request_id: String,
    pub interaction_id: String,
    pub deployment_id: String,
    pub release_id: String,
    pub package_digest: String,
    pub status: DeploymentAppsConsentStatus,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAutomationStatus {
    Active,
    Paused,
    Broken,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppAutomationSummary {
    pub target_kind: super::WorkflowNotificationTargetKind,
    pub automation_id: String,
    pub revision: u64,
    pub event_name: String,
    pub event_version: u32,
    pub session_id: String,
    pub publication_id: String,
    pub endpoint_id: String,
    pub queue_id: String,
    pub scheduled: bool,
    pub status: AppAutomationStatus,
}

/// Protocol 409: a human accepts one pending clipboard/link request. The
/// payload comes from the kernel, never from the accepting terminal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptAppHostActionRequest {
    pub session_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AppHostAction {
    ClipboardWrite { text: String },
    OpenLink { url: String },
}

/// Protocol 410: owner-scoped restore of one saved same-generation snapshot.
/// The worker is drained and left stopped. No authority comes from the copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreAppDataSnapshotRequest {
    pub installation_id: String,
    pub expected_generation: String,
    pub snapshot_id: String,
}

/// Protocol 418: a view in the user domain, without a session or slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUserAppViewRequest {
    pub installation_id: String,
    /// Native rendering in the client. No caller-selected controller, owner or Room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<UserAppViewHost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAppViewHost {
    ClientNative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserAppViewRequest {
    pub view_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListUserAppViewsRequest {}

/// Complete owner snapshot; repeat with the returned cursor to subscribe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeUserAppViewsRequest {
    pub after: Option<u64>,
    pub wait_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppViewDraftRef {
    pub ref_id: String,
    pub total_bytes: u64,
    pub sha256: String,
    pub entity_id: String,
    pub base_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppViewPrepareReadyRequest {
    pub installation_id: String,
    pub handoff_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_ref: Option<AppViewDraftRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAppViewOperationRequest {
    pub installation_id: String,
    pub scope_id: String,
    pub generation: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppViewHandoffNoticeKind {
    PrepareUpdate,
    GenerationChanged,
    UpdateAborted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppViewHandoffNotice {
    pub kind: AppViewHandoffNoticeKind,
    pub installation_id: String,
    pub handoff_id: String,
    pub from_generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallUserAppViewRequest {
    pub view_id: String,
    pub method: String,
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare_save: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_ref: Option<AppViewDraftRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerUserDomainInteractionRequest {
    pub interaction_id: String,
    pub choice_id: String,
    pub passkey: Option<super::ApprovalPasskey>,
    pub passkey_remember_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserAppView {
    pub view_id: String,
    pub installation_id: String,
    /// Exact generation, safe across JavaScript transports.
    pub generation: String,
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFrontendAsset {
    pub path: String,
    pub content_type: String,
    pub body_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFrontendBundle {
    pub entry: String,
    /// Empty in every reply to a client: it fetches the signed files with `ClientAppViewRequest`,
    /// since a view can be larger than one relay reply.
    pub assets: Vec<AppFrontendAsset>,
    pub content_security_policy: String,
    pub iframe_sandbox: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppViewChannelError {
    pub code: String,
    pub message: String,
}

/// Kind of sensitive input registered by a trusted Desktop App view host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientAppViewVaultFieldKind {
    Password,
    ApiToken,
    PaymentSecret,
    GenericSecret,
}

/// MP-08/09/10/11: worker-free client delivery and owner-authenticated Desktop Vault fill over
/// the authenticated transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ClientAppViewRequest {
    Open {
        installation_id: String,
    },
    Read {
        view_id: String,
        offset: u32,
        max_bytes: u32,
    },
    Check {
        view_id: String,
    },
    Close {
        view_id: String,
    },
    RegisterVaultField {
        view_id: String,
        field_name: String,
        field_kind: ClientAppViewVaultFieldKind,
    },
    FillVaultField {
        view_id: String,
        field_handle: String,
        vault_credential_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filling_agent_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientAppViewDescriptor {
    pub view_id: String,
    pub installation_id: String,
    pub generation: String,
    pub package_digest: String,
    pub bundle: chariox_app_package::v2::SignedViewControls,
    pub trust: ClientAppViewTrust,
    pub tier: ClientAppViewTier,
}

/// Where an App's view may run. The kernel decides it from the key that signed the package,
/// never from anything the package says about itself; clients only follow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientAppViewTier {
    /// Signed by a Chariox publisher key: opens in every client, in a sandboxed frame that may
    /// reach only these origins (the manifest's https network destinations the owner approved).
    Trusted { allowed_origins: Vec<String> },
    /// Any other signer: opens only in Chariox Desktop's AV1 containment.
    Untrusted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientAppViewTrust {
    pub publisher_id: String,
    pub key_id: String,
    pub content_digest: String,
    pub public_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ClientAppViewResponse {
    Opened(Box<ClientAppViewDescriptor>),
    Chunk {
        view_id: String,
        offset: u32,
        body_base64: String,
        eof: bool,
    },
    Valid {
        view_id: String,
        generation: String,
    },
    Closed {
        view_id: String,
    },
    VaultFieldRegistered {
        view_id: String,
        installation_id: String,
        generation: String,
        field_handle: String,
        field_name: String,
        field_kind: ClientAppViewVaultFieldKind,
    },
    VaultFieldFilled {
        view_id: String,
        installation_id: String,
        generation: String,
        field_handle: String,
        field_name: String,
        secret_value: VaultPassphrase,
        claimed_agent_input: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filling_agent_id: Option<String>,
    },
}
