// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::DaemonError;
use crate::transport::relay_crypto;
use serde::{Deserialize, Serialize};

mod credentials;
mod payment_card;
mod site_login;
pub mod state_check;
pub use payment_card::PaymentCard;
pub use payment_card::{PaymentCardField, PaymentCardSummary};
pub use site_login::{
    validate_site_login_password, validate_site_login_username, SiteLogin,
    MAX_SITE_LOGIN_PASSWORD_BYTES, MAX_SITE_LOGIN_USERNAME_CHARS,
};
pub mod vault_kind;
pub mod vault_use;
pub use vault_use::{VaultUseBinding, VaultUseTarget, VaultValueKind};
mod daemon_config_lock;
mod direct_pairing;
mod env_loader;
pub use env_loader::kernel_listen_address;
pub mod event_service;
mod identity;
mod kernel_access;
mod kernel_cloud_state;
pub mod machine_name;
pub mod os_machine;
mod pairings;
mod paths;
mod persisted_daemon;
mod private_file;
mod provider;
mod publication_state;
mod relay_peer_keys;
mod relay_profile;
pub use persisted_daemon::CloudKernelRemoval;
mod room_environment;
mod secret_link;
mod skills;
mod slices;
pub mod store;
pub use skills::{SkillMetadataBudgetPercent, UserSkillsConfig};
mod socket_path;
mod system_directories;
pub use system_directories::refuse_system_directories;
pub use system_directories::refuse_system_directory;
mod storage;
pub use paths::{default_config_dir, default_state_dir, kernel_state_roots};
pub use socket_path::validate_local_socket_path;
mod resource_protection;
mod totp;
pub use resource_protection::ResourceProtection;
mod user_config_mutation;
mod user_config_schema;
mod validation;
pub use totp::{TotpAlgorithm, TotpConfig};

pub use credentials::{
    validate_credentials, CredentialVaultBackend, CredentialVaultUnlockPolicy,
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
    UserCredentialSourceConfig, UserCredentialUse, UserCredentialVaultConfig,
};
pub use identity::prepare_protected_slice_identity;
#[cfg(test)]
use identity::{generate_identity_suffix, RuntimeIdentity};
pub use identity::{
    load_or_create_managed_runtime_identity, read_managed_runtime_identity, ManagedRuntimeIdentity,
};
pub use kernel_access::read_standing_holders;
pub use kernel_access::{StandingHolder, UserKernelAccessConfig};
#[cfg(test)]
use persisted_daemon::PersistedDaemonConfig;
pub use persisted_daemon::{load_managed_cloud_relay_profile, persist_managed_cloud_relay_profile};
#[cfg(test)]
use persisted_daemon::{upsert_client_pairing, upsert_machine_registration};
pub use persisted_daemon::{
    PersistedClientPairing, PersistedCloudRelayProfile, PersistedMachineRegistration,
};
pub use private_file::{write_private_file, PrivateFilePublication};
pub use provider::{UserProviderConfig, WorkspaceLiveSyncConfig, WorkspaceLiveSyncMode};
pub use room_environment::RoomEnvironmentWorkerBinding;
pub use secret_link::UserSecretLinkConfig;
pub use slices::{
    SliceImageBuildPolicy, UserLinuxSliceConfig, UserSlicesConfig,
    DEFAULT_LINUX_SLICE_DOCKER_IMAGE, DEFAULT_LOCAL_DOCKER_SLICE_MEMORY_MB,
};
pub use storage::{
    ArtifactOperationalBackend, HistoryArchiveMode, HistoryOperationalBackend, StateBackend,
    UserArchiveArtifactsConfig, UserArchiveHistoryConfig, UserArtifactsConfig, UserHistoryConfig,
    UserOperationalArtifactsConfig, UserOperationalHistoryConfig, UserStateConfig,
};
pub use store::UserStoreConfig;
pub use user_config_schema::UserConfigSchemaEntry;

pub const DEFAULT_KERNEL_WEBSOCKET_WRITE_DELAY_MS: u64 = 33;
pub const DEFAULT_RELAY_HEARTBEAT_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseWorkerHomeCaller {
    pub kernel_id: String,
    pub realm_id: String,
    pub user_id: String,
    pub relay_public_key: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KernelRuntimeRole {
    #[default]
    General,
    RemoteLeaseWorker,
}

impl KernelRuntimeRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::RemoteLeaseWorker => "remote_lease_worker",
        }
    }
}

fn parse_kernel_runtime_role(value: Option<&str>) -> Result<KernelRuntimeRole, &'static str> {
    match value {
        None => Ok(KernelRuntimeRole::General),
        Some("general") => Ok(KernelRuntimeRole::General),
        Some("remote_lease_worker") => Ok(KernelRuntimeRole::RemoteLeaseWorker),
        Some(_) => Err("must be `general` or `remote_lease_worker`"),
    }
}

fn parse_remote_lease_capacity(value: Option<&str>) -> Result<Option<usize>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    value
        .parse::<usize>()
        .ok()
        .filter(|value| *value > 0)
        .map(Some)
        .ok_or("must be a positive integer")
}

/// Where one generator's AEGS answers management requests. The kernel authenticates to it
/// with its identity key; nothing else is configured or issued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventGeneratorManagementTarget {
    pub url: String,
    /// The URL came from the generator registry, not from the operator's configuration: it
    /// must resolve to public addresses only.
    #[serde(default)]
    pub registry_discovered: bool,
}

/// Which port a listener asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenPort {
    /// This port; a port that is taken is an error.
    Exact(u16),
    /// This port when it is free, else a port the OS assigns.
    PreferredElseAny(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig {
    pub user_config_path: PathBuf,
    pub user_config: CharioxUserConfig,
    #[cfg(all(any(test, feature = "test-support"), unix))]
    pub test_no_ask_directory_sync_error: bool,
    /// Publication control state survives container replacement. Provider homes,
    /// account registries and managed-context transfers must not use this root.
    pub publication_control_state_root: Option<PathBuf>,
    pub daemon_id: String,
    pub host_machine_id: String,
    pub os_name: String,
    pub chosen_machine_name: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    pub machine_name_for_tests: Option<String>,
    /// Per-kernel stand-in duplex voice endpoints for tests (avoids process-global env races).
    #[cfg(any(test, feature = "test-support"))]
    pub duplex_voice_endpoint_overrides_for_tests:
        std::collections::HashMap<crate::voice_capabilities::DuplexFront, String>,
    /// Owns the state `for_tests` places on disk; the last clone to drop removes it.
    pub test_state_root: Option<std::sync::Arc<crate::test_temp_dir::TestTempDir>>,
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub managed_slice_relay_recovery_token: Option<String>,
    pub managed_slice_relay_owner_public_key: Option<String>,
    pub cloud_relay: Option<PersistedCloudRelayProfile>,
    /// Optional Store URL advertised by the linked Cloud (used only when `[store] url` and
    /// `CHARIOX_STORE_URL` are unset and the linked Cloud transport is active).
    pub cloud_store_url: Option<String>,
    /// The Cloud this kernel's own local page may sign in to (`CHARIOX_CLOUD_API_URL`), as a web
    /// origin. The page never chooses the address; without it the page cannot sign in.
    pub cloud_sign_in_origin: Option<String>,
    // Enrollment identity remains visible when a private relay suppresses the Cloud profile.
    persisted_cloud_kernel_id: Option<String>,
    pub former_cloud_kernel_id: Option<String>,
    /// The account that signed out of this kernel last. It stays the local owner until another account links.
    pub signed_out_owner_user_id: Option<String>,
    pub relay_public_key: String,
    pub relay_private_key: String,
    pub relay_heartbeat_ms: u64,
    pub relay_request_timeout_ms: u64,
    /// Transitional all-agent room surface; /meta continues to drain.
    pub room_agent_tools: bool,
    pub accept_remote_leases: bool,
    pub kernel_runtime_role: KernelRuntimeRole,
    /// Optional operator limit on leased turns running at once; further turns
    /// wait for a slot. Idle leased agents never count. `None` means no limit.
    pub remote_lease_capacity: Option<usize>,
    pub lease_worker_home_caller: Option<LeaseWorkerHomeCaller>,
    lease_worker_home_caller_parse_error: bool,
    kernel_runtime_role_parse_error: Option<&'static str>,
    remote_lease_capacity_parse_error: Option<&'static str>,
    pub room_environment_worker_binding: Option<RoomEnvironmentWorkerBinding>,
    pub event_delivery_url: Option<String>,
    pub event_delivery_environment_id: String,
    pub event_registry_url: Option<String>,
    /// True when either `CHARIOX_AEDS_URL` or `CHARIOX_EVENT_REGISTRY_URL` came from the
    /// start environment. When true, both values come from the start environment and any
    /// Cloud-supplied event service pair is ignored.
    pub event_service_env_override: bool,
    /// The Cloud `api_url` that supplied `cloud_event_delivery_url` / `cloud_event_registry_url`.
    pub cloud_event_service_api_url: Option<String>,
    pub cloud_event_delivery_url: Option<String>,
    pub cloud_event_registry_url: Option<String>,
    pub event_generator_management_targets: BTreeMap<String, EventGeneratorManagementTarget>,
    pub os_user: String,
    pub local_socket_path: PathBuf,
    pub kernel_websocket_host: String,
    pub kernel_websocket_port: u16,
    pub kernel_websocket_queue_capacity: usize,
    pub kernel_websocket_write_delay_ms: u64,
    pub runtime_mcp_host: String,
    /// The port the runtime MCP endpoint prefers. Unless `runtime_mcp_port_explicit`
    /// is set, it is the actual port only until the endpoint is bound: the kernel
    /// then publishes the port it got.
    pub runtime_mcp_port: u16,
    /// The operator named `runtime_mcp_port`, so a taken port is an error.
    pub runtime_mcp_port_explicit: bool,
    session_history_root_default: PathBuf,
    pub session_history_read_delay_ms: u64,
    pub operational_history_read_delay_ms: u64,
    pub provider_catalog_read_delay_ms: u64,
    pub provider_process_list_delay_ms: u64,
    pub provider_process_idle_ttl_ms: u64,
    pub provider_process_orphan_ttl_ms: u64,
    pub provider_runtime_init_delay_ms: u64,
}

impl DaemonConfig {
    pub fn relay_url_uses_cloud_profile(&self, relay_url: &str) -> bool {
        let relay_url = normalize_relay_url_for_match(relay_url);
        self.cloud_relay
            .as_ref()
            .is_some_and(|profile| normalize_relay_url_for_match(&profile.relay_url) == relay_url)
    }

    /// What this kernel is called: the name the owner chose for this kernel, else the OS's name.
    pub fn machine_name(&self) -> Option<String> {
        self.chosen_machine_name
            .clone()
            .or_else(|| self.os_machine_name())
    }

    /// The OS's own name for this computer, kept apart from the chosen one so a client can
    /// offer "Use the computer's name".
    pub fn os_machine_name(&self) -> Option<String> {
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            return self.machine_name_for_tests.clone();
        }
        os_machine::machine_name()
    }

    pub fn machine_name_chosen(&self) -> bool {
        self.chosen_machine_name.is_some()
    }

    pub fn apply_remote_relay_override(&mut self, relay_url: String, relay_token: String) {
        if self.relay_url_uses_cloud_profile(&relay_url) {
            return;
        }
        self.relay_url = Some(relay_url);
        self.relay_token = Some(relay_token);
        self.cloud_relay = None;
        self.cloud_store_url = None;
        self.clear_cloud_event_service_fields();
    }

    pub fn apply_missing_remote_relay_override(&mut self, relay_url: String, relay_token: String) {
        if self.relay_url.is_some() && self.relay_token.is_some() {
            return;
        }
        if self.relay_url_uses_cloud_profile(&relay_url) {
            return;
        }
        if self.relay_url.is_none() {
            self.relay_url = Some(relay_url);
        }
        if self.relay_token.is_none() {
            self.relay_token = Some(relay_token);
        }
        self.cloud_relay = None;
        self.cloud_store_url = None;
        self.clear_cloud_event_service_fields();
    }

    pub(crate) fn clear_cloud_event_service_fields(&mut self) {
        self.cloud_event_service_api_url = None;
        self.cloud_event_delivery_url = None;
        self.cloud_event_registry_url = None;
        if !self.event_service_env_override {
            self.event_delivery_url = None;
            self.event_registry_url = None;
        }
    }

    pub fn new(
        daemon_id: impl Into<String>,
        host_machine_id: impl Into<String>,
        os_user: impl Into<String>,
    ) -> Self {
        let daemon_id = daemon_id.into();
        let relay_private_key = relay_crypto::generate_private_key_base64();
        let relay_public_key = relay_crypto::public_key_from_private_key_base64(&relay_private_key)
            .unwrap_or_default();
        Self {
            user_config_path: Self::default_user_config_path(),
            user_config: CharioxUserConfig::default(),
            #[cfg(all(any(test, feature = "test-support"), unix))]
            test_no_ask_directory_sync_error: false,
            publication_control_state_root: None,
            local_socket_path: Self::default_local_socket_path(&daemon_id),
            kernel_websocket_host: "127.0.0.1".to_string(),
            kernel_websocket_port: 43118,
            kernel_websocket_queue_capacity: 128,
            kernel_websocket_write_delay_ms: DEFAULT_KERNEL_WEBSOCKET_WRITE_DELAY_MS,
            runtime_mcp_host: "127.0.0.1".to_string(),
            runtime_mcp_port: 43120,
            runtime_mcp_port_explicit: false,
            session_history_root_default: Self::default_session_history_root(),
            session_history_read_delay_ms: 0,
            operational_history_read_delay_ms: 0,
            provider_catalog_read_delay_ms: 0,
            provider_process_list_delay_ms: 0,
            provider_process_idle_ttl_ms: 300_000,
            provider_process_orphan_ttl_ms: 30_000,
            provider_runtime_init_delay_ms: 0,
            daemon_id: daemon_id.clone(),
            host_machine_id: host_machine_id.into(),
            os_name: default_os_name(),
            chosen_machine_name: None,
            #[cfg(any(test, feature = "test-support"))]
            machine_name_for_tests: None,
            #[cfg(any(test, feature = "test-support"))]
            duplex_voice_endpoint_overrides_for_tests: std::collections::HashMap::new(),
            test_state_root: None,
            relay_url: None,
            relay_token: None,
            managed_slice_relay_recovery_token: None,
            managed_slice_relay_owner_public_key: None,
            cloud_relay: None,
            cloud_store_url: None,
            cloud_sign_in_origin: None,
            persisted_cloud_kernel_id: None,
            former_cloud_kernel_id: None,
            signed_out_owner_user_id: None,
            relay_public_key,
            relay_private_key,
            relay_heartbeat_ms: DEFAULT_RELAY_HEARTBEAT_MS,
            relay_request_timeout_ms: 60_000,
            room_agent_tools: std::env::var("CHARIOX_ROOM_AGENT_TOOLS").as_deref() == Ok("1"),
            accept_remote_leases: true,
            kernel_runtime_role: KernelRuntimeRole::General,
            remote_lease_capacity: None,
            lease_worker_home_caller: None,
            lease_worker_home_caller_parse_error: false,
            kernel_runtime_role_parse_error: None,
            remote_lease_capacity_parse_error: None,
            room_environment_worker_binding: None,
            event_delivery_url: None,
            event_delivery_environment_id: daemon_id.clone(),
            event_registry_url: None,
            event_service_env_override: false,
            cloud_event_service_api_url: None,
            cloud_event_delivery_url: None,
            cloud_event_registry_url: None,
            event_generator_management_targets: BTreeMap::new(),
            os_user: os_user.into(),
        }
    }

    pub fn for_tests() -> Self {
        #[cfg(any(test, feature = "test-support"))]
        crate::mark_running_in_test_harness();
        // Test-state paths must not capture another fixture's temporary TMPDIR
        // while its environment guard owns and will remove that directory.
        #[cfg(any(test, feature = "test-support"))]
        let _environment = crate::env_lock::lock();
        static TEST_SOCKET_COUNTER: AtomicU64 = AtomicU64::new(0);

        let index = TEST_SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
        let state_root = std::sync::Arc::new(crate::test_temp_dir::TestTempDir::new("daemon"));
        let mut config = Self::new("daemon-test", "machine-test", "tester");
        // Test kernels share a host with the live kernel and may use its default MCP URL.
        // Their global orphan sweep must never terminate the live kernel's providers.
        config.provider_process_orphan_ttl_ms = u64::MAX;
        config.kernel_websocket_write_delay_ms = 0;
        let state_dir = state_root.path();
        let private_socket = state_dir.join("kernel.sock");
        config.local_socket_path = if validate_local_socket_path(&private_socket).is_ok() {
            private_socket
        } else {
            Self::default_local_socket_path(&format!(
                "daemon-test-{}-{}",
                std::process::id(),
                index
            ))
        };
        let path_string = |path: PathBuf| path.display().to_string();
        config.user_config.credential_vault.path =
            path_string(state_dir.join("vault").join("vault.json"));
        config.session_history_root_default = state_dir.join("session-history");
        config.user_config.history.operational.path = Some(path_string(
            state_dir.join("operational-history").join("operational.db"),
        ));
        config.user_config.artifacts.operational.root =
            Some(path_string(state_dir.join("operational-artifacts")));
        config.user_config.artifacts.operational.index_path =
            Some(path_string(state_dir.join("operational-artifacts.db")));
        config.user_config.state.path =
            Some(path_string(state_dir.join("kernel-state").join("state.db")));
        config.test_state_root = Some(state_root);
        config.user_config_path = config.durable_state_path().with_file_name("config.toml");
        config.user_config.workflow.max_queues_per_workflow = Some(10);
        config.user_config.providers.workspace_live_sync =
            crate::config::WorkspaceLiveSyncConfig::from_mode(
                crate::config::WorkspaceLiveSyncMode::Unrestricted,
            );
        config
    }

    /// The directory `for_tests` made for this config; it goes with the config's last clone.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_state_dir(&self) -> &std::path::Path {
        self.test_state_root
            .as_deref()
            .expect("only a config from for_tests owns a test directory")
            .path()
    }

    pub fn with_local_socket_path(mut self, path: PathBuf) -> Self {
        self.local_socket_path = path;
        self
    }

    pub fn with_session_history_root(mut self, path: PathBuf) -> Self {
        self.session_history_root_default = path;
        self
    }

    pub fn kernel_websocket_url(&self) -> String {
        format!("{}/kernel", self.kernel_websocket_origin())
    }

    pub fn agent_cli_endpoint(&self) -> String {
        let host = if self.kernel_websocket_host.contains(':') {
            "[::1]"
        } else {
            "127.0.0.1"
        };
        format!("ws://{host}:{}", self.kernel_websocket_port)
    }

    /// The endpoint kernel clients connect to: without a path, which is what a
    /// credential read from the environment is bound to.
    pub fn kernel_websocket_origin(&self) -> String {
        format!(
            "ws://{}:{}",
            self.kernel_websocket_host, self.kernel_websocket_port
        )
    }

    pub fn runtime_mcp_listen_port(&self) -> ListenPort {
        if self.runtime_mcp_port_explicit {
            ListenPort::Exact(self.runtime_mcp_port)
        } else {
            ListenPort::PreferredElseAny(self.runtime_mcp_port)
        }
    }

    pub fn runtime_mcp_url(&self) -> String {
        format!(
            "http://{}:{}/mcp",
            self.runtime_mcp_host, self.runtime_mcp_port
        )
    }

    pub fn user_config_path(&self) -> &PathBuf {
        &self.user_config_path
    }

    pub fn provider_requires_workspace_live_sync(&self, _provider: &str) -> bool {
        self.user_config
            .providers
            .workspace_live_sync
            .requires_workspace_live_sync()
    }

    pub fn provider_tracks_workspace_live_sync(&self, _provider: &str) -> bool {
        self.user_config
            .providers
            .workspace_live_sync
            .tracks_workspace_live_sync()
    }

    pub fn provider_workspace_live_sync_mode(
        &self,
        _provider: &str,
    ) -> crate::config::WorkspaceLiveSyncMode {
        self.user_config.providers.workspace_live_sync.mode
    }

    pub fn max_workflow_queues_per_workflow(&self) -> usize {
        self.user_config
            .workflow
            .max_queues_per_workflow
            .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_QUEUES) as usize
    }

    pub fn workflow_code_limits(&self) -> WorkflowCodeLimitsConfig {
        let mut limits = self.user_config.workflow.code_limits();
        limits.max_queues = limits
            .max_queues
            .min(self.max_workflow_queues_per_workflow() as u32);
        limits
    }

    pub fn set_user_config_value(
        &mut self,
        key_path: impl AsRef<str>,
        value: impl Into<String>,
    ) -> Result<(), DaemonError> {
        let key_path = key_path.as_ref();
        self.user_config.set_value(key_path, value.into())?;
        self.apply_live_user_config_value(key_path);
        persist_user_config(&self.user_config_path, &self.user_config)?;
        Ok(())
    }

    pub fn unset_user_config_value(
        &mut self,
        key_path: impl AsRef<str>,
    ) -> Result<(), DaemonError> {
        let key_path = key_path.as_ref();
        self.user_config.unset_value(key_path)?;
        self.apply_live_user_config_value(key_path);
        persist_user_config(&self.user_config_path, &self.user_config)?;
        Ok(())
    }

    /// Validate the complete no-ask transition before its single private-file replacement.
    pub fn apply_no_ask_settings(
        &mut self,
        changes: Vec<(&'static str, Option<String>)>,
    ) -> Result<PrivateFilePublication, DaemonError> {
        let mut candidate = self.user_config.clone();
        for (path, value) in changes {
            if !matches!(
                path,
                "agents.offload_without_asking" | "agents.offload_daily_cap_micros"
            ) {
                return Err(DaemonError::InvalidConfig {
                    field: "agents",
                    message: "expected a no-ask limit setting",
                });
            }
            match value {
                Some(value) => candidate.set_value(path, value)?,
                None => candidate.unset_value(path)?,
            }
        }
        let payload = user_config_payload(&self.user_config_path, &candidate)?;
        #[cfg(all(any(test, feature = "test-support"), unix))]
        let publication = if self.test_no_ask_directory_sync_error {
            private_file::write_private_file_with_directory_sync_error(
                &self.user_config_path,
                payload.as_bytes(),
            )
        } else {
            private_file::write_private_file_publication(&self.user_config_path, payload.as_bytes())
        };
        #[cfg(not(all(any(test, feature = "test-support"), unix)))]
        let publication = private_file::write_private_file_publication(
            &self.user_config_path,
            payload.as_bytes(),
        );
        let publication = publication.map_err(|error| DaemonError::LocalTransport {
            operation: "persist user config",
            message: error.to_string(),
        })?;
        self.user_config = candidate;
        Ok(publication)
    }

    pub fn user_config_schema() -> Vec<UserConfigSchemaEntry> {
        user_config_schema::entries()
    }

    fn apply_live_user_config_value(&mut self, key_path: &str) {
        if key_path == "relay.accept_remote_leases" {
            self.accept_remote_leases = self.user_config.relay.accept_remote_leases.unwrap_or(true);
        }
    }
}

pub fn no_ask_setting_path(path: &str) -> Option<&'static str> {
    match path.trim() {
        "agents.offload_without_asking" => Some("agents.offload_without_asking"),
        "agents.offload_daily_cap_micros" => Some("agents.offload_daily_cap_micros"),
        _ => None,
    }
}

pub fn finish_no_ask_publication(publication: PrivateFilePublication) -> Result<(), DaemonError> {
    match publication {
        PrivateFilePublication::Durable => Ok(()),
        PrivateFilePublication::PublishedDurabilityUnconfirmed { source } => {
            Err(DaemonError::MachineRequest {
                code: "config_published_durability_unconfirmed".into(),
                message: format!("The new settings were published, but the filesystem could not confirm durability ({source}). Read Settings before deciding what to do next."),
            })
        }
    }
}

fn normalize_relay_url_for_match(relay_url: &str) -> &str {
    relay_url.trim().trim_end_matches('/')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharioxUserConfig {
    #[serde(default = "default_user_config_version")]
    pub version: u32,
    #[serde(default)]
    pub providers: UserProviderConfig,
    #[serde(default)]
    pub history: UserHistoryConfig,
    #[serde(default)]
    pub artifacts: UserArtifactsConfig,
    #[serde(default)]
    pub state: UserStateConfig,
    #[serde(default)]
    pub slices: UserSlicesConfig,
    #[serde(default)]
    pub skills: UserSkillsConfig,
    #[serde(default)]
    pub ui: UserUiConfig,
    #[serde(default)]
    pub relay: UserRelayConfig,
    #[serde(default)]
    pub kernel: UserKernelConfig,
    #[serde(default)]
    pub kernel_access: UserKernelAccessConfig,
    #[serde(default)]
    pub secret_link: UserSecretLinkConfig,
    #[serde(default)]
    pub workflow: UserWorkflowConfig,
    #[serde(default)]
    pub credential_vault: UserCredentialVaultConfig,
    #[serde(default)]
    pub web_bot_auth: UserWebBotAuthConfig,
    #[serde(default)]
    pub browser: UserBrowserConfig,
    #[serde(default)]
    pub agents: UserAgentsConfig,
    #[serde(default)]
    pub store: UserStoreConfig,
}

impl Default for CharioxUserConfig {
    fn default() -> Self {
        Self {
            version: default_user_config_version(),
            providers: UserProviderConfig::default(),
            history: UserHistoryConfig::default(),
            artifacts: UserArtifactsConfig::default(),
            state: UserStateConfig::default(),
            slices: UserSlicesConfig::default(),
            skills: UserSkillsConfig::default(),
            ui: UserUiConfig::default(),
            relay: UserRelayConfig::default(),
            kernel: UserKernelConfig::default(),
            kernel_access: UserKernelAccessConfig::default(),
            secret_link: UserSecretLinkConfig::default(),
            workflow: UserWorkflowConfig::default(),
            credential_vault: UserCredentialVaultConfig::default(),
            web_bot_auth: UserWebBotAuthConfig::default(),
            browser: UserBrowserConfig::default(),
            agents: UserAgentsConfig::default(),
            store: UserStoreConfig::default(),
        }
    }
}

/// Explicit project opt-in to operator identification on agent HTTP traffic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWebBotAuthConfig {
    #[serde(default)]
    pub projects: Vec<String>,
    /// Self-hosted public HTTPS origin; enrolled kernels use their Cloud issuer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_agent: Option<String>,
}

impl UserWebBotAuthConfig {
    pub fn validate(&self) -> Result<(), DaemonError> {
        if self
            .projects
            .iter()
            .any(|project| project.trim().is_empty())
        {
            return Err(DaemonError::InvalidConfig {
                field: "web_bot_auth.projects",
                message: "project ids must not be empty",
            });
        }
        if let Some(origin) = &self.signature_agent {
            crate::web_bot_auth::validate_origin(origin)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserBrowserConfig {
    /// Off: Browser and screen video use VP8, and this kernel neither downloads nor uses Cisco's OpenH264.
    #[serde(default = "h264_by_default")]
    pub h264: bool,
}

fn h264_by_default() -> bool {
    true
}

impl Default for UserBrowserConfig {
    fn default() -> Self {
        Self {
            h264: h264_by_default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserUiConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_agent_response_layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agents_per_screen: Option<u32>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub worktree_aliases: std::collections::BTreeMap<String, String>,
}

/// What the kernel does when an agent's turn ends on the provider's usage limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageLimitResume {
    /// The person decides, on a card in the agent's pane.
    #[default]
    Ask,
    /// The kernel goes on with the turn when usage is back.
    Automatic,
}

impl UsageLimitResume {
    pub fn parse(field: &'static str, value: &str) -> Result<Self, DaemonError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ask" => Ok(Self::Ask),
            "automatic" => Ok(Self::Automatic),
            _ => Err(DaemonError::InvalidConfig {
                field,
                message: "value must be `ask` or `automatic`",
            }),
        }
    }
}

/// How the kernel exposes Chariox runtime tools to a provider run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolLoadingMode {
    /// Load tools upfront so the model can call them directly without a discovery round.
    Upfront,
    /// Keep tools deferred and load them on demand through tool search or `chariox.tools.find`.
    OnDemand,
}

impl ToolLoadingMode {
    pub fn parse(field: &'static str, value: &str) -> Result<Self, DaemonError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "upfront" => Ok(Self::Upfront),
            "on_demand" => Ok(Self::OnDemand),
            _ => Err(DaemonError::InvalidConfig {
                field,
                message: "value must be `upfront` or `on_demand`",
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAgentsConfig {
    /// Off by default: the Settings-level default remote-job policy inherited by projects, Rooms,
    /// and agents without an explicit override (`off`, `when_busy`, or `always_heavy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offload_default_policy: Option<crate::local::OffloadPolicy>,
    /// Off by default: the owner may allow agents to offload jobs and acquire machines without a decision each time,
    /// within the daily budget below; a request outside it still asks the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offload_without_asking: Option<bool>,
    /// The daily budget: what machines acquired without asking may cost per UTC day, in millionths of
    /// the account's currency. Any machine the agent names fits while the day's cost stays within it;
    /// absent, the account's own daily limit is the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offload_daily_cap_micros: Option<u64>,
    /// Asks by default: the owner may let the kernel resume agents stopped by a usage limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limit_resume: Option<UsageLimitResume>,
    /// Upfront by default: controls whether Assistant runs load everyday tools upfront
    /// (`upfront`) or defer them for on-demand discovery (`on_demand`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_tool_loading: Option<ToolLoadingMode>,
    /// On demand by default: controls whether Room agent runs load tools on demand
    /// (`on_demand`) or load their full authorized catalog upfront (`upfront`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_agent_tool_loading: Option<ToolLoadingMode>,
}

impl UserAgentsConfig {
    pub fn assistant_tool_loading_mode(&self) -> ToolLoadingMode {
        self.assistant_tool_loading
            .unwrap_or(ToolLoadingMode::Upfront)
    }

    pub fn room_agent_tool_loading_mode(&self) -> ToolLoadingMode {
        self.room_agent_tool_loading
            .unwrap_or(ToolLoadingMode::OnDemand)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRelayConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_remote_leases: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserKernelConfig {
    #[serde(default)]
    pub resource_protection: ResourceProtection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mcp_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mcp_port: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWorkflowConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_queues_per_workflow: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<UserWorkflowCodeConfig>,
}

impl UserWorkflowConfig {
    pub fn code_limits(&self) -> WorkflowCodeLimitsConfig {
        self.code
            .as_ref()
            .map(UserWorkflowCodeConfig::limits)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWorkflowCodeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_nodes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agents: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_edges: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_endpoints: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_queues: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_watchdogs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_schema_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_generated_prompt_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_memory_bytes: Option<u64>,
}

impl UserWorkflowCodeConfig {
    pub fn is_empty(&self) -> bool {
        self.max_concurrent.is_none()
            && self.max_nodes.is_none()
            && self.max_agents.is_none()
            && self.max_edges.is_none()
            && self.max_endpoints.is_none()
            && self.max_queues.is_none()
            && self.max_watchdogs.is_none()
            && self.max_schema_bytes.is_none()
            && self.max_generated_prompt_bytes.is_none()
            && self.script_timeout_ms.is_none()
            && self.script_memory_bytes.is_none()
    }

    pub fn limits(&self) -> WorkflowCodeLimitsConfig {
        WorkflowCodeLimitsConfig {
            max_concurrent: self
                .max_concurrent
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_CONCURRENT),
            max_nodes: self
                .max_nodes
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_NODES),
            max_agents: self
                .max_agents
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_AGENTS),
            max_edges: self
                .max_edges
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_EDGES),
            max_endpoints: self
                .max_endpoints
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_ENDPOINTS),
            max_queues: self
                .max_queues
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_QUEUES),
            max_watchdogs: self
                .max_watchdogs
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_WATCHDOGS),
            max_schema_bytes: self
                .max_schema_bytes
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_SCHEMA_BYTES),
            max_generated_prompt_bytes: self
                .max_generated_prompt_bytes
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_MAX_GENERATED_PROMPT_BYTES),
            script_timeout_ms: self
                .script_timeout_ms
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_SCRIPT_TIMEOUT_MS),
            script_memory_bytes: self
                .script_memory_bytes
                .unwrap_or(crate::session::DEFAULT_WORKFLOW_CODE_SCRIPT_MEMORY_BYTES),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowCodeLimitsConfig {
    pub max_concurrent: u32,
    pub max_nodes: u32,
    pub max_agents: u32,
    pub max_edges: u32,
    pub max_endpoints: u32,
    pub max_queues: u32,
    pub max_watchdogs: u32,
    pub max_schema_bytes: u32,
    pub max_generated_prompt_bytes: u32,
    pub script_timeout_ms: u64,
    pub script_memory_bytes: u64,
}

impl Default for WorkflowCodeLimitsConfig {
    fn default() -> Self {
        UserWorkflowCodeConfig::default().limits()
    }
}

fn default_user_config_version() -> u32 {
    1
}

fn read_user_config(path: &PathBuf) -> std::io::Result<String> {
    use std::io::Read;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
    }
    let mut payload = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut payload)?;
    if payload.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
    }
    Ok(payload)
}

fn load_user_config_from_path(path: &PathBuf) -> CharioxUserConfig {
    let payload = match read_user_config(path) {
        Ok(payload) => payload,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
            && fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) => {
                return CharioxUserConfig::default();
            }
        Err(_) => panic!("existing Chariox user configuration is unreadable; refusing to default security policy"),
    };
    let mut config = toml::from_str::<CharioxUserConfig>(&payload).unwrap_or_else(|_| {
        panic!(
            "existing Chariox user configuration is invalid; refusing to default security policy"
        )
    });
    if let Some(notice) = config.kernel_access.clamp_legacy() {
        eprintln!("warning: {notice} ({})", path.display());
        crate::logging::warn_with_fields(
            "config.kernel_access",
            notice,
            serde_json::json!({ "user_config_path": path.display().to_string() }),
        );
    }
    if let Some(notice) = config.providers.workspace_live_sync.clamp_discontinued() {
        eprintln!("warning: {notice} ({})", path.display());
        crate::logging::warn_with_fields(
            "config.providers",
            notice,
            serde_json::json!({ "user_config_path": path.display().to_string() }),
        );
    }
    reject_test_persistence_paths_in_default_user_config(path, &config);
    config
}

fn persist_user_config(path: &PathBuf, config: &CharioxUserConfig) -> Result<(), DaemonError> {
    let payload = user_config_payload(path, config)?;
    write_private_file(path, payload.as_bytes()).map_err(|error| DaemonError::LocalTransport {
        operation: "persist user config",
        message: error.to_string(),
    })
}

fn user_config_payload(path: &PathBuf, config: &CharioxUserConfig) -> Result<String, DaemonError> {
    reject_test_persistence_paths_for_persist(path, config)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| DaemonError::LocalTransport {
            operation: "persist user config",
            message: error.to_string(),
        })?;
    }
    let mut document =
        toml::Table::try_from(config).map_err(|error| DaemonError::LocalTransport {
            operation: "persist user config",
            message: error.to_string(),
        })?;
    // The owner edits this list by hand while the kernel runs; keep the file's current one.
    let standing_holders = kernel_access::standing_holder_entries(path);
    if !standing_holders.is_empty() {
        if let Some(toml::Value::Table(section)) = document.get_mut("kernel_access") {
            section.insert(
                "standing_holders".into(),
                toml::Value::Array(standing_holders),
            );
        }
    }
    let payload =
        toml::to_string_pretty(&document).map_err(|error| DaemonError::LocalTransport {
            operation: "persist user config",
            message: error.to_string(),
        })?;
    Ok(payload)
}

fn reject_test_persistence_paths_in_default_user_config(
    path: &PathBuf,
    config: &CharioxUserConfig,
) {
    if path != &DaemonConfig::default_user_config_path() {
        return;
    }
    if user_config_has_test_persistence_path(config) {
        panic!(
            "default Chariox user config contains test persistence paths under chariox-tests; remove history/state test paths from {}",
            path.display()
        );
    }
}

fn reject_test_persistence_paths_for_persist(
    path: &PathBuf,
    config: &CharioxUserConfig,
) -> Result<(), DaemonError> {
    if path == &DaemonConfig::default_user_config_path()
        && user_config_has_test_persistence_path(config)
    {
        return Err(DaemonError::InvalidConfig {
            field: "user_config",
            message: "default user config must not persist test paths under chariox-tests",
        });
    }
    Ok(())
}

fn user_config_has_test_persistence_path(config: &CharioxUserConfig) -> bool {
    [
        config.history.operational.path.as_deref(),
        config.artifacts.operational.root.as_deref(),
        config.artifacts.operational.index_path.as_deref(),
        config.state.path.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(is_test_persistence_path)
}

fn is_test_persistence_path(path: &str) -> bool {
    path.contains("/chariox-tests/") || path.contains("\\chariox-tests\\")
}

fn normalized_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn validate_config_key_path(key_path: &str) -> Result<(), DaemonError> {
    validate_non_empty("config_path", key_path)?;
    if !key_path.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }) {
        return Err(DaemonError::InvalidConfig {
            field: "config_path",
            message: "path must contain dot-separated alphanumeric keys",
        });
    }
    Ok(())
}

fn default_os_name() -> String {
    match std::env::consts::OS {
        "macos" => "macOS".to_string(),
        "windows" => "Windows".to_string(),
        "linux" => "Linux".to_string(),
        "ios" => "iOS".to_string(),
        "android" => "Android".to_string(),
        other => other.to_string(),
    }
}

fn validate_non_empty(field: &'static str, value: &str) -> Result<(), DaemonError> {
    if value.trim().is_empty() {
        return Err(DaemonError::InvalidConfig {
            field,
            message: "value must not be empty",
        });
    }

    Ok(())
}

fn validate_optional_nonzero(field: &'static str, value: Option<u32>) -> Result<(), DaemonError> {
    if value == Some(0) {
        return Err(DaemonError::InvalidConfig {
            field,
            message: "value must not be zero",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod mp11_config_tests {
    use super::*;
    #[test]
    fn mp11_existing_invalid_or_unreadable_config_never_defaults() {
        let root = std::env::temp_dir().join(format!("mp11-config-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "kernel_access = [ malformed").unwrap();
        let malformed = std::panic::catch_unwind(|| load_user_config_from_path(&path)).is_err();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let unreadable = std::panic::catch_unwind(|| load_user_config_from_path(&path)).is_err();
        fs::remove_dir_all(root).unwrap();
        assert!(
            malformed,
            "malformed config silently replaced security policy with defaults"
        );
        assert!(
            unreadable,
            "unreadable config silently replaced security policy with defaults"
        );
    }

    #[cfg(unix)]
    #[test]
    fn mp11_config_publication_does_not_follow_destination_symlink() {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("mp11-config-alias-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let unrelated = root.join("unrelated");
        fs::write(&unrelated, "unchanged").unwrap();
        let path = root.join("config.toml");
        symlink(&unrelated, &path).unwrap();
        persist_user_config(&path, &CharioxUserConfig::default()).unwrap();
        let intact = fs::read_to_string(&unrelated).unwrap() == "unchanged";
        fs::remove_dir_all(root).unwrap();
        assert!(intact, "config write modified unrelated symlink target");
    }
}
