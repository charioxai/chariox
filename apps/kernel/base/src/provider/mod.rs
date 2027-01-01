// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

mod skill_ack;
pub use skill_ack::completed_native_skill_tool;
#[cfg(any(test, feature = "test-support"))]
pub use skill_ack::completed_skill_tool;
pub use skill_ack::SkillToolDeliveryAcknowledgement;
pub mod prompt_attachments;
pub mod skill_delivery;
pub mod skill_inventory;
pub mod switch_turn;
pub use account_credential::provider_account_credential_uses_vault;
use std::time::Duration;

mod utility_admission;
pub use utility_admission::ProviderUtilityAdmission;
mod utility_stop;
pub use utility_stop::UtilityStop;
mod account_credential;
mod account_endpoints;
mod antigravity;
pub mod antigravity_runtime;
mod claude;
mod claude_compaction;
pub mod claude_runtime;
pub use claude_runtime::claude_rate_limit_snapshot;
pub use claude_runtime::failed_to_start_before_prompt;
pub use claude_runtime::usage::{
    claude_status_line_context_usage, claude_status_line_usage_snapshot,
};
mod account_handoff;
mod checkpoint;
pub use checkpoint::{
    supported_interface as native_checkpoint_support, MAX_NATIVE_CHECKPOINT_BYTES,
};
pub use checkpoint::{
    NativeCheckpointBinding, NativeCheckpointFailure, NativeMoveCompatibility,
    ProviderNativeCheckpoint, RequiredNativeSession,
};
mod codex;
pub use codex::configured_session_capacity as configured_codex_session_capacity;
mod codex_client;
pub mod codex_runtime;
mod command_catalog;
mod descriptors;
pub mod endpoint_holder;
pub use descriptors::{
    deserialize_optional_provider_harness, deserialize_provider_harness,
    lease_account_uses_tracked_copy, provider_default_rank, provider_descriptor,
    provider_descriptor_for_launch_id, provider_descriptor_for_launch_id_in,
    resolve_provider_executable, AccountUsageRead, ProviderDescriptor, ProviderLoginMethod,
    ANTIGRAVITY, CLAUDE, CODEX, OPENCODE, PROVIDERS, PROVIDER_IDS,
};
mod credential_environment;
#[cfg(any(test, feature = "test-support"))]
pub use credential_environment::{
    record_provider_credential_delivery_for_test, take_provider_lifecycle_failure_for_test,
    wait_out_provider_initialization_hold_for_test, ProviderCredentialDeliveryProbe,
    ProviderInitializationHold, ProviderLifecycleFailureInjection, ProviderLifecycleFailureStage,
};
mod executable_resolution;
pub use executable_resolution::{
    cached_provider_version_probe, provider_catalog_executables_revision,
    provider_executable_revision, ProviderCliEnvironment,
};
mod external_observation;
pub use account_handoff::encode_account_handoff;
mod launch_contract;
mod managed_isolation;
mod mcp_proxy;
mod model_usage;
mod opencode;
mod opencode_binding;
mod opencode_client;
mod opencode_runtime;
pub mod output_ready;
mod process_info;
mod prompt_signals;
pub use model_usage::{ModelTokenCounts, ModelTurnUsage};
mod public_run;
mod registry;
pub mod renewal_failure;
mod reported_transcript_file;
pub mod run_actor;
pub use run_actor::{BackgroundProcessLiveness, RunEnding};
mod runtime_run;
mod turn_outcome;
mod usage_limit_reset;
pub use public_run::PublicProviderRun;
mod service;
mod spawn_gate;
pub mod startup_diagnostic;
pub mod state_confinement;
mod termination;
mod types;
mod usage_read_error;
pub mod visitor_place;
mod workspace_live_sync_policy;
mod workspace_write_fence;

pub use account_credential::{
    claude_setup_token_expiry_status, launch_uses_vault_credential, provider_account_credential_id,
    provider_account_credential_issued_at_ms, provider_account_credential_registered,
    remove_provider_account_credential, resolve_provider_account_credentials,
    resolve_provider_account_credentials_for_launch, store_provider_account_credential,
    store_provider_account_credential_with_issued_at, validate_provider_account_credential_input,
    verify_account_login, ClaudeSetupTokenExpiryStatus, CLAUDE_OAUTH_TOKEN_ENV,
};
pub use antigravity::{
    antigravity_acp_login_args, antigravity_acp_profile_env, antigravity_provider_catalog_cached,
    antigravity_provider_env_remove, ANTIGRAVITY_APP_DATA_DIR_NAME, ANTIGRAVITY_GEMINI_DIR_ENV,
    ANTIGRAVITY_USAGE_MANAGEMENT_URL,
};
pub use antigravity::{
    antigravity_auth_status, antigravity_provider_catalog, invalidate_antigravity_account_catalog,
    logout_antigravity, plan_antigravity_launch, read_antigravity_account_usage,
    resolve_antigravity_executable, shutdown_antigravity_account_catalogs,
};
pub use antigravity_runtime::AntigravityRuntimeState;
#[cfg(any(test, feature = "test-support"))]
pub use antigravity_runtime::{cleanup_antigravity_steer_hook_dir, ANTIGRAVITY_STEER_HOOK_DIR_ENV};
#[cfg(unix)]
pub use antigravity_runtime::{hand_over_antigravity_runtime, AntigravityHandover};
pub use claude::{
    claude_native_permission_interaction_id, is_claude_native_permission,
    CLAUDE_PANE_STATUS_FILE_ENV, CLAUDE_TERMINAL_MODEL_FILE_ENV, CLAUDE_TERMINAL_MODE_FILE_ENV,
};
pub use claude::{claude_provider_catalog_cached, invalidate_claude_account_catalog};
pub use claude::{prepare_claude_launch_state, trusted_workspace_notice, CLAUDE_START_BUDGET};

pub mod process_owner;
#[cfg(any(test, feature = "test-support"))]
pub use claude::{
    claude_hook_binary_bind_paths, prepare_claude_native_tui_files_with_hook_binary,
    run_claude_native_hook_for_test_subprocess,
};
pub use claude::{
    claude_native_hidden_context_room, ensure_claude_native_hidden_context_fits,
    fit_claude_native_hidden_context, permission_hook_wait_duration,
    run_claude_native_hook_from_process, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES,
    CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS, CLAUDE_NATIVE_HOOK_ARG, CLAUDE_NATIVE_HOOK_BINARY_NAME,
    CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES, CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS,
    CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS, CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES,
};
pub use claude::{claude_provider_catalog, plan_claude_launch, resolve_claude_executable};
pub use claude::{
    probe_claude_skill_version, read_claude_rate_limits, verify_claude_account_credential,
    verify_claude_setup_token, ClaudeCredentialCheckError,
};
pub use claude_compaction::{
    claude_compaction, read_summary_from_transcript, ClaudeCompaction, ContextCompaction,
};
#[cfg(any(test, feature = "test-support"))]
pub use claude_runtime::claude_runtime_tool_wait_pending;
#[cfg(all(any(test, feature = "test-support"), unix))]
pub use claude_runtime::turn_after_a_stopped_one;
pub use claude_runtime::ClaudeRuntimeState;
pub use claude_runtime::{
    begin_claude_runtime_tool_wait, claude_user_turn_origin, finished_background_task,
    is_claude_task_notification_envelope, BackgroundTaskEnd, ClaudeRuntimeToolWait,
    ClaudeUserTurnOrigin,
};
pub use claude_runtime::{
    bounded_result, bounded_result_images, ended_task_of_result, ends_background_commands,
    launched_task_id, launches_background_task, RESULT_IMAGE_FILE_BYTES,
};
#[cfg(any(test, feature = "test-support"))]
pub use claude_runtime::{drain_claude_events, initialize_claude_runtime, submit_claude_prompt};
pub use claude_runtime::{hand_over_claude_runtime, ClaudeHandover};
pub use codex::{
    codex_catalog_endpoint, logout_codex, plan_codex_launch, resolve_codex_executable,
};
pub use codex::{
    ensure_codex_account_endpoint, invalidate_codex_account_endpoint, retain_codex_account_login,
    shutdown_codex_account_endpoints,
};
#[cfg(any(test, feature = "test-support"))]
pub use codex_client::test_codex_connect;
pub use codex_client::CodexDeviceLogin;
pub use codex_client::{
    CodexClient, CodexNotification, CodexRunSelection, CodexSocket, CodexStream, CodexThread,
    CodexThreadStartResponse, ProviderAuthStatus, ProviderLoginStart,
};
pub use codex_runtime::CodexRuntimeState;
#[cfg(unix)]
pub use codex_runtime::{hand_over_codex_turn, CodexHandover};
#[cfg(any(test, feature = "test-support"))]
pub use command_catalog::provider_command_catalogs_from;
pub use command_catalog::{
    default_provider_command_catalogs, ProviderCommandCatalog, ProviderCommandCatalogDiscovery,
    ProviderCommandCatalogSource, ProviderCommandDescriptor, ProviderLoginMethodEntry,
};
pub use credential_environment::ProviderCredentialEnvironment;
pub use external_observation::{
    claude_native_pasted_prompt_body, clean_observed_turn_text, clean_provider_prompt,
    normalized_observed_prompt_text, normalized_observed_prompt_text_after_mentions,
    observed_prompt_segments_without_system_context, observed_role, text_from_content,
    ExternalProviderObservationPolicy, ObservedExternalProviderTurn,
    ObservedExternalProviderTurnRole,
};
pub use launch_contract::TurnSubstitute;
pub use launch_contract::{
    canonical_external_provider_session_id, canonical_profile_external_provider_session_id,
    default_provider_control_capabilities, external_provider_import_model,
    external_provider_session_providers, normalize_provider_resume_model,
    provider_resume_failure_notice, provider_uses_inferred_runtime_mcp_binding, AgentExecutionMode,
    AgentPermissionLevel, ExternalProviderImportMetadata, ExternalProviderObservedCursor,
    LaunchProviderRequest, ProviderLaunchResult, ProviderResumeState, ProviderWriteAccessMode,
    RuntimeMcpBinding,
};
#[cfg(any(test, feature = "test-support"))]
#[cfg(any(test, feature = "test-support"))]
pub use managed_isolation::managed_provider_isolation_env_remove;
pub use managed_isolation::{
    apply_managed_provider_isolation, chariox_cli_command, command_from_provider_launch,
    managed_isolated_job_launch, managed_isolated_utility_command, managed_isolated_utility_launch,
    managed_provider_control_env_remove, managed_provider_isolation_required,
    managed_provider_parent_credential_env_remove, provider_account_environment_on_kernel,
    provider_reported_transcript_location, provider_reported_transcript_on_kernel,
    MANAGED_SLICE_PUBLICATION_ROOT_ENV, MANAGED_SLICE_SERVICE_ROOT_ENV,
};
#[cfg(any(test, feature = "test-support"))]
pub use managed_isolation::{
    chariox_cli_beside, MANAGED_PROVIDER_ISOLATION_ENV, MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
};
pub use mcp_proxy::{
    dispatch_provider_mcp_proxy_request, dispatch_provider_mcp_proxy_request_with_environment,
    shutdown_provider_mcp_proxy_session,
};
pub use opencode::window::{ask_opencode_server, REQUEST_LIMIT as OPENCODE_WINDOW_REQUEST_LIMIT};
pub use opencode::OPENCODE_CATALOG_START;
pub use opencode::{
    add_opencode_key, apply_opencode_discovery_environment, ensure_opencode_account_endpoint,
    get_cached_opencode_skills, hand_over_opencode_sign_ins, installed_opencode_version,
    invalidate_opencode_account_endpoint, is_opencode_older_than_2,
    isolate_opencode_discovery_configuration, load_or_fetch_opencode_catalog,
    opencode_cache_profile_generation, opencode_names_no_sign_in, opencode_sign_in_ids,
    opencode_sign_ins, opencode_sign_ins_of_home, peek_opencode_executable_unlocked,
    refresh_opencode_sign_ins, refresh_used_opencode_sign_ins, shutdown_opencode_account_endpoints,
    store_cached_opencode_skills, CachedOpenCodeSkills, OpenCodeDiscoveryConfigDirectory,
    OpenCodeSignInIds, OPENCODE_SIGN_INS_FILE,
};
pub use opencode::{opencode_catalog_endpoint, plan_opencode_launch, resolve_opencode_executable};
#[cfg(any(test, feature = "test-support"))]
pub use opencode_client::fake_server::{FakeOpenCodeServer, PromptReply};
pub use opencode_client::opencode_listing_is_stale;
pub use opencode_client::{
    OpenCodeClient, OpenCodeEvent, OpenCodeEventSubscription, OpenCodeMessage,
    OpenCodeMessageCacheTokens, OpenCodeMessageInfo, OpenCodeMessageTime, OpenCodeMessageTokens,
    OpenCodePart, OpenCodePartTime, OpenCodeProviderCatalog, OpenCodeProviderInfo,
    OpenCodeProviderModel, OpenCodeProviderModelLimit, OpenCodeSelectedModel,
    OpenCodeSessionSnapshot, OpenCodeToolState, ProviderModelServiceTier,
};
pub use opencode_runtime::OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE;
#[cfg(unix)]
pub use opencode_runtime::{hand_over_opencode_turn, OpenCodeHandover};
pub use process_info::{ProviderProcessInfo, ProviderProcessStatus};
pub use prompt_signals::{
    classify_provider_terminal_failure_output_text, classify_provider_terminal_failure_text,
    claude_native_stop_failure, find_provider_terminal_failure_output, provider_coded_failure_text,
    provider_error_frame, provider_exit_error_message, provider_retry_status,
    text_reports_resource_limit, ClaudeNotificationContext, PROVIDER_CONNECTION_RETRY_MERGE_KEY,
};
pub use prompt_signals::{
    ProviderAssistantCompletion, ProviderBackgroundNotification, ProviderContextTokens,
    ProviderOwnTurnSignal, ProviderPromptChunk, ProviderPromptSignalBatch,
};
pub use registry::{AgentEndpointAdapter, ProviderRegistry};
#[cfg(any(test, feature = "test-support"))]
pub use run_actor::{codex_accounting_runs_for_test, ProviderSubmitProbe};
pub use run_actor::{
    run_room_commands_on_fresh_claude, setup_turn_origin, CodexApprovalHandover,
    CodexApprovalOutcome, DeliveryFailureReport, FinishedProviderOutputPollJob,
    FinishedProviderPromptAbortJob, FinishedProviderPromptSubmitJob, LocalDeliveryFailure,
    NativeApprovalGoal, OutputPublicationClaim, ProviderNativeInteractionBridge,
    ProviderNativeInteractionResolution, ProviderOutputPromptIdentity,
    ProviderPromptSubmitAcknowledgement, ProviderPromptSubmitReceipt,
    ProviderRunActorCompletionSignal, ProviderRunActorMailbox, ProviderRunOperationLanes,
    ProviderRunOperationPermit,
};
pub use runtime_run::{
    projected_leased_provider_run_id, put_chariox_command_on_path,
    worker_provider_run_id_from_projected_leased_id, ProcessStart,
};
pub use runtime_run::{ProviderRunTokenUsage, RuntimeProviderRun};
pub use service::{PreparingPromptStartGuard, ProviderStartCancellation};
pub use service::{ProviderProcessService, ProviderProcessServiceStore};
pub use service::{ProviderRunLivenessReconciliation, ProviderRuntimeBinding};
#[doc(hidden)]
pub use service::{ProviderRunParkedOutcome, ProviderRunResumedOutcome};
pub use spawn_gate::ProviderSpawnGate;
pub use termination::{
    provider_exit_before_delivery_message, provider_launch_failure_diagnostic,
    sanitize_provider_diagnostic,
};
pub use termination::{ProviderRunTermination, ProviderRunTerminationCategory};
pub use turn_outcome::{is_opencode_idle_prewrite_transport_error, is_unresponsive_provider_error};
pub use turn_outcome::{AnsweredTurnReceipt, TurnOutcome, TurnOutcomeKind};
pub use types::provider_workspace_live_sync_mode_for_session;
pub use types::{
    AgentEndpointMode, ControlCapability, ControlCapabilityMode, ControlOperation,
    ProviderClientInterface, ProviderRunState,
};
pub use usage_limit_reset::usage_limit_reset_at_ms;
pub use usage_read_error::ProviderUsageReadError;
pub use workspace_live_sync_policy::{
    native_tui_hidden_instructions_block, NATIVE_TUI_HIDDEN_INSTRUCTIONS_END,
    NATIVE_TUI_HIDDEN_INSTRUCTIONS_START, WORKSPACE_LIVE_SYNC_INSTRUCTIONS_SOURCE_PATH,
};

pub fn adapter_key_for_provider(provider: &str) -> &str {
    match provider {
        "default" => "opencode",
        "claude-headless" | "claude-p" => "claude",
        // Deferred queue promotion may relaunch these structured fixtures.
        #[cfg(any(test, feature = "test-support"))]
        "slow-structured" | "lost-ack-structured" | "unresponsive-structured"
            if crate::is_test_harness() =>
        {
            "dev-stub"
        }
        value => value,
    }
}

pub fn provider_id_for_launch(provider: &str) -> &str {
    match provider {
        "default" => "opencode",
        value => value,
    }
}

pub fn canonical_provider_family(provider: &str) -> Option<&'static str> {
    canonical_provider_family_in(&PROVIDERS, provider)
}

pub fn canonical_provider_family_in(
    providers: &[ProviderDescriptor],
    provider: &str,
) -> Option<&'static str> {
    provider_descriptor_for_launch_id_in(providers, provider).map(|descriptor| descriptor.id)
}

/// First-party harness windows: Codex's effective 258,400-token window and
/// current Claude Code defaults. Claude `/context` and the official model
/// configuration docs verify the alias and explicit-ID table below.
pub fn model_context_window_tokens(provider: &str, model: &str) -> u64 {
    match canonical_provider_family(provider) {
        Some("codex") => 258_400,
        Some("claude") => {
            let normalized = model.trim().to_ascii_lowercase();
            let model = match normalized.split_once('/') {
                Some((namespace, model))
                    if canonical_provider_family(namespace) == Some("claude") =>
                {
                    model
                }
                _ => normalized.as_str(),
            };
            // Current first-party Claude Code defaults, verified with `/context`.
            // Older explicit IDs stay 200k unless extended context is selected.
            if model.ends_with("[1m]")
                || matches!(model, "default" | "sonnet" | "opus" | "opusplan" | "fable")
                || [
                    "claude-sonnet-5",
                    "claude-opus-4-7",
                    "claude-opus-4-8",
                    "claude-opus-5",
                    "claude-fable-5",
                ]
                .iter()
                .any(|prefix| model == *prefix || model.starts_with(&format!("{prefix}-")))
            {
                1_000_000
            } else {
                200_000
            }
        }
        Some("antigravity") => 1_000_000,
        _ => 128_000,
    }
}

/// Apply the account's native CLI cap to both the switch guard and its packet.
pub fn effective_model_context_window_tokens(provider: &str, model: &str, disable_1m: bool) -> u64 {
    let window = model_context_window_tokens(provider, model);
    if disable_1m && canonical_provider_family(provider) == Some("claude") {
        window.min(200_000)
    } else {
        window
    }
}

/// The window a run's next turn has: the one the provider reported, or before
/// its first report (a fresh run) the window of the model it runs.
pub fn run_context_window_tokens(run: &RuntimeProviderRun) -> u64 {
    run.usage().context_window.unwrap_or_else(|| {
        effective_model_context_window_tokens(
            run.provider(),
            run.model(),
            claude_1m_context_disabled(run),
        )
    })
}

pub fn claude_1m_context_disabled(run: &RuntimeProviderRun) -> bool {
    run.pty_env()
        .get("CLAUDE_CODE_DISABLE_1M_CONTEXT")
        .cloned()
        .or_else(|| {
            (!run
                .pty_env_remove()
                .iter()
                .any(|key| key == "CLAUDE_CODE_DISABLE_1M_CONTEXT"))
            .then(|| std::env::var("CLAUDE_CODE_DISABLE_1M_CONTEXT").ok())
            .flatten()
        })
        .as_deref()
        == Some("1")
}

pub fn provider_run_is_claude_headless(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "claude" && run.provider() == "claude-headless"
}

pub fn provider_run_uses_claude_native_bridge(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "claude"
        && (!run.client_interface().is_chariox() || provider_run_is_claude_headless(run))
}

/// Claude `-p` runs in Plan mode, or Build mode with the `Required` level, route tool
/// permission decisions through the runtime MCP `chariox.permission_prompt` tool, as
/// their launch flags say; native TUI runs use the hook instead. Other runs
/// neither list nor answer it.
pub fn provider_run_uses_claude_permission_prompt_tool(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "claude"
        && provider_run_uses_structured_prompt_io(run)
        && (run.execution_mode() == AgentExecutionMode::Plan
            || run.permission_level() == AgentPermissionLevel::Required)
}

pub fn is_structured_fixture(adapter: &str, model: &str) -> bool {
    adapter == "dev-stub" && model == "structured-fixture"
}

pub fn provider_run_uses_opencode_io(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "opencode" || is_structured_fixture(run.adapter_key(), run.model())
}

pub fn provider_run_uses_structured_prompt_io(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "codex"
        || run.adapter_key() == "antigravity"
        || (run.adapter_key() == "claude"
            && run.client_interface().is_chariox()
            && !provider_run_uses_claude_native_bridge(run))
        || provider_run_uses_opencode_io(run)
        || (run.adapter_key() == "dev-stub"
            && matches!(
                run.provider(),
                "slow-structured" | "lost-ack-structured" | "unresponsive-structured"
            ))
}

pub fn provider_run_requires_authoritative_turn_completion(run: &RuntimeProviderRun) -> bool {
    ProviderRegistry::new()
        .resolve(run.adapter_key())
        .is_some_and(|adapter| adapter.requires_authoritative_turn_completion())
}

pub fn provider_run_supports_selection_sync(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "opencode"
}

pub fn provider_run_refreshes_selection_on_read(run: &RuntimeProviderRun) -> bool {
    provider_run_supports_selection_sync(run) && run.client_interface().is_chariox()
}

pub fn provider_run_waits_for_workflow_publication_completion(run: &RuntimeProviderRun) -> bool {
    provider_descriptor(run.adapter_key()).is_some_and(|descriptor| {
        descriptor
            .capabilities
            .waits_for_workflow_publication_completion
    })
}

// A notification handler alone does not guarantee visibility in an active turn.
// Codex logs changes; OpenCode refreshes asynchronously. Until live immediate
// turn visibility is verified, both use the official reload/resume fallback.
pub fn provider_runtime_catalog_requires_reload(provider: &str) -> bool {
    provider != "dev-stub"
}

/// Whether this provider run exposes `chariox.tools.find` so newly granted App
/// tools can be loaded and called immediately in the same turn without an idle
/// provider reload. Matches `LeanListing::for_run`.
pub fn provider_run_supports_on_demand_tool_find(
    run: &RuntimeProviderRun,
    agents: &crate::config::UserAgentsConfig,
) -> bool {
    if provider_descriptor(run.adapter_key()).is_none() {
        return false;
    }
    !(!run.is_assistant()
        && !run.is_sub_agent()
        && agents.room_agent_tool_loading_mode() == crate::config::ToolLoadingMode::Upfront)
}

pub fn provider_run_reuses_run_for_mcp_continuation_reload(run: &RuntimeProviderRun) -> bool {
    provider_descriptor(run.adapter_key()).is_some_and(|descriptor| {
        descriptor
            .capabilities
            .reuses_run_for_mcp_continuation_reload
    })
}

pub fn provider_adapter_supports_policy_reload(adapter_key: &str) -> bool {
    provider_descriptor(adapter_key).is_some()
}

pub fn provider_batch_launch_concurrency_limit(
    adapter_key: &str,
    provider: &str,
    default_limit: usize,
) -> usize {
    if adapter_key == "dev-stub" || provider == "dev-stub" {
        return 64;
    }
    // `claude-code` is the name some callers give the Claude adapter.
    let is_harness = |id: &str| provider_descriptor(id).is_some() || id == "claude-code";
    if is_harness(adapter_key) || is_harness(provider) {
        return 16;
    }
    default_limit
}

pub fn retain_public_inventory_providers(providers: &mut Vec<String>) {
    retain_public_inventory_providers_with_dev_stub_policy(providers, dev_stub_enabled());
}

pub const DEV_STUB_ENV: &str = "CHARIOX_PROVIDER_DEV_STUB";

pub fn dev_stub_enabled() -> bool {
    std::env::var(DEV_STUB_ENV).as_deref() == Ok("1")
}

fn retain_public_inventory_providers_with_dev_stub_policy(
    providers: &mut Vec<String>,
    include_dev_stub: bool,
) {
    if !include_dev_stub {
        providers.retain(|provider| provider != "dev-stub");
    }
}

pub fn provider_run_supports_policy_reload(run: &RuntimeProviderRun) -> bool {
    provider_adapter_supports_policy_reload(run.adapter_key())
}

pub fn provider_run_uses_runtime_structured_utility_prompt(run: &RuntimeProviderRun) -> bool {
    run.adapter_key() == "antigravity"
        || (run.adapter_key() == "claude" && !provider_run_uses_claude_native_bridge(run))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderUtilityExecutionPolicy {
    ExistingRun,
    /// MP-08: No source reads, commands, MCPs, host instructions or prior thread.
    MetadataOnlyDiscovery,
    /// A provider command on the run's own session, such as Claude's
    /// `/compact`: sent bare, and it answers with no assistant text.
    SessionCommand,
    /// A setup turn the person asked for (publishing a new Room): it runs commands in the run's
    /// folder under the run's permissions, its approvals reach the person like any agent's, and
    /// the whole answer comes back so a closing verdict line is never lost. A Claude run with no
    /// structured I/O (headless) runs it on a fresh `claude -p` child that may run only `git`
    /// and `gh`.
    RoomCommands,
}

impl ProviderUtilityExecutionPolicy {
    pub fn is_metadata_only(self) -> bool {
        matches!(self, Self::MetadataOnlyDiscovery)
    }

    pub fn is_read_only_discovery(self) -> bool {
        matches!(self, Self::MetadataOnlyDiscovery)
    }

    /// Command and file approvals of this turn go to the person through the kernel's bridge.
    pub fn asks_the_person_for_approvals(self) -> bool {
        matches!(self, Self::RoomCommands)
    }

    /// The answer is the agent's whole reply, not its first line.
    pub fn returns_whole_answer(self) -> bool {
        matches!(self, Self::RoomCommands)
    }

    /// The prompt goes out as given, without the kernel's turn context.
    pub fn sends_bare_prompt(self) -> bool {
        matches!(self, Self::MetadataOnlyDiscovery | Self::SessionCommand)
    }
}

pub fn run_blocking_provider_utility_prompt(
    run: &RuntimeProviderRun,
    visible_user_prompt: &str,
    hidden_system_context: &str,
    timeout: Duration,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
) -> Result<String, crate::error::DaemonError> {
    run_blocking_provider_utility_prompt_with_admission(
        run,
        visible_user_prompt,
        hidden_system_context,
        timeout,
        operation,
        policy,
        None,
        None,
        None,
    )
}

/// `stop` ends this request's own utility turn and returns once it has ended.
#[allow(clippy::too_many_arguments)]
pub fn run_blocking_provider_utility_prompt_with_admission(
    run: &RuntimeProviderRun,
    visible_user_prompt: &str,
    hidden_system_context: &str,
    timeout: Duration,
    operation: &'static str,
    policy: ProviderUtilityExecutionPolicy,
    admission: Option<ProviderUtilityAdmission>,
    stop: Option<&UtilityStop>,
    native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<String, crate::error::DaemonError> {
    match run.adapter_key() {
        "codex" => codex_runtime::run_codex_utility_prompt_with_admission(
            run,
            visible_user_prompt,
            hidden_system_context,
            timeout,
            policy,
            admission,
            stop,
            native_interaction_bridge,
        ),
        "opencode" if admission.is_some() => Err(crate::error::DaemonError::LocalTransport {
            operation,
            message: "protected utility submission is unavailable for the OpenCode adapter".into(),
        }),
        "opencode" => opencode_binding::run_opencode_utility_prompt(
            run,
            visible_user_prompt,
            hidden_system_context,
            timeout,
            policy,
            stop,
            native_interaction_bridge,
        ),
        adapter_key => Err(crate::error::DaemonError::LocalTransport {
            operation,
            message: format!(
                "agent utility prompts are not supported for provider adapter `{adapter_key}`"
            ),
        }),
    }
}
pub use workspace_write_fence::{
    apply_workspace_write_fence, workspace_write_fence_active, workspace_write_fence_backend,
    workspace_write_fence_supported, workspace_write_fence_unavailable_reason,
    MACOS_SEATBELT_BACKEND, WORKSPACE_WRITE_FENCE_ENV,
};

#[cfg(any(test, feature = "test-support"))]
pub use opencode_client::{
    OpenCodeQuestionFieldType, OpenCodeQuestionInfo, OpenCodeQuestionOption,
};
#[cfg(any(test, feature = "test-support"))]
pub use opencode_runtime::{
    assert_native_non_retryability as assert_opencode_native_non_retryability,
    build_question_interaction as build_opencode_question_interaction,
};

#[cfg(test)]
mod row3039_attachment_tests;

#[cfg(test)]
mod tests {
    use super::{
        adapter_key_for_provider, canonical_provider_family,
        provider_adapter_supports_policy_reload, provider_batch_launch_concurrency_limit,
        provider_id_for_launch, provider_run_is_claude_headless,
        provider_run_refreshes_selection_on_read,
        provider_run_reuses_run_for_mcp_continuation_reload, provider_run_supports_policy_reload,
        provider_run_supports_selection_sync, provider_run_uses_claude_native_bridge,
        provider_run_uses_runtime_structured_utility_prompt,
        provider_run_waits_for_workflow_publication_completion, retain_public_inventory_providers,
        retain_public_inventory_providers_with_dev_stub_policy,
        run_blocking_provider_utility_prompt, AgentEndpointMode, LaunchProviderRequest,
        ProviderClientInterface, ProviderLaunchResult, ProviderUtilityExecutionPolicy,
        RuntimeProviderRun,
    };

    #[test]
    fn only_room_commands_ask_the_person_and_keep_the_whole_answer() {
        assert!(ProviderUtilityExecutionPolicy::RoomCommands.asks_the_person_for_approvals());
        assert!(ProviderUtilityExecutionPolicy::RoomCommands.returns_whole_answer());
        for other in [
            ProviderUtilityExecutionPolicy::ExistingRun,
            ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery,
            ProviderUtilityExecutionPolicy::SessionCommand,
        ] {
            assert!(!other.asks_the_person_for_approvals());
            assert!(!other.returns_whole_answer());
        }
    }

    #[test]
    fn claude_provider_mode_namespaces_keep_the_same_context_window() {
        for provider in ["claude", "claude-p", "claude-headless"] {
            for model in ["sonnet", "claude-sonnet-5-5", "haiku"] {
                let qualified = format!("{provider}/{model}");
                assert_eq!(
                    super::model_context_window_tokens(provider, &qualified),
                    super::model_context_window_tokens(provider, model),
                    "MP-08 MP-10 MP-11 {qualified} must retain its native window"
                );
            }
        }
        assert_eq!(
            super::model_context_window_tokens("claude", "codex/sonnet"),
            200_000
        );
    }

    #[test]
    fn claude_context_windows_match_official_cli_context_probes() {
        for model in [
            "sonnet",
            "opus",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-opus-4-7",
            "claude/sonnet[1m]",
        ] {
            assert_eq!(
                super::model_context_window_tokens("claude", model),
                1_000_000,
                "{model}"
            );
        }
        for model in [
            "haiku",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-6",
            "claude-opus-4-6",
        ] {
            assert_eq!(
                super::model_context_window_tokens("claude", model),
                200_000,
                "{model}"
            );
        }
    }

    #[test]
    fn claude_headless_provider_mode_is_provider_policy() {
        let headless = provider_run("claude", "claude-headless");
        let regular = provider_run("claude", "claude");

        assert!(provider_run_is_claude_headless(&headless));
        assert!(provider_run_uses_claude_native_bridge(&headless));
        assert!(!provider_run_is_claude_headless(&regular));
        assert!(!provider_run_uses_claude_native_bridge(&regular));
    }

    #[test]
    fn provider_launch_identity_normalization_is_provider_policy() {
        assert_eq!(adapter_key_for_provider("default"), "opencode");
        assert_eq!(provider_id_for_launch("default"), "opencode");
        assert_eq!(adapter_key_for_provider("claude-headless"), "claude");
        assert_eq!(provider_id_for_launch("claude-headless"), "claude-headless");
        assert_eq!(adapter_key_for_provider("codex"), "codex");
        assert_eq!(provider_id_for_launch("codex"), "codex");
    }

    #[test]
    fn canonical_provider_family_normalizes_provider_modes() {
        assert_eq!(canonical_provider_family(" CODEX "), Some("codex"));
        assert_eq!(canonical_provider_family("opencode"), Some("opencode"));
        assert_eq!(canonical_provider_family("claude-headless"), Some("claude"));
        assert_eq!(canonical_provider_family("claude-p"), Some("claude"));
        assert_eq!(canonical_provider_family("unknown"), None);
    }

    #[test]
    fn opencode_selection_refresh_is_provider_policy() {
        let chariox_opencode = provider_run("opencode", "opencode");
        let native_opencode = provider_run_with_client_interface(
            "opencode",
            "opencode",
            ProviderClientInterface::NativeTui,
        );
        let codex = provider_run("codex", "codex");

        assert!(provider_run_supports_selection_sync(&chariox_opencode));
        assert!(provider_run_supports_selection_sync(&native_opencode));
        assert!(!provider_run_supports_selection_sync(&codex));

        assert!(provider_run_refreshes_selection_on_read(&chariox_opencode));
        assert!(!provider_run_refreshes_selection_on_read(&native_opencode));
        assert!(!provider_run_refreshes_selection_on_read(&codex));
    }

    #[test]
    fn workflow_publication_completion_wait_is_provider_policy() {
        let structured_claude = provider_run("claude", "claude");
        let headless_claude = provider_run("claude", "claude-headless");
        let native_claude = provider_run_with_client_interface(
            "claude",
            "claude",
            ProviderClientInterface::NativeTui,
        );
        let codex = provider_run("codex", "codex");
        let opencode = provider_run("opencode", "opencode");

        assert!(provider_run_waits_for_workflow_publication_completion(
            &structured_claude
        ));
        assert!(provider_run_waits_for_workflow_publication_completion(
            &headless_claude
        ));
        assert!(provider_run_waits_for_workflow_publication_completion(
            &native_claude
        ));
        assert!(provider_run_waits_for_workflow_publication_completion(
            &codex
        ));
        assert!(!provider_run_waits_for_workflow_publication_completion(
            &opencode
        ));
    }

    #[test]
    fn runtime_catalog_refresh_uses_official_provider_policy() {
        assert!(!super::provider_runtime_catalog_requires_reload("dev-stub"));
        for provider in ["codex", "opencode", "claude", "claude-headless", "unknown"] {
            assert!(
                super::provider_runtime_catalog_requires_reload(provider),
                "MP-08/MP-10 {provider} must use the documented resume fallback"
            );
        }
    }

    #[test]
    fn mcp_continuation_reload_run_reuse_is_provider_policy() {
        let opencode = provider_run("opencode", "opencode");
        let codex = provider_run("codex", "codex");
        let claude = provider_run("claude", "claude");

        assert!(provider_run_reuses_run_for_mcp_continuation_reload(
            &opencode
        ));
        assert!(!provider_run_reuses_run_for_mcp_continuation_reload(&codex));
        assert!(!provider_run_reuses_run_for_mcp_continuation_reload(
            &claude
        ));
    }

    #[test]
    fn provider_policy_reload_support_is_provider_policy() {
        for adapter in ["claude", "codex", "opencode"] {
            assert!(
                provider_adapter_supports_policy_reload(adapter),
                "{adapter} should relaunch when launch-time runtime config changes"
            );
            assert!(
                provider_run_supports_policy_reload(&provider_run(adapter, adapter)),
                "{adapter} runs should relaunch when launch-time runtime config changes"
            );
        }
        for adapter in ["dev-stub", "unknown"] {
            assert!(
                !provider_adapter_supports_policy_reload(adapter),
                "{adapter} should not use provider relaunch policy"
            );
            assert!(
                !provider_run_supports_policy_reload(&provider_run(adapter, adapter)),
                "{adapter} runs should not use provider relaunch policy"
            );
        }
    }

    #[test]
    fn provider_batch_launch_concurrency_limit_is_provider_policy() {
        assert_eq!(
            provider_batch_launch_concurrency_limit("codex", "codex", 99),
            16
        );
        assert_eq!(
            provider_batch_launch_concurrency_limit("default-adapter", "opencode", 99),
            16
        );
        assert_eq!(
            provider_batch_launch_concurrency_limit("dev-stub", "codex", 99),
            64
        );
        assert_eq!(
            provider_batch_launch_concurrency_limit("custom", "custom", 99),
            99
        );
    }

    #[test]
    fn public_inventory_provider_visibility_is_provider_policy() {
        let mut providers = vec![
            "codex".to_string(),
            "dev-stub".to_string(),
            "opencode".to_string(),
        ];

        retain_public_inventory_providers(&mut providers);

        assert_eq!(providers, vec!["codex", "opencode"]);
    }

    #[test]
    fn public_inventory_provider_visibility_can_include_dev_stub_for_drills() {
        let mut providers = vec![
            "codex".to_string(),
            "dev-stub".to_string(),
            "opencode".to_string(),
        ];

        retain_public_inventory_providers_with_dev_stub_policy(&mut providers, true);

        assert_eq!(providers, vec!["codex", "dev-stub", "opencode"]);
    }

    #[test]
    fn runtime_structured_utility_prompt_is_provider_policy() {
        let structured_claude = provider_run("claude", "claude");
        let headless_claude = provider_run("claude", "claude-headless");
        let native_claude = provider_run_with_client_interface(
            "claude",
            "claude",
            ProviderClientInterface::NativeTui,
        );
        let codex = provider_run("codex", "codex");
        let opencode = provider_run("opencode", "opencode");

        assert!(provider_run_uses_runtime_structured_utility_prompt(
            &structured_claude
        ));
        assert!(!provider_run_uses_runtime_structured_utility_prompt(
            &headless_claude
        ));
        assert!(!provider_run_uses_runtime_structured_utility_prompt(
            &native_claude
        ));
        assert!(!provider_run_uses_runtime_structured_utility_prompt(&codex));
        assert!(!provider_run_uses_runtime_structured_utility_prompt(
            &opencode
        ));
    }

    #[test]
    fn blocking_utility_prompt_reports_unsupported_adapter() {
        let run = provider_run("dev-stub", "utility-unsupported");
        let error = run_blocking_provider_utility_prompt(
            &run,
            "visible",
            "hidden",
            std::time::Duration::from_secs(1),
            "test utility",
            ProviderUtilityExecutionPolicy::ExistingRun,
        )
        .expect_err("unsupported adapter should fail before provider I/O");

        match error {
            crate::error::DaemonError::LocalTransport { operation, message } => {
                assert_eq!(operation, "test utility");
                assert!(message.contains("dev-stub"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    fn provider_run(adapter_key: &str, provider: &str) -> RuntimeProviderRun {
        provider_run_with_client_interface(adapter_key, provider, ProviderClientInterface::Chariox)
    }

    fn provider_run_with_client_interface(
        adapter_key: &str,
        provider: &str,
        client_interface: ProviderClientInterface,
    ) -> RuntimeProviderRun {
        let request =
            LaunchProviderRequest::new("session-1", adapter_key, provider, "default", "model")
                .with_client_interface(client_interface);
        RuntimeProviderRun::new(
            format!("provider-run-{adapter_key}-{provider}"),
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: provider.to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }
}
