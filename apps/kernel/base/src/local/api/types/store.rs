use super::*;

/// Grouped Store requests (`LocalDaemonRequest::Store`).
/// Uninstall stays outside the Store (`LocalDaemonRequest::UninstallApp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoreRequest {
    /// Fetch and verify the signed Store catalog and join with this kernel's installed Apps.
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        /// Bypass the kernel's catalog cache TTL and revalidate with the Store (used when
        /// opening or refreshing the Store window; background availability checks reuse the cache).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
    },
    /// Fetch verified details and install state for one Store App on this kernel.
    Get { app_id: String },
    /// The owner's running Store installs and the ones that ended in the last minutes. Answered from
    /// this kernel alone, without asking the Store.
    Progress,
    /// Download a verified `.chariox-app` package from the Store and start the normal
    /// `app_installation_operations` install or update flow (with owner approval).
    Install {
        app_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        request_id: String,
        /// Optional Room id. Omitted for roomless Desktop/Phone Store installs (owner approval
        /// still opens on every connected client of the owner).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorePublisherSummary {
    pub id: String,
    pub name: String,
    pub key_id: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreAppInstallStatus {
    NotInstalled,
    Installed,
    UpdateAvailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreAppSummary {
    pub app_id: String,
    pub display_name: String,
    pub summary: String,
    pub category: String,
    pub version: String,
    pub publisher: StorePublisherSummary,
    pub runtime_engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data_url: Option<String>,
    pub status: StoreAppInstallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreAppDetail {
    pub app_id: String,
    pub display_name: String,
    pub summary: String,
    pub description: String,
    pub category: String,
    pub version: String,
    pub publisher: StorePublisherSummary,
    pub min_kernel_protocol: u32,
    #[serde(default)]
    pub required_features: Vec<String>,
    pub runtime_engine: String,
    pub package_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data_url: Option<String>,
    #[serde(default)]
    pub access_summary: Vec<String>,
    pub status: StoreAppInstallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
}

/// The step a Store install reached. After `Downloading` come the kernel's own steps, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreInstallStep {
    Downloading,
    Checking,
    Preparing,
    AwaitingApproval,
    Queued,
    Starting,
    Installed,
    Cancelled,
    Failed,
}

/// One Store install as the kernel measured it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreInstallProgress {
    pub app_id: String,
    pub version: String,
    pub request_id: String,
    pub step: StoreInstallStep,
    /// Package bytes that arrived.
    pub received_bytes: u64,
    /// The package's length, once the Store answered the download; absent while it is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Why the install failed, as an error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoreResponse {
    Listed {
        store_url: String,
        generated_at_ms: u64,
        expires_at_ms: u64,
        publisher: StorePublisherSummary,
        apps: Vec<StoreAppSummary>,
    },
    App {
        store_url: String,
        app: Box<StoreAppDetail>,
    },
    Progress {
        installs: Vec<StoreInstallProgress>,
    },
    InstallStarted {
        operation: Box<AppInstallOperationSummary>,
    },
    /// No Store URL is configured on this machine (neither `[store] url` nor `CHARIOX_STORE_URL`).
    /// Returned as a plain non-error state so clients and agents can display a calm notice.
    NotConfigured {
        message: String,
    },
}
