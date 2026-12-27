use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayStatusRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigureRelayRequest {
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayStatusRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartCloudRelayLoginRequest {
    pub api_url: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_alias: Option<String>,
    #[serde(default)]
    pub machine_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollCloudRelayLoginRequest {
    pub api_url: String,
    pub device_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_access_denied: Option<bool>,
}

/// Row 1628 (tracker #388): approve a waiting Cloud device sign-in on this account without a
/// browser page. Open to the owner's terminal and Assistants; refused to ordinary Room agents and
/// external agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveCloudRelayLoginRequest {
    pub user_code: String,
}

/// Row 1628 (tracker #388): list Cloud device sign-ins approved through this kernel, including the
/// Assistant origin when an Assistant approved one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListCloudRelayLoginApprovalsRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayLoginApproval {
    pub user_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    pub approved_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogoutCloudRelayRequest {
    #[serde(default)]
    pub revoke_client: bool,
    #[serde(default)]
    pub revoke_machine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectCloudRelayRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueCloudRelayClientTokenRequest {
    pub target_daemon_alias: String,
    pub client_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// When present, the issued client token is bound to this CLI relay key.
    #[serde(default)]
    pub public_key_thumbprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveKernelClientConnectionRequest {
    pub kernel_ref: String,
    #[serde(default)]
    pub machine_ref: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub public_key_thumbprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelClientConnection {
    pub relay_url: String,
    pub relay_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_daemon_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_daemon_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayProfile {
    pub api_url: String,
    pub email: String,
    pub account_id: String,
    pub user_id: String,
    pub account_slug: String,
    pub realm_id: String,
    pub relay_url: String,
    pub issuer_id: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_alias: Option<String>,
    #[serde(default)]
    pub machine_id: Option<String>,
    #[serde(default)]
    pub kernel_id: Option<String>,
    #[serde(default)]
    pub kernel_enrolled: bool,
    #[serde(default)]
    pub token_expires_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayLoginStart {
    pub api_url: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_at: String,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudRelayLoginPollStatus {
    AuthorizationPending,
    ExpiredToken,
    AccessDenied,
    Approved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayLoginPoll {
    pub status: CloudRelayLoginPollStatus,
    #[serde(default)]
    pub interval_seconds: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub profile: Option<CloudRelayProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudRelayRuntimeToken {
    pub relay_url: String,
    pub relay_token: String,
    pub token_expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayStatus {
    /// The answering kernel's protocol, independent of control-plane heartbeat freshness.
    pub local_daemon_protocol_version: u32,
    /// Native Linux process identity for independent signed-artifact observation.
    /// Legacy and non-Linux kernels provide no implied process proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_process_identity: Option<KernelRuntimeProcessIdentity>,
    /// Implemented control contracts, independent of branch-local protocol numbers.
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub configured: bool,
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_refused: Option<RelayRegistrationRefusal>,
    pub relay_url: Option<String>,
    pub relay_token_configured: bool,
    pub daemon_id: String,
    pub machine_id: String,
    /// What the computer is called: the name the owner chose, else the OS's name.
    pub machine_alias: Option<String>,
    /// The OS's own name for the computer, so a client can offer "Use the computer's name".
    #[serde(default)]
    pub os_machine_name: Option<String>,
    /// The owner chose `machine_alias`; false: it is the OS's name.
    #[serde(default)]
    pub machine_name_chosen: bool,
    /// Effective Store setting on this machine (configured URL and publisher pin, or `None`
    /// when no Store is configured). Changes push `RelayStatusChanged` immediately so open pages
    /// re-check Store availability without polling on a clock (row 2621).
    #[serde(default)]
    pub store_setting: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetMachineNameRequest {
    /// The new name of the computer; `null` goes back to the OS's name.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayRegistrationRefusal {
    pub reason: String,
    pub next_step: String,
    pub since_ms: u64,
    /// No retry is scheduled while the kernel waits for replacement credentials.
    pub next_retry_at_ms: Option<u64>,
}

impl RelayRegistrationRefusal {
    pub fn owner_message(&self) -> String {
        format!(
            "Relay not registered: {}. Next step: {}.",
            self.reason, self.next_step
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelRuntimeProcessIdentity {
    pub pid: u32,
    pub linux_boot_id: String,
    pub start_time_ticks: String,
}

/// MP-08 / MP-10 / MP-11: wire allocation alone does not enable Skills v2.
/// Add this to advertised capabilities only once list/load/dispatch are wired.
pub const SKILLS_V2_RUNTIME_CAPABILITY: &str = "skills_v2_runtime";

/// MP-08 / MP-10 / MP-11: local 581 adds `resolve_repository_update`. A kernel on 571 can
/// advertise `skills_v2_runtime` and still reject that request, so clients gate on this one.
pub const SKILLS_REPOSITORY_UPDATE_CAPABILITY: &str = "skills_repository_update_v581";

/// Shared by direct kernel status and relay discovery. These advertise support,
/// not authorization; every operation still checks its caller and home binding.
pub const RUNTIME_CONTROL_CAPABILITIES: &[&str] = &[
    "terminal_relay_authorization_renewal_v1",
    "exact_prompt_cancellation_v499",
    "owner_managed_context_transfer_v1",
    "kernel_gateway_v1",
    "room_terminal_v1",
    "kernel_terminal_v1",
    "run_command_v1",
    "agent_deadline_v1",
    "outside_steer_events_v1",
    "framed_plaintext_v1",
    super::PERSON_ASKED_CAPABILITY,
    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_CAPABILITY,
    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY,
    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_OPENCODE_CAPABILITY,
    crate::provider_account_copy::PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY,
    crate::vault_entry_copy::VAULT_ENTRY_COPY_CAPABILITY,
    VIEWER_DENSITY_STILLS_CAPABILITY,
    DISPLAY_RESIZE_REBIND_CAPABILITY,
    DISPLAY_FILM_CAPABILITY,
    crate::boundary_constants::AGENT_MACHINE_INSTALL_CAPABILITY,
];

/// MP-08/MP-11 (row 341): `display_subscribe` accepts `viewer_density_stills`. Viewers ask for it only of a kernel that
/// advertises this: a protocol number alone can also name another change's allocation.
pub const VIEWER_DENSITY_STILLS_CAPABILITY: &str = "viewer_density_stills_v1";

/// Row 487: `display_subscribe` accepts `resize_rebind` (a visible-page video keeps its subscription across a resize of the
/// Browser window). Viewers ask for it only of a kernel that advertises this, as for `viewer_density_stills`.
pub const DISPLAY_RESIZE_REBIND_CAPABILITY: &str = "display_resize_rebind_v1";

/// Row 1363: `display_film` is understood. Whether a film can lie below the page is answered per request.
pub const DISPLAY_FILM_CAPABILITY: &str = "display_film_v1";
