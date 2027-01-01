// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::mcp::CharioxMcpServerConfig;
use crate::session::unix_epoch_ms;

use super::launch_contract::{
    default_provider_control_capabilities, default_provider_owner_user_id,
    provider_uses_inferred_runtime_mcp_binding, AgentExecutionMode, AgentPermissionLevel,
    ExternalProviderImportMetadata, LaunchProviderRequest, ProviderLaunchResult,
    ProviderResumeState, ProviderWriteAccessMode,
};
use super::types::{
    AgentEndpointMode, ControlCapability, ControlOperation, ProviderClientInterface,
    ProviderRunState,
};

#[derive(Clone, PartialEq, Eq)]
enum NativeCheckpointImport {
    Pending(std::sync::Arc<super::ProviderNativeCheckpoint>),
    Imported(std::sync::Arc<super::ProviderNativeCheckpoint>),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProviderRun {
    id: String,
    session_id: String,
    agent_instance_id: Option<String>,
    #[serde(default = "default_provider_owner_user_id")]
    owner_user_id: String,
    adapter_key: String,
    provider: String,
    account_profile: String,
    #[serde(skip)]
    pub resolved_provider_account: Option<crate::account_profile::ResolvedProviderAccount>,
    model: String,
    variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    usage_tokens_total: Option<u64>,
    #[serde(default, skip_serializing_if = "ProviderRunTokenUsage::is_empty")]
    usage: ProviderRunTokenUsage,
    /// Prompt-bound accounting identity; never used to select a runtime model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_accounting_model: Option<String>,
    /// The exact turn ledger could not be read; Home must retry its settled receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_accounting_pending: Option<String>,
    state: ProviderRunState,
    endpoint_mode: AgentEndpointMode,
    #[serde(default, skip_serializing_if = "ProviderClientInterface::is_chariox")]
    client_interface: ProviderClientInterface,
    process_label: String,
    pty_target: Option<String>,
    pty_program: Option<String>,
    pty_args: Vec<String>,
    pty_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pty_env_remove: Vec<String>,
    /// Request-level removals before adapter and isolation augmentation.
    /// Restored runs lack this provenance and conservatively reload once.
    #[serde(skip)]
    requested_provider_env_remove: Option<Vec<String>>,
    working_directory: Option<PathBuf>,
    /// MP-08 / MP-10 / MP-11: actual launch discovery inputs, never auth or wire.
    #[serde(skip)]
    native_skill_discovery_environment: BTreeMap<String, String>,
    structured_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_mcp_server_url: Option<String>,
    runtime_mcp_auth_token: Option<String>,
    #[serde(skip)]
    agent_cli_endpoint: Option<String>,
    /// Workflow-only runtime actions are projected after this run is selected
    /// for workflow execution, keeping ordinary turns' tool surface small.
    #[serde(skip)]
    workflow_tools_enabled: bool,
    /// Identifies the workflow node whose first turn received this provider's
    /// fresh context. Runtime-only because a restart may safely flush again.
    #[serde(skip)]
    workflow_fresh_context_node_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mcp_servers: Vec<CharioxMcpServerConfig>,
    #[serde(
        default,
        skip_serializing_if = "crate::extension::RemoteExtensionManifest::is_empty"
    )]
    remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    /// Cache freshness at actual provider launch. Metadata synchronization must
    /// not make a provider's already-cached tool list appear refreshed. This is
    /// local runtime state, never a serialized capability or authorization.
    #[serde(skip)]
    launched_remote_extension_manifest_hash: Option<String>,
    #[serde(skip)]
    observed_remote_extension_manifest_hash: Option<String>,
    /// Process-local ordering token for competing manifest writers, including
    /// equal-value updates. It is never sent to peers or restored from disk.
    #[serde(skip)]
    remote_extension_manifest_revision: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    provider_config_overrides: BTreeMap<String, serde_json::Value>,
    #[serde(
        default,
        skip_serializing_if = "ProviderWriteAccessMode::is_unrestricted"
    )]
    write_access_mode: ProviderWriteAccessMode,
    #[serde(skip)]
    workspace_live_sync_roots: Vec<PathBuf>,
    /// The provider's ordinary PATH before any worker-preparation projection.
    /// Preparation rebinds must rebuild from this stable base so a previous
    /// definition's derived directories cannot leak into a later definition.
    #[serde(skip)]
    preparation_base_path: Option<String>,
    /// Runtime-only marker for the provider process used for read-only
    /// discovery. Ordinary provider turns must retain explicitly selected
    /// Git/SSH bindings, while discovery must scrub ambient parent controls.
    #[serde(skip)]
    read_only_discovery: bool,
    /// Runtime-only: the failed turn this run reruns on an agent substitute.
    #[serde(skip)]
    turn_substitute: Option<super::TurnSubstitute>,
    /// Runtime-only: its agent's profile or limit changed while this process ran, so the next
    /// step boundary or dispatch replaces the process.
    #[serde(skip)]
    settings_stale: bool,
    /// Whether this provider run took in a guest's words since it started or since the owner's
    /// last own turn began. Persisted across hot reload via `RunIdentity` so between-turn shell
    /// processes cannot escalate after a guest turn ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    took_guest_words_since_owner_turn: bool,
    #[serde(skip)]
    metadata_only_discovery: bool,
    /// Runtime-only: who stopped this run while it was still starting (row 1527).
    #[serde(skip)]
    start_stopped_by: Option<crate::durable_state::agent_lifecycle::CancelInitiator>,
    #[serde(skip)]
    utility_system_prompt_file: Option<PathBuf>,
    #[serde(skip)]
    project_environment_revision: Option<String>,
    /// Runtime-only: true when the Room's Project Environment configured `PATH`
    /// for this launch, so `put_chariox_command_on_path` preserves Room `PATH`
    /// precedence instead of prepending the `chariox` folder ahead of Room tools.
    #[serde(skip)]
    preserve_room_path_precedence: bool,
    #[serde(default, skip_serializing_if = "AgentExecutionMode::is_build")]
    execution_mode: AgentExecutionMode,
    #[serde(default, skip_serializing_if = "AgentPermissionLevel::is_yolo")]
    permission_level: AgentPermissionLevel,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    control_capabilities: Vec<ControlCapability>,
    #[serde(default, skip_serializing_if = "ProviderResumeState::is_empty")]
    resume_state: ProviderResumeState,
    // Keep the artifact through verified startup until the first native turn is accepted.
    #[serde(skip)]
    native_checkpoint: Option<NativeCheckpointImport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_provider_import: Option<ExternalProviderImportMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    terminal_diagnostic: Option<String>,
    #[serde(skip)]
    unwritten_prompt_to_redispatch: Option<String>,
    started_at_ms: u64,
    // Clones share it, so a Claude child the run actor restarts moves it for every
    // holder of the run.
    #[serde(skip)]
    process_started_at_ms: ProcessStart,
    // Clones share it: the launch records the process, the handshake reads it.
    #[serde(skip)]
    launched_process: LaunchedProcess,
    last_activity_at_ms: u64,
    /// When the provider last wrote output; the run's start until it does.
    /// Kept in memory only: a restarted kernel counts a turn's quiet from its start.
    #[serde(skip)]
    last_output_at_ms: u64,
    /// When the provider became ready for prompts; 0 until then. Kept in memory only.
    #[serde(skip)]
    ready_at_ms: u64,
}

impl std::fmt::Debug for RuntimeProviderRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeProviderRun")
            .field("id", &self.id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl RuntimeProviderRun {
    pub fn new(
        id: impl Into<String>,
        request: &LaunchProviderRequest,
        launch_result: ProviderLaunchResult,
    ) -> Self {
        let now = unix_epoch_ms();
        let preparation_base_path = provider_preparation_base_path(&launch_result);
        let native_skill_discovery_environment =
            super::skill_inventory::capture_launch_skill_environment(
                &launch_result.pty_env,
                &launch_result.pty_env_remove,
            );
        Self {
            id: id.into(),
            session_id: request.session_id.clone(),
            agent_instance_id: request.agent_id.clone(),
            owner_user_id: request.owner_user_id.clone(),
            adapter_key: request.adapter_key.clone(),
            provider: request.provider.clone(),
            account_profile: request.account_profile.clone(),
            resolved_provider_account: request.resolved_provider_account.clone(),
            model: request.model.clone(),
            variant: request.variant.clone(),
            service_tier: request.service_tier.clone(),
            usage_tokens_total: None,
            usage: ProviderRunTokenUsage::default(),
            turn_accounting_model: None,
            turn_accounting_pending: None,
            state: ProviderRunState::Starting,
            endpoint_mode: launch_result.endpoint_mode,
            client_interface: request.client_interface,
            process_label: launch_result.process_label,
            pty_target: launch_result.pty_target,
            pty_program: launch_result.pty_program,
            pty_args: launch_result.pty_args,
            pty_env: launch_result.pty_env,
            pty_env_remove: launch_result.pty_env_remove,
            requested_provider_env_remove: Some(request.provider_env_remove.clone()),
            working_directory: launch_result.working_directory,
            native_skill_discovery_environment,
            structured_endpoint: launch_result.structured_endpoint,
            runtime_mcp_server_url: request
                .runtime_mcp_binding
                .as_ref()
                .map(|binding| binding.server_url.clone()),
            runtime_mcp_auth_token: request
                .runtime_mcp_binding
                .as_ref()
                .map(|binding| binding.auth_token.clone()),
            agent_cli_endpoint: request.agent_cli_endpoint.clone(),
            workflow_tools_enabled: false,
            workflow_fresh_context_node_run_id: None,
            mcp_servers: request.mcp_servers.clone(),
            remote_extension_manifest: request.remote_extension_manifest.clone(),
            launched_remote_extension_manifest_hash: Some(
                request.remote_extension_manifest.manifest_hash(),
            ),
            observed_remote_extension_manifest_hash: None,
            remote_extension_manifest_revision: 0,
            provider_config_overrides: request.provider_config_overrides.clone(),
            write_access_mode: request.write_access_mode,
            workspace_live_sync_roots: request.workspace_live_sync_roots.clone(),
            preparation_base_path,
            read_only_discovery: false,
            turn_substitute: request.turn_substitute.clone(),
            settings_stale: false,
            took_guest_words_since_owner_turn: false,
            metadata_only_discovery: false,
            utility_system_prompt_file: None,
            project_environment_revision: request.project_environment_revision.clone(),
            preserve_room_path_precedence: request.provider_cli_env.configured_path.is_some(),
            execution_mode: request.execution_mode.unwrap_or_default(),
            permission_level: request.permission_level.unwrap_or_default(),
            control_capabilities: default_provider_control_capabilities(
                &request.adapter_key,
                request.runtime_mcp_binding.is_some(),
            ),
            resume_state: request.resume_state.clone().unwrap_or_default(),
            native_checkpoint: request
                .native_checkpoint
                .clone()
                .map(|checkpoint| NativeCheckpointImport::Pending(std::sync::Arc::new(checkpoint))),
            external_provider_import: request.external_provider_import.clone(),
            provider_session_id: request
                .resume_state
                .as_ref()
                .and_then(|state| state.provider_session_id(&request.adapter_key))
                .map(str::to_string),
            terminal_diagnostic: None,
            unwritten_prompt_to_redispatch: None,
            start_stopped_by: None,
            started_at_ms: now,
            process_started_at_ms: ProcessStart::default(),
            launched_process: LaunchedProcess::default(),
            last_activity_at_ms: now,
            last_output_at_ms: now,
            ready_at_ms: 0,
        }
    }

    pub fn from_control_capability_inference(
        id: impl Into<String>,
        session_id: String,
        agent_instance_id: Option<String>,
        adapter_key: String,
    ) -> Self {
        let inferred_has_runtime_mcp_binding =
            provider_uses_inferred_runtime_mcp_binding(&adapter_key);
        let now = unix_epoch_ms();
        Self {
            id: id.into(),
            session_id,
            agent_instance_id,
            owner_user_id: default_provider_owner_user_id(),
            adapter_key: adapter_key.clone(),
            provider: adapter_key.clone(),
            account_profile: "default".to_string(),
            resolved_provider_account: None,
            model: String::new(),
            variant: None,
            service_tier: None,
            usage_tokens_total: None,
            usage: ProviderRunTokenUsage::default(),
            turn_accounting_model: None,
            turn_accounting_pending: None,
            state: ProviderRunState::Starting,
            endpoint_mode: AgentEndpointMode::Managed,
            client_interface: ProviderClientInterface::Chariox,
            process_label: "inferred-control-capabilities".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            requested_provider_env_remove: None,
            working_directory: None,
            native_skill_discovery_environment: BTreeMap::new(),
            structured_endpoint: None,
            runtime_mcp_server_url: None,
            runtime_mcp_auth_token: inferred_has_runtime_mcp_binding
                .then(|| "inferred-managed-mcp".to_string()),
            agent_cli_endpoint: None,
            workflow_tools_enabled: false,
            workflow_fresh_context_node_run_id: None,
            mcp_servers: Vec::new(),
            remote_extension_manifest: crate::extension::RemoteExtensionManifest::default(),
            launched_remote_extension_manifest_hash: None,
            observed_remote_extension_manifest_hash: None,
            remote_extension_manifest_revision: 0,
            provider_config_overrides: BTreeMap::new(),
            write_access_mode: ProviderWriteAccessMode::Unrestricted,
            workspace_live_sync_roots: Vec::new(),
            preparation_base_path: None,
            read_only_discovery: false,
            turn_substitute: None,
            settings_stale: false,
            took_guest_words_since_owner_turn: false,
            metadata_only_discovery: false,
            utility_system_prompt_file: None,
            project_environment_revision: None,
            preserve_room_path_precedence: false,
            execution_mode: AgentExecutionMode::default(),
            permission_level: AgentPermissionLevel::default(),
            control_capabilities: default_provider_control_capabilities(
                &adapter_key,
                inferred_has_runtime_mcp_binding,
            ),
            resume_state: ProviderResumeState::default(),
            native_checkpoint: None,
            external_provider_import: None,
            provider_session_id: None,
            terminal_diagnostic: None,
            unwritten_prompt_to_redispatch: None,
            start_stopped_by: None,
            started_at_ms: now,
            process_started_at_ms: ProcessStart::default(),
            launched_process: LaunchedProcess::default(),
            last_activity_at_ms: now,
            last_output_at_ms: now,
            ready_at_ms: 0,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn agent_instance_id(&self) -> Option<&str> {
        self.agent_instance_id.as_deref()
    }
    pub fn enroll_local_owner(&mut self, owner: &str) -> Result<(), DaemonError> {
        if self.owner_user_id != crate::session::DEFAULT_LOCAL_USER_ID {
            return Err(DaemonError::InvalidConfig {
                field: "provider account authority",
                message: "only a local run can follow Cloud enrollment",
            });
        }
        if let Some(account) = self.resolved_provider_account.as_mut() {
            account.enroll_local_runtime_owner(owner)?;
        }
        self.owner_user_id = owner.into();
        Ok(())
    }

    /// Row 1900: for a handed-over run, which has no resolved provider account yet.
    #[cfg(unix)]
    pub fn follow_joined_account(&mut self, owner: &str) {
        self.owner_user_id = owner.into();
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }
    pub fn adapter_key(&self) -> &str {
        &self.adapter_key
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub fn account_profile(&self) -> &str {
        &self.account_profile
    }
    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn variant(&self) -> Option<&str> {
        self.variant.as_deref()
    }

    pub fn service_tier(&self) -> Option<&str> {
        self.service_tier.as_deref()
    }

    pub fn control_capabilities(&self) -> &[ControlCapability] {
        &self.control_capabilities
    }

    pub fn supports_control_operation(&self, operation: ControlOperation) -> bool {
        self.control_capabilities
            .iter()
            .any(|capability| capability.operation() == operation)
    }

    pub fn set_model(&mut self, model: impl Into<String>) {
        self.model = model.into();
        if self.metadata_only_discovery && self.adapter_key() == "claude" {
            self.pty_args = self.metadata_only_claude_args();
        }
    }

    pub fn set_variant(&mut self, variant: Option<String>) {
        self.variant = variant.and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        });
    }

    pub fn set_service_tier(&mut self, service_tier: Option<String>) {
        self.service_tier = service_tier.and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        });
    }

    pub fn usage_tokens_total(&self) -> Option<u64> {
        self.usage_tokens_total
    }

    pub fn usage(&self) -> ProviderRunTokenUsage {
        self.usage
    }

    pub fn turn_accounting_model(&self) -> Option<&str> {
        self.turn_accounting_model.as_deref()
    }

    pub fn pending_turn_accounting_prompt(&self) -> Option<&str> {
        self.turn_accounting_pending.as_deref()
    }

    pub fn set_pending_turn_accounting_prompt(&mut self, prompt: Option<String>) {
        self.turn_accounting_pending = prompt;
    }

    pub fn set_turn_accounting_model(&mut self, model: Option<String>) {
        self.turn_accounting_model = model;
    }

    pub fn set_usage_tokens_total(&mut self, usage_tokens_total: Option<u64>) {
        self.usage_tokens_total = usage_tokens_total;
        self.usage.total_tokens = usage_tokens_total;
    }

    pub fn set_usage(&mut self, usage: ProviderRunTokenUsage) {
        self.usage = usage;
        self.usage_tokens_total = usage.total_tokens;
    }

    pub fn state(&self) -> ProviderRunState {
        self.state
    }
    pub fn endpoint_mode(&self) -> AgentEndpointMode {
        self.endpoint_mode
    }
    pub fn client_interface(&self) -> ProviderClientInterface {
        self.client_interface
    }
    pub fn process_label(&self) -> &str {
        &self.process_label
    }
    pub fn pty_target(&self) -> Option<&str> {
        self.pty_target.as_deref()
    }
    pub fn clear_pty_target(&mut self) {
        self.pty_target = None;
    }
    pub fn pty_program(&self) -> Option<&str> {
        self.pty_program.as_deref()
    }
    pub fn pty_args(&self) -> &[String] {
        &self.pty_args
    }
    pub fn pty_env(&self) -> &BTreeMap<String, String> {
        &self.pty_env
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_pty_env(mut self, pty_env: BTreeMap<String, String>) -> Self {
        self.pty_env = pty_env;
        self
    }

    /// Only the provider process and the jobs its agent starts receive the agent
    /// credential. Keeping it out of the stored launch environment also keeps it
    /// out of snapshots.
    pub fn process_environment(&self) -> BTreeMap<String, String> {
        let mut environment = self.pty_env.clone();
        self.add_agent_cli_credential(&mut environment, None);
        environment
    }

    /// The run's own way into its kernel: the endpoint, the run's credential and
    /// the `chariox` command on PATH. Nothing is added for a run without one.
    /// `work`: the job or watched process this is for, when its start is recorded.
    pub fn add_agent_cli_credential(
        &self,
        environment: &mut BTreeMap<String, String>,
        work: Option<&str>,
    ) {
        let Some(endpoint) = &self.agent_cli_endpoint else {
            return;
        };
        let Some(token) = crate::boundary_helpers::agent_cli_token_for_run(self, work) else {
            return;
        };
        environment.insert("CHARIOX_KERNEL_URL".into(), endpoint.clone());
        environment.insert("CHARIOX_AGENT_CLI_TOKEN".into(), token);
        put_chariox_command_on_path_with_precedence(
            environment,
            self.preserve_room_path_precedence,
        );
    }

    pub fn requested_provider_env_remove(&self) -> Option<&[String]> {
        self.requested_provider_env_remove.as_deref()
    }

    pub fn pty_env_remove(&self) -> &[String] {
        &self.pty_env_remove
    }
    pub fn native_skill_discovery_environment(&self) -> &BTreeMap<String, String> {
        &self.native_skill_discovery_environment
    }

    pub fn working_directory(&self) -> Option<&PathBuf> {
        self.working_directory.as_ref()
    }
    pub fn structured_endpoint(&self) -> Option<&str> {
        self.structured_endpoint.as_deref()
    }
    pub fn runtime_mcp_auth_token(&self) -> Option<&str> {
        self.runtime_mcp_auth_token.as_deref()
    }

    pub fn runtime_mcp_server_url(&self) -> Option<&str> {
        self.runtime_mcp_server_url.as_deref()
    }

    pub fn mcp_servers(&self) -> &[CharioxMcpServerConfig] {
        &self.mcp_servers
    }

    pub fn remote_extension_manifest(&self) -> &crate::extension::RemoteExtensionManifest {
        &self.remote_extension_manifest
    }

    pub fn remote_extension_catalog_matches_launch(
        &self,
        desired: &crate::extension::RemoteExtensionManifest,
    ) -> bool {
        self.observed_remote_extension_manifest_hash
            .as_deref()
            .or(self.launched_remote_extension_manifest_hash.as_deref())
            == Some(desired.manifest_hash().as_str())
    }

    pub fn observe_remote_extension_catalog(&mut self, expected_hash: &str) -> bool {
        if self.state == ProviderRunState::Ended
            || self.remote_extension_manifest.manifest_hash() != expected_hash
        {
            return false;
        }
        self.observed_remote_extension_manifest_hash = Some(expected_hash.into());
        true
    }

    pub fn remote_extension_manifest_revision(&self) -> u64 {
        self.remote_extension_manifest_revision
    }

    pub fn provider_config_overrides(&self) -> &BTreeMap<String, serde_json::Value> {
        &self.provider_config_overrides
    }

    /// Whether the agent of this run was started by another agent.
    pub fn is_sub_agent(&self) -> bool {
        super::launch_contract::overrides_mark_sub_agent(&self.provider_config_overrides)
    }

    pub fn is_assistant(&self) -> bool {
        super::launch_contract::overrides_mark_assistant(&self.provider_config_overrides)
    }

    pub fn set_remote_extension_manifest(
        &mut self,
        manifest: crate::extension::RemoteExtensionManifest,
    ) {
        self.remote_extension_manifest_revision = self
            .remote_extension_manifest_revision
            .checked_add(1)
            .expect("provider manifest revision exhausted");
        self.remote_extension_manifest = manifest;
        self.touch_activity();
    }

    pub fn write_access_mode(&self) -> ProviderWriteAccessMode {
        self.write_access_mode
    }

    pub fn workspace_live_sync_roots(&self) -> &[PathBuf] {
        &self.workspace_live_sync_roots
    }

    pub fn execution_mode(&self) -> AgentExecutionMode {
        self.execution_mode
    }

    pub fn permission_level(&self) -> AgentPermissionLevel {
        self.permission_level
    }

    pub fn set_execution_config(
        &mut self,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
    ) {
        self.execution_mode = execution_mode;
        self.permission_level = permission_level;
        if self.adapter_key == "claude" {
            super::claude::apply_claude_root_yolo_environment(&mut self.pty_env, permission_level);
        }
        self.touch_activity();
    }

    pub fn settings_stale(&self) -> bool {
        self.settings_stale
    }

    pub fn mark_settings_stale(&mut self) {
        self.settings_stale = true;
    }

    pub fn took_guest_words_since_owner_turn(&self) -> bool {
        self.took_guest_words_since_owner_turn
    }

    pub fn set_took_guest_words_since_owner_turn(&mut self, value: bool) {
        self.took_guest_words_since_owner_turn = value;
    }

    /// Owner admission may replace a draft id before the first dispatch.
    pub fn bind_turn_substitute_to_admitted_prompt(
        &mut self,
        requested_prompt_id: &str,
        admitted_prompt_id: &str,
    ) -> Result<bool, crate::error::DaemonError> {
        let Some(turn) = self.turn_substitute.as_mut() else {
            return Ok(false);
        };
        if turn.prompt_id != requested_prompt_id {
            return Err(crate::error::DaemonError::InternalInvariant {
                operation: "bind admitted substitute turn",
                message: "The substitute turn does not match the prompt admission".into(),
            });
        }
        turn.prompt_id = admitted_prompt_id.to_string();
        Ok(true)
    }

    pub fn turn_substitute(&self) -> Option<&super::TurnSubstitute> {
        self.turn_substitute.as_ref()
    }

    /// The substitutes the turn of `prompt` has run on when this run is the
    /// substitute serving it; empty otherwise.
    pub fn substitutes_serving(
        &self,
        prompt: &crate::session::PromptQueueItem,
    ) -> Vec<crate::agent::AgentSubstituteProfile> {
        self.turn_substitute
            .as_ref()
            .filter(|turn| turn.serves(prompt))
            .map(|turn| turn.tried.clone())
            .unwrap_or_default()
    }

    pub fn project_environment_revision(&self) -> Option<&str> {
        self.project_environment_revision.as_deref()
    }

    pub fn metadata_only_discovery(&self) -> bool {
        self.metadata_only_discovery
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_working_directory_for_test(mut self, directory: PathBuf) -> Self {
        self.working_directory = Some(directory);
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_started_at_ms_for_test(mut self, at_ms: u64) -> Self {
        self.started_at_ms = at_ms;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_ready_at_ms_for_test(mut self, at_ms: u64) -> Self {
        self.ready_at_ms = at_ms;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_last_output_at_ms_for_test(mut self, at_ms: u64) -> Self {
        self.last_output_at_ms = at_ms;
        self
    }

    /// MP-08: Ephemeral utility clone only; never persist or mutate the ordinary run.
    pub fn set_metadata_only_discovery(&mut self, directory: PathBuf) {
        self.metadata_only_discovery = true;
        self.read_only_discovery = true;
        self.working_directory = Some(directory);
        self.resume_state = ProviderResumeState::default();
        self.mcp_servers.clear();
        self.runtime_mcp_server_url = None;
        self.runtime_mcp_auth_token = None;
        self.provider_config_overrides.clear();
        self.keep_only_fresh_child_env();
        if self.adapter_key() == "claude" {
            self.pty_args = self.metadata_only_claude_args();
        } else if self.adapter_key() == "antigravity" {
            self.pty_args = self.metadata_only_antigravity_args();
        }
    }

    fn keep_only_fresh_child_env(&mut self) {
        self.pty_env.retain(|name, _| {
            matches!(
                name.as_str(),
                "HOME"
                    | "PATH"
                    | "CODEX_HOME"
                    | "CLAUDE_CONFIG_DIR"
                    | "XDG_DATA_HOME"
                    | "XDG_CONFIG_HOME"
                    | "XDG_STATE_HOME"
                    | "OPENCODE_CONFIG_DIR"
                    | "CHARIOX_ANTIGRAVITY_GEMINI_DIR"
                    | "GEMINI_HOME"
                    | "AGY_CLI_FORCE_FILE_TOKEN_STORAGE"
                    | "AGY_CLI_DISABLE_AUTO_UPDATE"
                    | "DISABLE_AUTOUPDATER"
                    | "TERM"
                    | "COLORTERM"
            )
        });
    }

    /// A Claude run on its native bridge (headless or a native terminal) has no structured I/O.
    /// A setup turn the person asked for (publishing a new Room) runs on this ephemeral clone
    /// instead: a fresh official `claude -p` child in the run's folder, account and model that
    /// may run only `git` and `gh`, so it never needs an approval it has no way to ask for.
    /// The clone has its own id so the run's own process resources stay untouched.
    pub fn room_commands_claude_clone(&self, hidden_system_context: &str) -> Self {
        debug_assert_eq!(self.adapter_key(), "claude");
        let mut clone = self.clone();
        clone.id = format!("{}-room-commands", self.id);
        clone.resume_state = ProviderResumeState::default();
        clone.mcp_servers.clear();
        clone.runtime_mcp_server_url = None;
        clone.runtime_mcp_auth_token = None;
        clone.provider_config_overrides.clear();
        clone.keep_only_fresh_child_env();
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--disable-slash-commands",
            "--permission-mode",
            "default",
            "--allowedTools",
            "Bash(git:*)",
            "Bash(gh:*)",
        ]
        .map(String::from)
        .into();
        let model = super::claude::normalized_claude_model(&self.model);
        if model != "default" {
            args.extend(["--model".into(), model]);
        }
        if !hidden_system_context.is_empty() {
            args.extend([
                "--append-system-prompt".into(),
                hidden_system_context.to_string(),
            ]);
        }
        clone.pty_args = super::managed_isolation::fresh_provider_child_args(
            &self.pty_args,
            args,
            super::managed_isolation::FreshChildFolder::RunFolder,
        );
        clone
    }

    // Metadata utilities own a fresh CLI command. Keep that executable
    // selection aligned when a definite model rejection triggers a retry.
    fn metadata_only_claude_args(&self) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "-p".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--no-session-persistence".into(),
            "--tools".into(),
            "".into(),
            "--strict-mcp-config".into(),
            "--setting-sources".into(),
            "".into(),
            "--disable-slash-commands".into(),
            "--permission-mode".into(),
            "plan".into(),
        ];
        if self.model != "default" {
            args.extend([
                "--model".into(),
                self.model
                    .strip_prefix("claude/")
                    .unwrap_or(&self.model)
                    .to_string(),
            ]);
        }
        if let Some(path) = &self.utility_system_prompt_file {
            args.extend([
                "--append-system-prompt-file".into(),
                path.display().to_string(),
            ]);
        }
        super::managed_isolation::fresh_provider_child_args(
            &self.pty_args,
            args,
            super::managed_isolation::FreshChildFolder::Empty,
        )
    }

    fn metadata_only_antigravity_args(&self) -> Vec<String> {
        let args = super::antigravity::antigravity_acp_profile_args(&self.pty_env);
        super::managed_isolation::fresh_provider_child_args(
            &self.pty_args,
            args,
            super::managed_isolation::FreshChildFolder::Empty,
        )
    }

    /// Only the isolated Claude assessment clone receives this private input file.
    /// It is kept so a model-retry rebuild of the fresh command still carries it.
    pub fn append_claude_utility_system_prompt_file(&mut self, path: &std::path::Path) {
        debug_assert!(self.metadata_only_discovery && self.adapter_key() == "claude");
        self.utility_system_prompt_file = Some(path.to_path_buf());
        self.pty_args = self.metadata_only_claude_args();
    }

    pub fn read_only_discovery(&self) -> bool {
        self.read_only_discovery
    }

    pub fn set_read_only_discovery(&mut self, enabled: bool) {
        self.read_only_discovery = enabled;
        self.touch_activity();
    }

    pub fn set_preparation_environment(
        &mut self,
        home: impl Into<String>,
        path: impl Into<String>,
    ) -> Result<(), DaemonError> {
        let home = home.into();
        let path = path.into();
        let mut pty_args = self.pty_args.clone();
        super::managed_isolation::apply_preparation_home_to_managed_launch(
            &mut pty_args,
            Path::new(&home),
            &path,
        )?;
        self.pty_args = pty_args;
        self.native_skill_discovery_environment
            .insert("HOME".to_string(), home.clone());
        self.pty_env.insert("HOME".to_string(), home);
        self.pty_env.insert("PATH".to_string(), path);
        self.touch_activity();
        Ok(())
    }

    pub fn preparation_environment(&self) -> Option<(String, String)> {
        let home = self.pty_env.get("HOME")?;
        if !super::managed_isolation::is_kernel_preparation_home(Path::new(home)) {
            return None;
        }
        let path = self.pty_env.get("PATH")?;
        Some((home.clone(), path.clone()))
    }

    pub fn requires_workspace_live_sync(&self) -> bool {
        self.write_access_mode.requires_workspace_live_sync()
    }

    pub fn tracks_workspace_live_sync(&self) -> bool {
        self.write_access_mode.tracks_workspace_live_sync()
    }

    pub fn uses_workspace_live_sync(&self) -> bool {
        self.write_access_mode.uses_workspace_live_sync()
    }

    pub fn native_checkpoint(&self) -> Option<&super::ProviderNativeCheckpoint> {
        match self.native_checkpoint.as_ref()? {
            NativeCheckpointImport::Pending(checkpoint)
            | NativeCheckpointImport::Imported(checkpoint) => Some(checkpoint.as_ref()),
        }
    }

    pub fn native_checkpoint_needs_import(&self) -> bool {
        matches!(
            self.native_checkpoint.as_ref(),
            Some(NativeCheckpointImport::Pending(_))
        )
    }

    pub fn mark_native_checkpoint_imported(&mut self) {
        if let Some(NativeCheckpointImport::Pending(checkpoint)) = self.native_checkpoint.as_ref() {
            let checkpoint = std::sync::Arc::clone(checkpoint);
            self.native_checkpoint = Some(NativeCheckpointImport::Imported(checkpoint));
        }
    }

    pub fn clear_native_checkpoint(&mut self) {
        self.native_checkpoint = None;
    }

    pub fn resume_state(&self) -> &ProviderResumeState {
        &self.resume_state
    }

    pub fn set_resume_state(&mut self, resume_state: ProviderResumeState) {
        if self.resume_state.required_native_session().is_some()
            && resume_state.required_native_session().is_none()
        {
            self.clear_native_checkpoint();
        }
        self.resume_state = resume_state;
    }

    pub fn external_provider_import(&self) -> Option<&ExternalProviderImportMetadata> {
        self.external_provider_import.as_ref()
    }

    pub fn set_external_provider_import(&mut self, import: Option<ExternalProviderImportMetadata>) {
        self.external_provider_import = import;
    }

    pub fn provider_session_id(&self) -> Option<&str> {
        self.provider_session_id.as_deref()
    }

    pub fn set_provider_session_id(&mut self, provider_session_id: Option<String>) {
        self.provider_session_id = provider_session_id;
    }

    pub fn terminal_diagnostic(&self) -> Option<&str> {
        self.terminal_diagnostic.as_deref()
    }

    pub fn unwritten_prompt_to_redispatch(&self) -> Option<&str> {
        self.unwritten_prompt_to_redispatch.as_deref()
    }

    /// Who stopped the run before its start was through; `None` when it ended in any other way.
    pub fn start_stopped_by(
        &self,
    ) -> Option<crate::durable_state::agent_lifecycle::CancelInitiator> {
        self.start_stopped_by
    }

    pub fn note_start_stopped(
        &mut self,
        by: Option<crate::durable_state::agent_lifecycle::CancelInitiator>,
    ) {
        self.start_stopped_by = by;
    }

    pub fn preserve_unwritten_prompt(&mut self, prompt_id: &str) {
        self.unwritten_prompt_to_redispatch = Some(prompt_id.to_owned());
    }

    pub fn set_terminal_diagnostic(&mut self, diagnostic: impl Into<String>) {
        let diagnostic = diagnostic.into();
        let diagnostic = super::termination::sanitize_provider_diagnostic(&diagnostic);
        if !diagnostic.trim().is_empty() {
            self.terminal_diagnostic = Some(diagnostic);
        }
    }

    pub fn clear_terminal_diagnostic(&mut self) {
        self.terminal_diagnostic = None;
    }

    #[cfg(unix)]
    pub fn adopt_handed_over_identity(
        &mut self,
        id: String,
        token: Option<String>,
        endpoint: Option<String>,
    ) {
        self.id = id;
        if self.runtime_mcp_auth_token.is_some() {
            if let Some(token) = token {
                self.runtime_mcp_auth_token = Some(token);
            }
        }
        if endpoint.is_some() {
            self.structured_endpoint = endpoint;
        }
    }

    /// A handed-over Claude process keeps the files its launch laid out in `root` (its hooks
    /// write and read them, its settings name them): the run names those in place of the ones its
    /// own launch laid out under the same names in another directory, in its environment and its
    /// arguments, the confinement's mounts among them, so a process the run starts again in place
    /// of the handed-over one reaches them too.
    #[cfg(unix)]
    pub fn adopt_handed_over_hook_files(&mut self, root: &Path) {
        let Some(planned) = self
            .pty_env
            .get(CLAUDE_HOOK_CONTEXT_FILE_ENV)
            .and_then(|file| Path::new(file).parent())
            .map(Path::to_path_buf)
        else {
            return;
        };
        // A confined launch mounts the directory by its resolved path.
        let mut moves = vec![(planned.clone(), root.to_path_buf())];
        if let (Ok(planned), Ok(root)) = (planned.canonicalize(), root.canonicalize()) {
            moves.push((planned, root));
        }
        for value in self.pty_env.values_mut().chain(self.pty_args.iter_mut()) {
            if let Some(handed_over) = moves
                .iter()
                .find_map(|(planned, root)| rebased(value, planned, root))
            {
                *value = handed_over;
            }
        }
    }

    /// What a hot reload hands to the next program so that a surviving run authenticates its
    /// tool calls before a recovered prompt claims it: the run as its tool calls read it (who it
    /// is for, its token, its tool servers and capabilities), nothing about its process: not the
    /// launch environment, arguments, launch config or resume state.
    #[cfg(unix)]
    pub fn handover_identity(&self) -> Self {
        let mut identity = self.clone();
        identity.state = ProviderRunState::Running;
        identity.pty_env.clear();
        identity.pty_env_remove.clear();
        identity.pty_args.clear();
        identity.pty_program = None;
        identity.pty_target = None;
        identity.provider_config_overrides.clear();
        identity.external_provider_import = None;
        identity.resume_state = Default::default();
        identity
    }

    /// Strips runtime secrets, tokens, environment, MCP configurations, and local handles
    /// so a run snapshot can be stored durably without leaking credentials.
    pub fn sanitize_for_durable_projection(&self) -> Self {
        let state = self.state;
        let mut identity = self.handover_identity();
        identity.state = state;
        identity.runtime_mcp_server_url = None;
        identity.runtime_mcp_auth_token = None;
        identity.structured_endpoint = None;
        identity.mcp_servers.clear();
        identity.remote_extension_manifest = Default::default();
        identity.terminal_diagnostic = None;
        identity
    }

    /// Public ended-run identity retained so a restarted worker can still deliver a turn
    /// that already finished before restart.
    pub fn ended_projection_identity(&self) -> Self {
        let mut identity = self.sanitize_for_durable_projection();
        identity.state = ProviderRunState::Ended;
        identity
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_mcp_servers_for_tests(&mut self, servers: Vec<CharioxMcpServerConfig>) {
        self.mcp_servers = servers;
    }

    pub fn set_runtime_mcp_auth_token(&mut self, auth_token: Option<String>) {
        self.runtime_mcp_auth_token = auth_token;
    }

    pub fn workflow_tools_enabled(&self) -> bool {
        self.workflow_tools_enabled
    }

    pub fn enable_workflow_tools(&mut self) {
        self.workflow_tools_enabled = true;
    }

    pub fn workflow_fresh_context_node_run_id(&self) -> Option<&str> {
        self.workflow_fresh_context_node_run_id.as_deref()
    }

    pub fn mark_workflow_fresh_context(&mut self, workflow_node_run_id: impl Into<String>) {
        self.workflow_fresh_context_node_run_id = Some(workflow_node_run_id.into());
    }

    pub fn apply_deferred_project_environment(
        &mut self,
        revision: String,
        missing_inputs_json: Option<String>,
    ) {
        self.project_environment_revision = Some(revision);
        if let Some(missing_inputs_json) = missing_inputs_json {
            self.pty_env
                .insert("CHARIOX_PROJECT_MISSING_INPUTS".into(), missing_inputs_json);
        }
    }

    pub fn set_control_capabilities(&mut self, capabilities: Vec<ControlCapability>) {
        self.control_capabilities = capabilities;
    }

    pub fn started_at_ms(&self) -> u64 {
        self.started_at_ms
    }

    /// Strict start order: the start time, then the allocation number of the
    /// id, then the id, so of two runs started in one millisecond exactly one
    /// is the later.
    pub fn start_order(&self) -> (u64, Option<u64>, &str) {
        (
            self.started_at_ms,
            self.id
                .strip_prefix("provider-run-")
                .and_then(|number| number.parse().ok()),
            &self.id,
        )
    }

    /// When the run's current provider process started (Unix ms). Claude reads its
    /// skills when its process starts, so a restarted child has read later ones.
    /// A process the run did not start itself (a handed-over child) counts from
    /// the run's start, the earliest it can have started.
    pub fn process_started_at_ms(&self) -> u64 {
        self.process_started_at_ms
            .0
            .load(std::sync::atomic::Ordering::Acquire)
            .max(self.started_at_ms)
    }

    pub fn process_start(&self) -> ProcessStart {
        self.process_started_at_ms.clone()
    }

    pub fn launched_process(&self) -> &LaunchedProcess {
        &self.launched_process
    }

    pub fn last_activity_at_ms(&self) -> u64 {
        self.last_activity_at_ms
    }

    /// When the provider last produced output. Polling or configuring the run
    /// does not move it, so a quiet provider stays quiet.
    pub fn last_output_at_ms(&self) -> u64 {
        self.last_output_at_ms
    }

    pub fn active_selection_cmp(&self, other: &Self) -> Ordering {
        (
            provider_run_active_selection_rank(self.state),
            self.last_activity_at_ms,
            self.started_at_ms,
        )
            .cmp(&(
                provider_run_active_selection_rank(other.state),
                other.last_activity_at_ms,
                other.started_at_ms,
            ))
            .then_with(|| self.id.cmp(&other.id))
    }

    pub fn touch_activity(&mut self) {
        self.last_activity_at_ms = unix_epoch_ms();
    }

    pub fn record_output(&mut self) {
        let now = unix_epoch_ms();
        self.last_activity_at_ms = now;
        self.last_output_at_ms = now;
    }

    pub fn mark_running(&mut self) {
        self.state = ProviderRunState::Running;
        self.ready_at_ms = unix_epoch_ms();
    }

    pub fn ready_at_ms(&self) -> u64 {
        self.ready_at_ms
    }

    pub fn mark_parked(&mut self) {
        self.state = ProviderRunState::Parked;
    }

    pub fn mark_ended(&mut self) {
        self.clear_native_checkpoint();
        self.state = ProviderRunState::Ended;
    }

    pub fn owned_by(&self, user_id: &str) -> bool {
        self.owner_user_id == user_id
    }

    pub fn projected_for_home_agent(
        mut self,
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> Self {
        self.session_id = session_id.into();
        self.agent_instance_id = Some(agent_id.into());
        self
    }

    pub fn projected_for_home_agent_with_id(
        mut self,
        projected_id: impl Into<String>,
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> Self {
        self.id = projected_id.into();
        self.projected_for_home_agent(session_id, agent_id)
    }

    pub fn project_leased_for_home_agent(
        self,
        leased_agent_id: &str,
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> (String, Self) {
        let worker_provider_run_id = self.id().to_string();
        let projected_id =
            projected_leased_provider_run_id(leased_agent_id, &worker_provider_run_id);
        let projected_run =
            self.projected_for_home_agent_with_id(projected_id, session_id, agent_id);
        (worker_provider_run_id, projected_run)
    }
}

/// The Claude launch names the hook files it lays out in one directory; this one names the
/// directory.
#[cfg(unix)]
const CLAUDE_HOOK_CONTEXT_FILE_ENV: &str = "CHARIOX_CLAUDE_NATIVE_CONTEXT";

/// `value` as the same path under `to`, when it is `from` or a path in it.
#[cfg(unix)]
fn rebased(value: &str, from: &Path, to: &Path) -> Option<String> {
    let inside = Path::new(value).strip_prefix(from).ok()?;
    Some(if inside.as_os_str().is_empty() {
        to.display().to_string()
    } else {
        to.join(inside).display().to_string()
    })
}

fn provider_preparation_base_path(launch_result: &ProviderLaunchResult) -> Option<String> {
    if let Some(path) = launch_result.pty_env.get("PATH") {
        return Some(path.clone());
    }
    if launch_result
        .pty_env_remove
        .iter()
        .any(|name| name == "PATH")
    {
        // An explicitly removed PATH is still a stable preparation base: use
        // an empty value so a later rebind cannot fall back to its prior
        // projected PATH and retain definition-derived directories.
        return Some(String::new());
    }
    std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned())
}

/// When the current provider process started (Unix ms); 0 until the run starts one.
#[derive(Clone, Default)]
pub struct ProcessStart(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl ProcessStart {
    pub fn record(&self, started_at_ms: u64) {
        self.0
            .store(started_at_ms, std::sync::atomic::Ordering::Release);
    }
}

impl PartialEq for ProcessStart {
    fn eq(&self, other: &Self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
            == other.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Eq for ProcessStart {}

/// The process the kernel started for the run; none for a server it did not start.
#[derive(Clone, Default)]
pub struct LaunchedProcess(crate::runtime::kernel_access::process::ProcessIdentitySlot);

impl LaunchedProcess {
    pub fn record(
        &self,
        identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    ) {
        *self.lock() = identity;
    }

    pub fn identity(&self) -> Option<crate::runtime::kernel_access::process::ProcessIdentity> {
        self.lock().clone()
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<crate::runtime::kernel_access::process::ProcessIdentity>>
    {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl PartialEq for LaunchedProcess {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for LaunchedProcess {}

pub fn projected_leased_provider_run_id(
    leased_agent_id: &str,
    worker_provider_run_id: &str,
) -> String {
    format!("leased:{leased_agent_id}:{worker_provider_run_id}")
}

pub fn worker_provider_run_id_from_projected_leased_id(
    leased_agent_id: &str,
    projected_provider_run_id: &str,
) -> Option<String> {
    projected_provider_run_id
        .strip_prefix(&format!("leased:{leased_agent_id}:"))
        .filter(|worker_provider_run_id| !worker_provider_run_id.is_empty())
        .map(str::to_string)
}

fn provider_run_active_selection_rank(state: ProviderRunState) -> u8 {
    match state {
        ProviderRunState::Running => 3,
        // A newly selected run must win over a parked fallback even before its
        // process is fully initialized. Otherwise admission can rediscover the
        // parked predecessor and dispatch the prompt to the wrong provider.
        ProviderRunState::Starting => 2,
        ProviderRunState::Parked => 1,
        ProviderRunState::Ended => 0,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRunTokenUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounting: Option<crate::usage_accounting::Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_accounting: Option<crate::usage_accounting::Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

impl ProviderRunTokenUsage {
    pub fn from_total_tokens(total_tokens: u64) -> Self {
        Self {
            accounting: None,
            turn_accounting: None,
            total_tokens: Some(total_tokens),
            last_tokens: None,
            context_tokens: None,
            context_window: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.accounting.is_none()
            && self.turn_accounting.is_none()
            && self.total_tokens.is_none()
            && self.last_tokens.is_none()
            && self.context_tokens.is_none()
            && self.context_window.is_none()
    }
}

/// The agent's shell runs `chariox` with the credential it was given: the
/// command's folder leads its PATH unless an explicit Room `PATH` override
/// already sets tool precedence (in which case the folder is inserted ahead of
/// any shadowing `chariox` or appended so Room-pinned tools stay first). Launch
/// preparation may already have named the command (`CHARIOX_CLI`, with the
/// local access socket): that selection is kept and its folder still goes on
/// PATH. Otherwise the `chariox` beside the kernel is named; with none
/// installed, nothing is added.
pub fn put_chariox_command_on_path(environment: &mut BTreeMap<String, String>) {
    put_chariox_command_on_path_with_precedence(environment, true);
}

fn put_chariox_command_on_path_with_precedence(
    environment: &mut BTreeMap<String, String>,
    preserve_existing_path_precedence: bool,
) {
    let prepared = environment.get("CHARIOX_CLI").map(PathBuf::from);
    let installed = crate::provider::chariox_cli_command();
    // The folder that names the command: an installed link keeps its own folder
    // even when launch preparation resolved it to the file it points to.
    let command = match (&prepared, &installed) {
        (Some(prepared), Some(installed))
            if installed.canonicalize().ok() == prepared.canonicalize().ok() =>
        {
            installed.clone()
        }
        (Some(prepared), _) => prepared.clone(),
        (None, Some(installed)) => installed.clone(),
        (None, None) => return,
    };
    let Some(folder) = command.parent().map(Path::to_path_buf) else {
        return;
    };
    if preserve_existing_path_precedence {
        if let Some(existing_path) = environment.get("PATH").cloned() {
            let chariox_bin_name = format!("chariox{}", std::env::consts::EXE_SUFFIX);
            let existing_entries: Vec<PathBuf> = std::env::split_paths(&existing_path).collect();
            let already_present = existing_entries.iter().any(|entry| entry == &folder);
            let shadowed_before_folder = existing_entries
                .iter()
                .take_while(|entry| *entry != &folder)
                .any(|entry| entry.join(&chariox_bin_name).is_file());
            if !already_present || shadowed_before_folder {
                let mut folders = Vec::with_capacity(existing_entries.len() + 1);
                let mut inserted = false;
                for entry in existing_entries {
                    if entry == folder {
                        continue;
                    }
                    if !inserted && entry.join(&chariox_bin_name).is_file() {
                        folders.push(folder.clone());
                        inserted = true;
                    }
                    folders.push(entry);
                }
                if !inserted {
                    folders.push(folder.clone());
                }
                if let Ok(path) = std::env::join_paths(folders) {
                    environment.insert("PATH".into(), path.to_string_lossy().into_owned());
                }
            }
        } else {
            let inherited = std::env::var_os("PATH").unwrap_or_default();
            let mut folders = vec![folder.clone()];
            folders.extend(std::env::split_paths(&inherited).filter(|entry| entry != &folder));
            if let Ok(path) = std::env::join_paths(folders) {
                environment.insert("PATH".into(), path.to_string_lossy().into_owned());
            }
        }
    } else {
        let inherited = environment
            .get("PATH")
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let mut folders = vec![folder.clone()];
        folders.extend(std::env::split_paths(&inherited).filter(|entry| entry != &folder));
        if let Ok(path) = std::env::join_paths(folders) {
            environment.insert("PATH".into(), path.to_string_lossy().into_owned());
        }
    }
    if prepared.is_none() {
        environment.insert("CHARIOX_CLI".into(), command.display().to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        projected_leased_provider_run_id, worker_provider_run_id_from_projected_leased_id,
        RuntimeProviderRun,
    };
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderResumeState,
    };

    #[test]
    fn runtime_provider_run_initializes_explicit_provider_session_id_from_resume_state() {
        let request =
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_resume_state(ProviderResumeState::from_opencode_session_id(
                    "open-session-1",
                ));
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "opencode".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let run = RuntimeProviderRun::new("provider-run-1", &request, launch_result);
        assert_eq!(run.provider_session_id(), Some("open-session-1"));
    }

    #[test]
    fn runtime_provider_run_clears_a_previous_turn_diagnostic() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "default");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let mut run = RuntimeProviderRun::new("provider-run-1", &request, launch_result);
        run.set_terminal_diagnostic("refresh token revoked");

        run.clear_terminal_diagnostic();

        assert!(run.terminal_diagnostic().is_none());
    }

    #[test]
    fn execution_config_keeps_root_yolo_environment_claude_specific() {
        for adapter in ["claude", "codex", "opencode"] {
            let request =
                LaunchProviderRequest::new("session-1", adapter, adapter, "default", "default");
            let launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: adapter.into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            };
            let mut run = RuntimeProviderRun::new("run-1", &request, launch);
            run.set_execution_config(
                super::AgentExecutionMode::Build,
                super::AgentPermissionLevel::Yolo,
            );
            #[cfg(unix)]
            let root_claude = adapter == "claude" && unsafe { libc::geteuid() } == 0;
            #[cfg(not(unix))]
            let root_claude = false;
            assert_eq!(
                run.pty_env().get("IS_SANDBOX").map(String::as_str),
                root_claude.then_some("1")
            );
            run.set_execution_config(
                super::AgentExecutionMode::Build,
                super::AgentPermissionLevel::Required,
            );
            assert!(!run.pty_env().contains_key("IS_SANDBOX"));
        }
    }

    #[test]
    fn runtime_provider_run_redacts_secret_bearing_diagnostic_fields() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "default");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let mut run = RuntimeProviderRun::new("provider-run-1", &request, launch_result);

        run.set_terminal_diagnostic(
            "provider error stderr=raw-stderr api_key=sk-live-secret prompt=private prompt command=rm -rf",
        );

        let diagnostic = run
            .terminal_diagnostic()
            .expect("sanitized provider diagnostic should remain available");
        assert!(diagnostic.contains("provider error"));
        assert!(diagnostic.contains("[redacted]"));
        assert!(!diagnostic.contains("raw-stderr"));
        assert!(!diagnostic.contains("sk-live-secret"));
        assert!(!diagnostic.contains("private prompt"));
        assert!(!diagnostic.contains("rm -rf"));
        assert!(diagnostic.chars().count() <= 256);
    }

    #[test]
    fn runtime_provider_run_keeps_workspace_live_sync_roots_internal() {
        let roots = vec![std::path::PathBuf::from("/repo/main")];
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "default")
                .with_workspace_live_sync_managed()
                .with_workspace_live_sync_roots(roots.clone());
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let run = RuntimeProviderRun::new("provider-run-1", &request, launch_result);

        assert_eq!(run.workspace_live_sync_roots(), roots.as_slice());
        assert!(!serde_json::to_value(&run)
            .expect("run should serialize")
            .as_object()
            .expect("run should serialize to object")
            .contains_key("workspace_live_sync_roots"));
    }

    #[test]
    fn projected_leased_provider_run_ids_namespace_worker_ids() {
        let request =
            LaunchProviderRequest::new("worker-session", "codex", "codex", "default", "default");
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let worker_run = RuntimeProviderRun::new("provider-run-1", &request, launch_result);
        let projected_id = projected_leased_provider_run_id("home-agent-1", worker_run.id());

        let (worker_provider_run_id, projected_run) = worker_run.project_leased_for_home_agent(
            "home-agent-1",
            "home-session",
            "home-agent-1",
        );

        assert_eq!(projected_id, "leased:home-agent-1:provider-run-1");
        assert_eq!(worker_provider_run_id, "provider-run-1");
        assert_eq!(projected_run.id(), projected_id);
        assert_eq!(projected_run.session_id(), "home-session");
        assert_eq!(projected_run.agent_instance_id(), Some("home-agent-1"));
    }

    #[test]
    fn projected_leased_provider_run_ids_recover_worker_id() {
        assert_eq!(
            worker_provider_run_id_from_projected_leased_id(
                "home-agent-1",
                "leased:home-agent-1:provider-run-1",
            )
            .as_deref(),
            Some("provider-run-1"),
        );
        assert_eq!(
            worker_provider_run_id_from_projected_leased_id(
                "home-agent-2",
                "leased:home-agent-1:provider-run-1",
            ),
            None,
        );
        assert_eq!(
            worker_provider_run_id_from_projected_leased_id("home-agent-1", "provider-run-1"),
            None,
        );
    }
}

#[cfg(test)]
#[test]
fn mp11_runtime_provider_run_debug_excludes_execution_capabilities() {
    let request = LaunchProviderRequest::new("session", "codex", "codex", "default", "default");
    let secret = "mp11-synthetic-execution-capability";
    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "codex".into(),
        pty_target: None,
        pty_program: None,
        pty_args: vec![secret.into()],
        pty_env: BTreeMap::from([("UNRELATED".into(), secret.into())]),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    };
    let mut run = RuntimeProviderRun::new("provider-run-1", &request, launch);
    run.set_runtime_mcp_auth_token(Some(secret.into()));
    assert!(!format!("{run:?}").contains(secret));
}

#[cfg(test)]
#[test]
fn metadata_utility_keeps_the_provider_self_updater_off() {
    // Row 989: the person decides when a provider CLI updates, so a utility child keeps the off switch.
    let request = LaunchProviderRequest::new("session", "claude", "claude", "default", "default");
    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "claude:managed".into(),
        pty_target: None,
        pty_program: Some("/opt/claude".into()),
        pty_args: Vec::new(),
        pty_env: BTreeMap::from([
            ("DISABLE_AUTOUPDATER".into(), "1".into()),
            ("CHARIOX_SESSION_TOKEN".into(), "not for the child".into()),
        ]),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    };
    let mut run = RuntimeProviderRun::new("provider-run-1", &request, launch);
    run.set_metadata_only_discovery(std::env::temp_dir().join("metadata-utility-updater-test"));
    assert_eq!(
        run.pty_env().get("DISABLE_AUTOUPDATER").map(String::as_str),
        Some("1")
    );
    assert!(!run.pty_env().contains_key("CHARIOX_SESSION_TOKEN"));
}

#[cfg(test)]
#[test]
fn metadata_utility_keeps_the_managed_launch_and_runs_in_an_empty_directory() {
    let request = LaunchProviderRequest::new("session", "claude", "claude", "default", "default");
    let managed_prefix = [
        "--unshare-all",
        "--setenv",
        super::managed_isolation::MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
        "1",
        "--chdir",
        "/work/project",
        "--",
        "/opt/claude",
    ];
    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "claude:managed-isolated".into(),
        pty_target: None,
        pty_program: Some("/usr/bin/bwrap".into()),
        pty_args: managed_prefix
            .iter()
            .map(|arg| arg.to_string())
            .chain(["--model".into(), "claude-sonnet-5-5".into()])
            .collect(),
        pty_env: BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    };
    let mut run = RuntimeProviderRun::new("provider-run-1", &request, launch);
    run.set_metadata_only_discovery(std::env::temp_dir().join("metadata-utility-test"));
    run.set_model("claude-haiku-4-5");
    let args = run.pty_args();
    let separator = args.iter().position(|arg| arg == "--").expect("separator");
    assert_eq!(run.pty_program(), Some("/usr/bin/bwrap"));
    assert_eq!(args[separator + 1], "/opt/claude");
    assert_eq!(
        args[separator + 2..separator + 4],
        ["-p", "--input-format"],
        "the utility child must start the provider with its own tool-free arguments"
    );
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--model", "claude-haiku-4-5"]));
    assert!(
        args.windows(2).any(|pair| pair == ["--chdir", "/tmp"]),
        "the utility child must not start inside the workspace: {args:?}"
    );
}

#[cfg(test)]
#[test]
fn put_chariox_command_on_path_preserves_room_path_precedence_while_keeping_chariox_reachable() {
    let _guard = crate::env_lock::lock();
    let root = crate::test_support::TestTempDir::new("chariox-path-precedence");
    let room_bin = root.path().join("room-cli");
    let chariox_bin = root.path().join("chariox-dir");
    let system_bin = root.path().join("sys-bin");
    for dir in [&room_bin, &chariox_bin, &system_bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cli = chariox_bin.join("chariox");
    std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let previous = std::env::var_os("CHARIOX_CLI_BIN");
    std::env::set_var("CHARIOX_CLI_BIN", &cli);

    // Room PATH already contains chariox_bin after room_bin -> order must stay unchanged.
    let mut env_present = BTreeMap::from([(
        "PATH".to_string(),
        std::env::join_paths([&room_bin, &chariox_bin, &system_bin])
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    )]);
    put_chariox_command_on_path(&mut env_present);
    assert_eq!(
        std::env::split_paths(env_present.get("PATH").unwrap()).collect::<Vec<_>>(),
        vec![room_bin.clone(), chariox_bin.clone(), system_bin.clone()]
    );

    // Room PATH does not yet contain chariox_bin -> room_bin stays first and chariox_bin is added.
    let mut env_missing = BTreeMap::from([(
        "PATH".to_string(),
        std::env::join_paths([&room_bin, &system_bin])
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    )]);
    put_chariox_command_on_path(&mut env_missing);
    let entries = std::env::split_paths(env_missing.get("PATH").unwrap()).collect::<Vec<_>>();
    assert_eq!(entries.first(), Some(&room_bin));
    assert!(entries.contains(&chariox_bin));

    match previous {
        Some(value) => std::env::set_var("CHARIOX_CLI_BIN", value),
        None => std::env::remove_var("CHARIOX_CLI_BIN"),
    }
}

#[cfg(test)]
#[test]
fn process_environment_leads_with_prepared_chariox_unless_room_path_override_is_configured() {
    let _guard = crate::env_lock::lock();
    let root = crate::test_support::TestTempDir::new("chariox-run-path-precedence");
    let room_bin = root.path().join("room-cli");
    let chariox_bin = root.path().join("opt-chariox-bin");
    let system_bin = root.path().join("sys-bin");
    for dir in [&room_bin, &chariox_bin, &system_bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cli = chariox_bin.join("chariox");
    std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let chariox_bin = chariox_bin.canonicalize().unwrap();
    let cli = chariox_bin.join("chariox");
    let base_path = std::env::join_paths([&room_bin, &system_bin])
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let mut plain_request =
        LaunchProviderRequest::new("session-1", "claude", "claude", "default", "model")
            .with_agent_id("agent-1")
            .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                "http://127.0.0.1:43652/mcp".to_string(),
                "run-key".to_string(),
            ));
    plain_request.agent_cli_endpoint = Some("ws://127.0.0.1:43651".to_string());

    let plain_run = RuntimeProviderRun::new(
        "run-plain",
        &plain_request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "claude".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::from([
                ("CHARIOX_CLI".to_string(), cli.display().to_string()),
                ("PATH".to_string(), base_path.clone()),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let plain_entries: Vec<PathBuf> =
        std::env::split_paths(plain_run.process_environment().get("PATH").unwrap()).collect();
    assert_eq!(plain_entries.first(), Some(&chariox_bin));

    let mut room_request = plain_request;
    room_request.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
        "PATH".to_string(),
        base_path.clone(),
    )]);
    let room_run = RuntimeProviderRun::new(
        "run-room-path",
        &room_request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "claude".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::from([
                ("CHARIOX_CLI".to_string(), cli.display().to_string()),
                ("PATH".to_string(), base_path),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let room_entries: Vec<PathBuf> =
        std::env::split_paths(room_run.process_environment().get("PATH").unwrap()).collect();
    assert_eq!(room_entries.first(), Some(&room_bin));
    assert!(room_entries.contains(&chariox_bin));
}
