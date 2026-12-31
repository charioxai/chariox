use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSlicesRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSliceRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_slice_ref: Option<String>,
    pub name: String,
    #[serde(default)]
    pub backend: SliceBackendKind,
    #[serde(default = "default_slice_os")]
    pub os: String,
    #[serde(default)]
    pub display_mode: crate::slice::SliceDisplayMode,
    #[serde(
        default,
        skip_serializing_if = "crate::slice::SliceDisplayBackend::is_selkies"
    )]
    pub display_backend: crate::slice::SliceDisplayBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_mount: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub development: Option<crate::managed_context::package::ManagedContextDevelopmentSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_kernel_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_auth: Vec<crate::slice_provider_auth::SliceProviderAuthSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_saved_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<SliceCreateBase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceRefRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSliceDisplayEndpointRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_display: Option<crate::slice::RoomDisplayOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceStateSaveRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SliceStateSaveMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SliceStateSaveScope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceStateSaveMode {
    RestartAgents,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceStateSaveScope {
    ThisSlice,
    FutureSlices,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceCreateBase {
    Default,
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceStateStatusRequest {
    pub slice_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceStateResetRequest {
    pub slice_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSliceBackupRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSliceBackupRequest {
    pub slice_ref: String,
    pub backup_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSliceLogsRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_lines: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSliceAuditRequest {
    pub slice_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSliceProviderAuthRequest {
    pub slice_ref: String,
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveSliceProviderAuthRequest {
    pub slice_ref: String,
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSliceProviderLoginRequest {
    pub slice_ref: String,
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairMachineSlicesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

fn default_slice_os() -> String {
    "linux".to_string()
}
