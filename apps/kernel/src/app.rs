use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

pub(crate) mod attachment_artifacts;
mod config_runtime;
mod daemon_lifecycle;
mod durable_runtime_state;
mod state_check;
pub use state_check::check_state;
mod external_provider_session_discovery;
#[cfg(test)]
mod restored_agent_names_tests;
#[cfg(test)]
mod room_environment_durability_tests;
pub(crate) use external_provider_session_discovery::find_external_provider_prompt_recovery_match;
mod agent_move_backing;
#[cfg(unix)]
mod lease_handover;
mod leased_agent_table;
#[cfg(unix)]
pub(crate) use lease_handover::LeaseHandover;
mod external_provider_sessions;
mod history_access;
mod history_event_context;
mod kernel_agent;
mod kernel_api_facade;
mod kernel_session;
mod legacy_workflow_history;
mod prompt_activity;
mod prompt_lifecycle;
mod prompt_state_owner;
mod provider_account_authority;
mod provider_activation;
mod provider_endpoint_identity;
mod provider_focus;
mod provider_launch_failure_retry;
mod provider_launch_policy;
mod provider_launch_request;
pub(crate) use provider_launch_request::{chosen_workspace, handed_over_credentials};
mod provider_liveness;
pub(crate) mod provider_output;
mod provider_output_claude_native;
mod provider_output_fanout;
mod provider_output_prompt_settlement;
mod provider_output_resume;
#[cfg(test)]
pub(crate) use provider_output_resume::persist_resolved_resume_state;
mod provider_output_trace;
mod provider_processes;
mod provider_prompt_launch;
pub(crate) use provider_prompt_launch::PromptProviderRun;
mod provider_run_read;
mod provider_runtime;
mod provider_tool_close;
mod provider_tracking;
mod relay_runtime;
pub(crate) use relay_runtime::RelayRegistrationSource;
mod remote_agent_binding;
pub(crate) use remote_agent_binding::strip_worker_lease_credentials;
mod remote_kernel_selection;
mod remote_lease;
mod remote_workspace_live_sync_fanout;
#[cfg(all(test, unix))]
mod room_terminal_managed_tests;
mod session_runtime;
mod terminal_fanout;
pub(crate) mod terminal_input;
mod turn_substitute;
mod workflow_design_events;
pub(crate) mod workflow_output_follow_up;
pub(crate) mod workflow_runtime;
mod workflow_workspace_claims;

pub(crate) use attachment_artifacts::{attachment_artifact_root, attachment_artifact_roots};
pub(crate) use external_provider_session_discovery::{
    claude_compaction_turn_id, discover_external_provider_sessions,
    discover_external_provider_sessions_for_profiles,
    external_provider_session_candidate_paths_for_profiles,
    external_provider_session_discovery_candidate_paths,
    external_provider_session_discovery_signature_for_candidates,
    external_provider_session_transcript_needs_refresh,
    external_provider_session_transcript_needs_refresh_for_profile,
    read_external_provider_observed_turns, read_external_provider_observed_turns_for_profile,
    ExternalProviderSessionDiscoverySignature, ExternalProviderSessionProfileRoot,
};
pub(crate) use external_provider_sessions::{
    AttachedProviderTranscriptCursorKey, AttachedProviderTranscriptCursorStore,
    ExternalProviderSessionAttachmentRef, ExternalProviderSessionIndexStore,
};
pub(crate) use history_event_context::{HistoryEventContextOverrides, HistoryEventContextResolver};
pub(crate) use prompt_activity::{
    ActivePromptState, ActiveTurnPhase, ActiveTurnState, ActiveTurnStore, PromptActivityStore,
    PromptWorkspaceClaimStore,
};
pub(crate) use prompt_lifecycle::{
    serialize_remote_prompt_attachments, KernelPreparedPromptSubmission, KernelPromptAbortDispatch,
    KernelPromptCancellation, KernelPromptDispatch, KernelPromptSubmission,
    KernelQueuedPromptCancellation, KernelQueuedPromptSteer, KernelQueuedPromptUpdate,
    KernelRemotePromptDispatch, KernelRemotePromptDispatchIntent,
};
pub(crate) use provider_output_claude_native::clear_claude_context_delivery_for_settled_prompt;
#[cfg(test)]
pub(crate) use provider_output_claude_native::tests::{startup_readiness_run, StartupTrustBridge};
pub(crate) use provider_output_claude_native::{
    claude_headless_owner_decision_pending, claude_headless_prompt_queued_behind_running_turn,
    claude_headless_prompt_written, claude_headless_stuck_screen_line,
    claude_native_pending_prompt_cancel_input, claude_native_recent_terminal_failure,
    claude_native_trust_dialog_update, claude_native_trust_interaction_id,
    claude_native_trust_keys, claude_permission_title, claude_workspace_trust_declined,
    fence_cancelled_claude_turn, format_claude_permission_message,
    write_claude_hook_context_response, ClaudeNativeDispatchAttempt, ClaudeNativeProcessOutcome,
    ClaudeTrustDialog, ClaudeTrustKeys, NativePromptHandoffPolicy,
    CLAUDE_NATIVE_CONTEXT_REJECTION_MESSAGE,
};
#[cfg(test)]
pub(crate) use provider_output_claude_native::{
    finish_claude_workspace_trust_resolution, ProviderOutputClaudeNativeBridge,
};
pub(crate) use provider_tool_close::{
    background_calls, ended_background_call_ids, ended_background_provider_tool_rows,
    ended_open_provider_tool_rows, interrupted_foreground_provider_tool_rows, is_work_of_a_turn,
    BackgroundCalls, EndedProviderToolRow, ProviderToolEnding, FOREGROUND_COMMAND_RESTART_REASON,
    JOB_ROW_KEY_PREFIX,
};
pub(crate) use provider_tracking::{
    ProviderCatalogCacheStore, ProviderProcessTrackingStore, TrackedProviderProcess,
};
pub(crate) use workflow_design_events::WorkflowDesignEventStore;

use crate::agent::{AgentService, AgentServiceStore};
use crate::attachment::{AttachmentService, AttachmentServiceStore};
use crate::config::DaemonConfig;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::execution_lease::{ExecutionLease, LeasedWorkflowTurnBinding};
use crate::history::{OperationalHistoryStore, SessionHistoryStore};
use crate::provider::{
    OpenCodeProviderCatalog, ProviderProcessInfo, ProviderProcessService,
    ProviderProcessServiceStore, ProviderRunOperationLanes, RuntimeProviderRun,
};
use crate::pty::{PtyManager, PtyOutputSignal};
use crate::runtime::projection::{
    AgentRuntimeProjectionStore, DaemonConfigProjectionStore, ProviderCatalogProjectionStore,
    ProviderProcessProjectionStore, ProviderRunProjectionStore,
    RemoteRelayInventoryProjectionStore, SessionStateProjectionStore, TransportHealthStore,
};
use crate::runtime::prompt_state::PromptStateOwner;
use crate::runtime::workspace_coordinator::WorkspaceCoordinator;
use crate::session::{RuntimeSession, SessionService, SessionStateStore};
use crate::terminal::{TerminalStreamHealthStore, TerminalStreamStore};
use crate::transport::relay_client::RelayClientState;
pub(crate) use kernel_agent::KernelAgentService;
#[cfg(test)]
pub(crate) use kernel_session::settle_remote_spawn_failure;
pub(crate) use kernel_session::{KernelSessionReadService, KernelSessionService};
pub(crate) use legacy_workflow_history::LegacyWorkflowHistoryStore;
pub(crate) use prompt_lifecycle::{ProviderPromptDispatcher, RemoteWorkflowTurnContextResolver};
pub(crate) use provider_activation::StartedProviderLaunch;
pub(crate) use provider_launch_failure_retry::{
    ProviderLaunchFailureRetry, ProviderLaunchFailureRetryScheduleOutcome,
    ProviderLaunchFailureRetryStore,
};
pub(crate) use provider_launch_policy::{
    apply_metaagent_launch_policy, default_provider_env_remove,
    failed_provider_resume_state_replacement,
    failed_provider_resume_state_replacement_from_message, generate_runtime_mcp_auth_token,
    granted_mcp_servers_for_agent_launch, resolve_mcp_credentials_for_launch,
    sanitize_resume_state_for_launch, workspace_live_sync_protected_roots,
};
pub(crate) use provider_liveness::ProviderRunExitSessionSummary;
pub(crate) use provider_processes::{
    stop_processes_left_by_dead_kernels, ProviderLaunchProcessRuntime, ProviderProcessReapSummary,
    ProviderProcessTracker,
};
pub(crate) use provider_run_read::ProviderRunReadService;
pub(crate) use remote_lease::{
    DrainedLeasedProjection, HeldTurnRecovery, LeaseCallerBinding, PreparedLeasedProviderRun,
    RemoteCompletionHarvest, RemoteLeaseRuntime,
};
#[cfg(test)]
pub(crate) use remote_lease::{
    LeasedAgentCleanupPhase, ProviderCleanupFailurePoint, REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS,
};

pub struct DaemonApp {
    config: DaemonConfig,
    started_at_ms: u64,
    relay_client_state: Arc<tokio::sync::RwLock<RelayClientState>>,
    slice_private_relay_connectors: crate::transport::relay_client::SlicePrivateRelayConnectors,
    pub(crate) agents: AgentServiceStore,
    pub(crate) attachments: AttachmentServiceStore,
    pty: PtyManager,
    /// Shared with the runtime state; held here so lease teardown, which
    /// runs on the app alone, can end a leased Room's terminals.
    room_terminals: crate::room_terminal::RoomTerminalService,
    pub(crate) providers: ProviderProcessServiceStore,
    pub(crate) provider_catalog_cache: ProviderCatalogCacheStore,
    pub(crate) provider_process_tracking: ProviderProcessTrackingStore,
    provider_launch_failure_retries: ProviderLaunchFailureRetryStore,
    external_provider_sessions: ExternalProviderSessionIndexStore,
    attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore,
    pub(crate) active_turns: ActiveTurnStore,
    pub(crate) prompt_activity: PromptActivityStore,
    pub(crate) runtime_tool_call_activity: crate::runtime::state::RuntimeToolCallActivity,
    // MP-08 / MP-10 / MP-11: one authority across independently built runtime actors.
    pub(crate) kernel_browser_host: crate::runtime::kernel_browser_host::KernelBrowserHost,
    pub(crate) calls: Arc<crate::calls::CallService>,
    pub(crate) dictation: Arc<crate::dictation::DictationService>,
    pub(crate) device: Arc<crate::device::DeviceServices>,
    pub(crate) voice: Arc<crate::voice::VoiceService>,
    pub(crate) duplex_sessions: Arc<crate::voice_capabilities::DuplexSessionManager>,
    pub(crate) private_assessment_dispatch:
        Option<crate::runtime::state::PrivateAssessmentDispatch>,
    prompt_workspace_claims: PromptWorkspaceClaimStore,
    prompt_state_owner: PromptStateOwner,
    pub(crate) sessions: SessionStateStore,
    history: SessionHistoryStore,
    operational_history: OperationalHistoryStore,
    durable_state: DurableKernelStateStore,
    pub(crate) person_inbox_changes: Arc<crate::runtime::state::RuntimeChangeSignal>,
    app_control: crate::runtime::app_control::AppControlService,
    worker_prompt_receipts: crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptStore,
    worker_steer_receipts: crate::durable_state::worker_steer_receipts::WorkerSteerReceiptStore,
    pub(crate) agent_moves: crate::agent_move::AgentMoveStore,
    pub(crate) room_setup: crate::session::RoomSetupStore,
    managed_context_transfers: crate::managed_context::transfer::ManagedContextTransferStore,
    managed_context_outbound:
        crate::managed_context::outbound_service::ManagedContextOutboundOperationStore,
    managed_kernel_registration:
        Option<crate::managed_bootstrap::ConfirmedManagedKernelRegistration>,
    legacy_workflow_history: LegacyWorkflowHistoryStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    metaagent_events: crate::runtime::metaagent_event::MetaagentEventStore,
    metaagent_trace_subscriptions: crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
    config_projection: DaemonConfigProjectionStore,
    session_projection: SessionStateProjectionStore,
    sudo_window_projection: crate::runtime::state::SudoWindowProjection,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    provider_catalog_projection: ProviderCatalogProjectionStore,
    kernel_resource_changes: crate::transport::kernel_resource_feed::KernelResourceChanges,
    ui_surfaces: crate::runtime::ui_surface::UiSurfaces,
    provider_run_projection: ProviderRunProjectionStore,
    pending_agent_context_handoffs: crate::runtime::state::PendingAgentContextHandoffStore,
    provider_process_projection: ProviderProcessProjectionStore,
    remote_relay_inventory_projection: RemoteRelayInventoryProjectionStore,
    credential_enrollment_control:
        crate::runtime::credential_enrollment_control::CredentialEnrollmentControl,
    transport_health: TransportHealthStore,
    workspace_coordinator: WorkspaceCoordinator,
    terminal: TerminalStreamStore,
    workflow_design_events: WorkflowDesignEventStore,
    pending_structured_output_records: provider_output::StructuredOutputRecordStore,
    pending_workflow_remote_prompt_dispatches: Vec<KernelRemotePromptDispatch>,
    execution_leases: BTreeMap<String, ExecutionLease>,
    leased_agents: leased_agent_table::LeasedAgentTable,
    leased_projection_deliveries: BTreeMap<String, remote_lease::LeasedProjectionDelivery>,
    execution_lease_callers: BTreeMap<String, remote_lease::LeaseCallerBinding>,
    leased_agent_callers: BTreeMap<String, remote_lease::LeaseCallerBinding>,
    completed_execution_lease_callers: BTreeMap<String, remote_lease::LeaseCallerBinding>,
    completed_leased_agent_callers: BTreeMap<String, remote_lease::LeaseCallerBinding>,
    pending_execution_lease_authorizations:
        BTreeMap<(String, remote_lease::LeaseCallerBinding), usize>,
    pending_leased_agent_authorizations:
        BTreeMap<(String, remote_lease::LeaseCallerBinding), usize>,
    completed_leased_agent_deletions: VecDeque<String>,
    completed_execution_lease_deletions: VecDeque<String>,
    #[cfg(test)]
    leased_runtime_projection_pauses: BTreeMap<String, std::sync::Weak<()>>,
    leased_agent_cleanup_phases: BTreeMap<String, remote_lease::LeasedAgentCleanupPhase>,
    #[cfg(test)]
    leased_agent_cleanup_failures: BTreeMap<String, remote_lease::LeasedAgentCleanupPhase>,
    #[cfg(test)]
    leased_agent_provider_cleanup_failures:
        BTreeMap<String, remote_lease::ProviderCleanupFailurePoint>,
    /// Workflow bindings are keyed by backing/home prompt, not provider run.
    /// A provider run can have one active turn plus queued turns, each with a
    /// different workflow context and capability snapshot.
    leased_workflow_turns: BTreeMap<String, LeasedWorkflowTurnBinding>,
    leased_turns_waiting_for_capacity: VecDeque<remote_lease::LeasedTurnWaitingForCapacity>,
    remote_git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore,
    completed_git_turn_snapshots: crate::git_observer::CompletedGitTurnSnapshotStore,
    slices: crate::slice::SliceStore,
    next_execution_lease_number: u64,
    next_leased_agent_number: u64,
    turn_substitute_launch: Option<turn_substitute::TurnSubstituteLaunch>,
}

impl DaemonApp {
    pub fn bootstrap(config: DaemonConfig) -> Result<Self, DaemonError> {
        // Bootstrap also resolves ambient provider homes and writes their files.
        // Keep those test reads/writes inside the fixture environment boundary.
        #[cfg(test)]
        let _environment = crate::env_lock::lock();
        let bootstrap_started = Instant::now();
        let validate_started = Instant::now();
        config.validate()?;
        crate::runtime::process_resources::configure(config.user_config.kernel.resource_protection);
        crate::provider::state_confinement::configure(&config)?;
        if config.user_config.credential_vault.backend
            == crate::config::CredentialVaultBackend::CharioxEncrypted
        {
            crate::secret::restore_transferred_vault_unlock(
                &config.user_config.credential_vault.path,
                &config.daemon_id,
                &config.relay_private_key,
            )?;
            if let Err(error) = crate::secret::restore_vault_unlock_at_start(
                &config.user_config.credential_vault.path,
                &config.daemon_id,
                &config.relay_private_key,
            ) {
                crate::logging::warn_with_fields(
                    "credential_vault",
                    "Chariox vault unlock-at-start refused; vault remains locked",
                    serde_json::json!({
                        "path": config.user_config.credential_vault.path,
                        "reason": error.to_string(),
                    }),
                );
            }
        }
        crate::logging::info_with_fields(
            "daemon.startup",
            "daemon config validated",
            serde_json::json!({
                "validate_ms": validate_started.elapsed().as_millis(),
                "bootstrap_elapsed_ms": bootstrap_started.elapsed().as_millis(),
            }),
        );

        let history_started = Instant::now();
        let history = SessionHistoryStore::new_with_read_delay(
            config.session_history_root(),
            config.session_history_read_delay_ms,
        )?;
        crate::logging::info_with_fields(
            "daemon.startup",
            "session history store opened",
            serde_json::json!({
                "open_ms": history_started.elapsed().as_millis(),
                "bootstrap_elapsed_ms": bootstrap_started.elapsed().as_millis(),
                "session_history_root": config.session_history_root().display().to_string(),
            }),
        );

        let operational_history_started = Instant::now();
        let operational_history = OperationalHistoryStore::open_with_read_delay_and_max_size(
            config.operational_history_path(),
            config.operational_history_read_delay_ms,
            config.operational_history_max_size_bytes(),
        )?;
        operational_history.set_capture_enabled(config.user_config.history.operational.enabled);
        crate::logging::info_with_fields(
            "daemon.startup",
            "operational history store opened",
            serde_json::json!({
                "open_ms": operational_history_started.elapsed().as_millis(),
                "bootstrap_elapsed_ms": bootstrap_started.elapsed().as_millis(),
            }),
        );

        let durable_state_started = Instant::now();
        let durable_state = DurableKernelStateStore::open_kernel_owned(&config)?;
        crate::agent_temp::clear_after_restart();
        let worker_prompt_receipts =
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptStore::restore(
                durable_state.clone(),
            )?;
        let worker_steer_receipts =
            crate::durable_state::worker_steer_receipts::WorkerSteerReceiptStore::restore(
                durable_state.clone(),
            )?;
        let managed_context_root = config.private_runtime_state_root();
        let agent_moves =
            crate::agent_move::AgentMoveStore::open(managed_context_root.join("agent-moves"))?;
        // The same parent the transfer bridge publishes development copies under.
        if let Some(state_root) = config.durable_state_path().parent() {
            crate::managed_context::development::register_transfer_workspaces_parent(
                state_root.join("managed-context-workspaces"),
            );
        }
        let managed_kernel_registration =
            crate::managed_bootstrap::confirmed_managed_kernel_registration_from_env()?;
        let managed_context_launch_recovery =
            managed_kernel_registration
                .as_ref()
                .and_then(|registration| {
                    registration.context_plan.as_ref().map(|plan| {
                        crate::managed_context::transfer::ManagedContextLaunchRecoveryBinding {
                            environment_id: registration.environment_id.clone(),
                            kernel_id: registration.kernel_id.clone(),
                            plan: plan.package_binding(),
                        }
                    })
                });
        let managed_context_transfers =
            crate::managed_context::transfer::ManagedContextTransferStore::open_with_launch_recovery(
                managed_context_root.join("managed-context-transfers"),
                managed_context_launch_recovery.as_ref(),
            )?;
        if config.kernel_runtime_role == crate::config::KernelRuntimeRole::RemoteLeaseWorker
            && managed_context_transfers.has_incomplete_import()
        {
            return Err(DaemonError::KernelRuntimeRoleDenied {
                role: config.kernel_runtime_role.as_str(),
                operation: "startup.managed_context_import",
            });
        }
        let managed_context_outbound =
            crate::managed_context::outbound_service::ManagedContextOutboundOperationStore::open(
                managed_context_root.join("managed-context-outbound"),
            )?;
        crate::logging::info_with_fields(
            "daemon.startup",
            "durable state store opened",
            serde_json::json!({
                "open_ms": durable_state_started.elapsed().as_millis(),
                "bootstrap_elapsed_ms": bootstrap_started.elapsed().as_millis(),
            }),
        );

        let history_for_usage_samples = operational_history.clone();
        let provider_account_profiles =
            crate::account_profile::ProviderAccountProfileRegistry::open(
                config.account_profile_registry_path(),
            )?
            .with_usage_sample_observer(move |profile| {
                if let Err(error) = history_for_usage_samples
                    .record_account_usage_snapshot(&profile.owner_user_id, &profile.usage)
                {
                    tracing::warn!(
                        owner_user_id = profile.owner_user_id.as_str(),
                        provider = profile.provider.as_str(),
                        profile_id = profile.profile_id.as_str(),
                        %error,
                        "could not record account usage sample"
                    );
                }
            });
        crate::publication_provider_accounts::materialize_publication_provider_accounts(
            &provider_account_profiles,
            crate::session::DEFAULT_LOCAL_USER_ID,
            &config,
        )?;
        let provider_home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        provider_account_profiles
            .migrate_effective_defaults(crate::session::DEFAULT_LOCAL_USER_ID, &provider_home)?;

        let mut app = Self {
            agents: AgentServiceStore::new(
                AgentService::new().with_durable_state(durable_state.clone()),
            ),
            attachments: AttachmentServiceStore::new(AttachmentService::new()),
            pty: PtyManager::new(),
            room_terminals: crate::room_terminal::RoomTerminalService::new(
                config.private_runtime_state_root().join("room-terminals"),
            )?,
            providers: ProviderProcessServiceStore::new(if config.test_state_root.is_some() {
                ProviderProcessService::with_test_fixtures()
            } else {
                ProviderProcessService::new()
            }),
            provider_catalog_cache: ProviderCatalogCacheStore::default(),
            provider_process_tracking: ProviderProcessTrackingStore::received(),
            provider_launch_failure_retries: ProviderLaunchFailureRetryStore::default(),
            external_provider_sessions: ExternalProviderSessionIndexStore::default(),
            attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore::default(),
            active_turns: ActiveTurnStore::default(),
            prompt_activity: PromptActivityStore::default(),
            runtime_tool_call_activity: crate::runtime::state::RuntimeToolCallActivity::default(),
            kernel_browser_host:
                crate::runtime::kernel_browser_host::KernelBrowserHost::for_database(
                    config.private_runtime_state_root(),
                    &config.durable_state_path(),
                )
                .map_err(|_| DaemonError::InvalidConfig {
                    field: "durable_state_path",
                    message: "must be an absolute file path for private App storage",
                })?,
            // A test kernel has a simulated voice modem; tests drive its calls.
            #[cfg(test)]
            calls: crate::calls::CallService::with_test_modem(
                config.private_runtime_state_root().join("calls"),
            ),
            #[cfg(not(test))]
            calls: crate::calls::CallService::new_with_mmcli(
                config.private_runtime_state_root().join("calls"),
            ),
            dictation: crate::dictation::DictationService::new(
                config.private_runtime_state_root().join("dictation"),
            ),
            device: Arc::new(crate::device::DeviceServices::new(
                #[cfg(not(test))]
                crate::device::DeviceEnvironment::of_this_machine(
                    config.private_runtime_state_root().join("device"),
                ),
                // A kernel under test never reaches the test machine's own system services.
                #[cfg(test)]
                crate::device::DeviceEnvironment::without_buses(
                    &config.private_runtime_state_root(),
                ),
            )),
            voice: crate::voice::VoiceService::new(
                config.private_runtime_state_root().join("voice"),
            ),
            duplex_sessions: crate::voice_capabilities::DuplexSessionManager::new(),
            private_assessment_dispatch: None,
            prompt_workspace_claims: PromptWorkspaceClaimStore::default(),
            prompt_state_owner: PromptStateOwner::default(),
            sessions: SessionStateStore::new(
                SessionService::new(&config).with_durability(durable_state.clone()),
            ),
            history,
            operational_history,
            app_control: crate::runtime::app_control::AppControlService::with_vault_config(
                durable_state.clone(),
                config.user_config.credential_vault.clone(),
                config.daemon_id.clone(),
            ),
            durable_state: durable_state.clone(),
            worker_prompt_receipts,
            worker_steer_receipts,
            agent_moves,
            room_setup: crate::session::RoomSetupStore::durable(
                durable_state.clone(),
                &config.daemon_id,
            )?,
            managed_context_transfers,
            managed_context_outbound,
            managed_kernel_registration,
            legacy_workflow_history: LegacyWorkflowHistoryStore::default(),
            provider_account_profiles,
            metaagent_events: crate::runtime::metaagent_event::MetaagentEventStore::default(),
            metaagent_trace_subscriptions:
                crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore::default(),
            config_projection: DaemonConfigProjectionStore::new(config.clone()),
            session_projection: SessionStateProjectionStore::default(),
            sudo_window_projection: Default::default(),
            agent_runtime_projection: AgentRuntimeProjectionStore::default(),
            provider_catalog_projection: ProviderCatalogProjectionStore::default(),
            kernel_resource_changes: Default::default(),
            ui_surfaces: Default::default(),
            provider_run_projection: ProviderRunProjectionStore::default(),
            pending_agent_context_handoffs: Default::default(),
            provider_process_projection: ProviderProcessProjectionStore::default(),
            remote_relay_inventory_projection: RemoteRelayInventoryProjectionStore::default(),
            credential_enrollment_control:
                crate::runtime::credential_enrollment_control::CredentialEnrollmentControl::default(
                ),
            transport_health: TransportHealthStore::default(),
            workspace_coordinator: WorkspaceCoordinator::default(),
            terminal: TerminalStreamStore::new(),
            workflow_design_events: WorkflowDesignEventStore::default(),
            pending_structured_output_records:
                provider_output::StructuredOutputRecordStore::default(),
            pending_workflow_remote_prompt_dispatches: Vec::new(),
            execution_leases: BTreeMap::new(),
            leased_agents: leased_agent_table::LeasedAgentTable::default(),
            leased_projection_deliveries: BTreeMap::new(),
            execution_lease_callers: BTreeMap::new(),
            leased_agent_callers: BTreeMap::new(),
            completed_execution_lease_callers: BTreeMap::new(),
            completed_leased_agent_callers: BTreeMap::new(),
            pending_execution_lease_authorizations: BTreeMap::new(),
            pending_leased_agent_authorizations: BTreeMap::new(),
            completed_leased_agent_deletions: VecDeque::new(),
            completed_execution_lease_deletions: VecDeque::new(),
            #[cfg(test)]
            leased_runtime_projection_pauses: BTreeMap::new(),
            leased_agent_cleanup_phases: BTreeMap::new(),
            #[cfg(test)]
            leased_agent_cleanup_failures: BTreeMap::new(),
            #[cfg(test)]
            leased_agent_provider_cleanup_failures: BTreeMap::new(),
            leased_workflow_turns: BTreeMap::new(),
            leased_turns_waiting_for_capacity: VecDeque::new(),
            remote_git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore::default(),
            completed_git_turn_snapshots:
                crate::git_observer::CompletedGitTurnSnapshotStore::default(),
            slices: crate::slice::SliceStore::default(),
            next_execution_lease_number: 0,
            next_leased_agent_number: 0,
            turn_substitute_launch: None,
            started_at_ms: crate::session::unix_epoch_ms(),
            relay_client_state: Arc::new(tokio::sync::RwLock::new(
                RelayClientState::with_pinned_peer_public_keys(
                    DaemonConfig::relay_peer_public_key_entries(),
                ),
            )),
            slice_private_relay_connectors: Arc::default(),
            person_inbox_changes: Arc::new(crate::runtime::state::RuntimeChangeSignal::default()),
            config,
        };
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        app.app_control
            .lifecycle()
            .attach_event_config(app.config_projection.clone());
        app.durable_state
            .attach_workflow_history_authority(app.config_projection.clone());
        app.providers
            .set_agent_move_admission(app.agent_moves.clone());
        app.prompt_state_owner
            .set_agent_move_admission(app.agent_moves.clone());
        app.prompt_state_owner
            .set_agent_profile_admission(app.agents.clone());
        app.prompt_state_owner
            .set_room_setup(app.room_setup.clone());
        let restore_started = Instant::now();
        app.restore_durable_state()?;
        app.enroll_existing_local_state()?;
        app.restore_agent_move_backings()?;
        #[cfg(unix)]
        app.restore_handed_over_leases();
        if app.config.kernel_runtime_role == crate::config::KernelRuntimeRole::RemoteLeaseWorker
            && app
                .sessions
                .list_all_sessions()
                .iter()
                .any(|session| !app.sessions.is_ephemeral_session(session.id()))
        {
            return Err(DaemonError::KernelRuntimeRoleDenied {
                role: app.config.kernel_runtime_role.as_str(),
                operation: "startup.restored_session",
            });
        }
        let restored_publication_tunnel_count = {
            let sessions = app.sessions();
            let mut relay_state = app.relay_client_state.try_write().map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "restore workflow publication tunnels",
                    message: error.to_string(),
                }
            })?;
            crate::runtime::state::workflow_publication_endpoint_runtime::restore_durable_workflow_publication_tunnels(
                &mut relay_state,
                &sessions,
                crate::session::unix_epoch_ms(),
            )
        };
        crate::logging::info_with_fields(
            "daemon.startup",
            "durable state restored",
            serde_json::json!({
                "restore_ms": restore_started.elapsed().as_millis(),
                "bootstrap_elapsed_ms": bootstrap_started.elapsed().as_millis(),
                "restored_publication_tunnel_count": restored_publication_tunnel_count,
            }),
        );
        crate::logging::info_with_fields(
            "daemon.startup",
            "kernel runtime initialized",
            serde_json::json!({
                "bootstrap_ms": bootstrap_started.elapsed().as_millis(),
                "daemon_id": app.config.daemon_id.as_str(),
                "machine_id": app.config.host_machine_id.as_str(),
            }),
        );
        Ok(app)
    }

    pub(crate) fn provider_run_operation_lanes(&self) -> ProviderRunOperationLanes {
        self.providers.run_operation_lanes()
    }

    /// Spawn one-shot non-critical device cache warm-ups at daemon startup (e.g. camera discovery).
    pub fn warm_device_caches(&self) {
        self.device.warm_camera_discovery();
    }

    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    pub fn calls(&self) -> Arc<crate::calls::CallService> {
        Arc::clone(&self.calls)
    }

    pub fn voice(&self) -> &Arc<crate::voice::VoiceService> {
        &self.voice
    }

    pub fn duplex_sessions(&self) -> &Arc<crate::voice_capabilities::DuplexSessionManager> {
        &self.duplex_sessions
    }

    /// Starts the call voice engine (`Duplex` or automatic `Cascade` fallback)
    /// under the kernel's `CallService` and `DuplexSessionManager`.
    pub async fn start_call_voice(
        &self,
        mut config: crate::calls::DuplexCallConfig,
        invoker: Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
        cascade: crate::calls::CascadeCallParts,
        sink: Arc<dyn crate::calls::CallAudioSink>,
    ) -> Result<crate::calls::StartedCallVoice, DaemonError> {
        if config.vault.is_none() {
            config.vault = Some(self.config.user_config.credential_vault.clone());
        }
        self.calls
            .start_call_voice(
                Arc::clone(&self.duplex_sessions),
                config,
                invoker,
                cascade,
                sink,
            )
            .await
    }

    /// Starts a full-duplex live voice call engine under the kernel's `CallService`
    /// and `DuplexSessionManager` using the owner's configured Vault credentials.
    pub async fn start_duplex_call(
        &self,
        mut config: crate::calls::DuplexCallConfig,
        invoker: Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
        sink: Arc<dyn crate::calls::CallAudioSink>,
    ) -> Result<crate::calls::DuplexCallHandle, DaemonError> {
        if config.vault.is_none() {
            config.vault = Some(self.config.user_config.credential_vault.clone());
        }
        self.calls
            .start_duplex_call(Arc::clone(&self.duplex_sessions), config, invoker, sink)
            .await
    }

    pub(crate) fn set_runtime_mcp_port(&mut self, port: u16) {
        self.config.runtime_mcp_port = port;
    }

    pub(crate) fn slices(&self) -> crate::slice::SliceStore {
        self.slices.clone()
    }

    pub(crate) fn relay_client_state(&self) -> Arc<tokio::sync::RwLock<RelayClientState>> {
        Arc::clone(&self.relay_client_state)
    }

    pub(crate) fn connected_relays(&self) -> crate::transport::relay_client::ConnectedRelays {
        crate::transport::relay_client::ConnectedRelays {
            primary: Arc::clone(&self.relay_client_state),
            slice_private: Arc::clone(&self.slice_private_relay_connectors),
        }
    }

    pub(crate) fn credential_enrollment_control(
        &self,
    ) -> crate::runtime::credential_enrollment_control::CredentialEnrollmentControl {
        self.credential_enrollment_control.clone()
    }

    pub(crate) fn config_projection_store(&self) -> DaemonConfigProjectionStore {
        self.config_projection.clone()
    }

    pub(crate) fn session_state_store(&self) -> SessionStateStore {
        self.sessions.clone()
    }

    pub fn sessions(&self) -> SessionService {
        self.sessions.snapshot()
    }

    pub(crate) fn history_store(&self) -> SessionHistoryStore {
        self.history.clone()
    }

    pub(crate) fn operational_history_store(&self) -> OperationalHistoryStore {
        self.operational_history.clone()
    }

    pub(crate) fn durable_state_store(&self) -> DurableKernelStateStore {
        self.durable_state.clone()
    }

    pub(crate) fn provider_account_profiles(
        &self,
    ) -> &crate::account_profile::ProviderAccountProfileRegistry {
        &self.provider_account_profiles
    }

    pub(crate) fn app_control_service(&self) -> crate::runtime::app_control::AppControlService {
        self.app_control.clone()
    }

    pub(crate) fn managed_context_transfer_store(
        &self,
    ) -> crate::managed_context::transfer::ManagedContextTransferStore {
        self.managed_context_transfers.clone()
    }

    pub(crate) fn managed_context_outbound_operation_store(
        &self,
    ) -> crate::managed_context::outbound_service::ManagedContextOutboundOperationStore {
        self.managed_context_outbound.clone()
    }

    pub(crate) fn managed_kernel_registration(
        &self,
    ) -> Option<crate::managed_bootstrap::ConfirmedManagedKernelRegistration> {
        self.managed_kernel_registration.clone()
    }

    pub(crate) fn legacy_workflow_history_store(&self) -> LegacyWorkflowHistoryStore {
        self.legacy_workflow_history.clone()
    }

    pub(crate) fn provider_account_profile_registry(
        &self,
    ) -> crate::account_profile::ProviderAccountProfileRegistry {
        self.provider_account_profiles.clone()
    }

    pub(crate) fn metaagent_event_store(
        &self,
    ) -> crate::runtime::metaagent_event::MetaagentEventStore {
        self.metaagent_events.clone()
    }

    pub(crate) fn metaagent_trace_subscription_store(
        &self,
    ) -> crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore {
        self.metaagent_trace_subscriptions.clone()
    }

    pub(crate) fn session_state_projection_store(&self) -> SessionStateProjectionStore {
        self.session_projection.clone()
    }

    pub(crate) fn agent_runtime_projection_store(&self) -> AgentRuntimeProjectionStore {
        self.agent_runtime_projection.clone()
    }

    pub(crate) fn prompt_state_owner(&self) -> PromptStateOwner {
        self.prompt_state_owner.clone()
    }

    pub(crate) fn prompt_id_allocator(&self) -> crate::session::PromptIdAllocator {
        self.sessions.prompt_id_allocator()
    }

    pub(crate) fn sudo_window_projection(&self) -> crate::runtime::state::SudoWindowProjection {
        self.sudo_window_projection.clone()
    }

    pub(crate) fn update_session_projection(&self, mut session: RuntimeSession) {
        // The stored Room does not keep its agent list current; readers resolve a prompt's agent
        // from the published Room.
        session.set_agents(self.agents.get_session_agents(session.id()));
        session.project_room_interactions();
        session.set_sudo_windows(
            self.sudo_window_projection
                .windows_for_session(session.id()),
        );
        session.set_room_setup(self.room_setup.state(session.id()));
        self.prompt_state_owner.project_into_session(&mut session);
        self.agent_runtime_projection.update_session(&session);
        self.session_projection.update(session);
    }

    pub(crate) fn provider_process_tracking_store(&self) -> ProviderProcessTrackingStore {
        self.provider_process_tracking.clone()
    }

    pub(crate) fn provider_launch_failure_retry_store(&self) -> ProviderLaunchFailureRetryStore {
        self.provider_launch_failure_retries.clone()
    }

    pub(crate) fn external_provider_session_index_store(
        &self,
    ) -> ExternalProviderSessionIndexStore {
        self.external_provider_sessions.clone()
    }

    pub(crate) fn attached_provider_transcript_cursor_store(
        &self,
    ) -> AttachedProviderTranscriptCursorStore {
        self.attached_provider_transcript_cursors.clone()
    }

    pub(crate) fn provider_catalog_projection_store(&self) -> ProviderCatalogProjectionStore {
        self.provider_catalog_projection.clone()
    }

    pub(crate) fn kernel_resource_changes(
        &self,
    ) -> crate::transport::kernel_resource_feed::KernelResourceChanges {
        self.kernel_resource_changes.clone()
    }

    pub(crate) fn ui_surfaces(&self) -> crate::runtime::ui_surface::UiSurfaces {
        self.ui_surfaces.clone()
    }

    pub(crate) fn remote_relay_inventory_projection_store(
        &self,
    ) -> RemoteRelayInventoryProjectionStore {
        self.remote_relay_inventory_projection.clone()
    }

    pub(crate) fn update_provider_catalog_projection(&self, catalog: OpenCodeProviderCatalog) {
        self.provider_catalog_projection.update(catalog);
    }

    pub(crate) fn invalidate_provider_catalog_projection(&self) {
        self.provider_catalog_projection.invalidate();
    }

    pub(crate) fn provider_run_projection_store(&self) -> ProviderRunProjectionStore {
        self.provider_run_projection.clone()
    }

    pub(crate) fn pending_agent_context_handoff_store(
        &self,
    ) -> crate::runtime::state::PendingAgentContextHandoffStore {
        self.pending_agent_context_handoffs.clone()
    }

    pub(crate) fn provider_process_projection_store(&self) -> ProviderProcessProjectionStore {
        self.provider_process_projection.clone()
    }

    pub(crate) fn transport_health_store(&self) -> TransportHealthStore {
        self.transport_health.clone()
    }

    pub(crate) fn prompt_activity_store(&self) -> PromptActivityStore {
        self.prompt_activity.clone()
    }

    pub(crate) fn active_turn_store(&self) -> ActiveTurnStore {
        self.active_turns.clone()
    }

    pub(crate) fn completed_git_turn_snapshot_store(
        &self,
    ) -> crate::git_observer::CompletedGitTurnSnapshotStore {
        self.completed_git_turn_snapshots.clone()
    }

    pub(crate) fn prompt_workspace_claim_store(&self) -> PromptWorkspaceClaimStore {
        self.prompt_workspace_claims.clone()
    }

    pub(crate) fn structured_output_record_store(
        &self,
    ) -> provider_output::StructuredOutputRecordStore {
        self.pending_structured_output_records.clone()
    }

    pub(crate) fn workspace_coordinator(&self) -> WorkspaceCoordinator {
        self.workspace_coordinator.clone()
    }

    pub(crate) fn update_provider_run_projection(&self, run: RuntimeProviderRun) {
        self.provider_run_projection.update(run);
        self.provider_process_projection.invalidate();
    }

    pub(crate) fn mark_leased_provider_run(&self, provider_run_id: &str) {
        self.provider_run_projection
            .mark_leased_provider_run(provider_run_id);
    }

    pub(crate) fn update_remote_provider_run_projection(
        &self,
        run: RuntimeProviderRun,
    ) -> RuntimeProviderRun {
        let run = self.provider_run_projection.update_remote_snapshot(run);
        self.provider_process_projection.invalidate();
        run
    }

    pub(crate) fn update_provider_process_projection(&self, processes: Vec<ProviderProcessInfo>) {
        self.provider_process_projection.update_list(processes);
    }

    pub fn sessions_mut(&self) -> crate::runtime::checked_lock::HeldWriteGuard<'_, SessionService> {
        self.sessions.write()
    }

    pub fn agents(&self) -> &AgentServiceStore {
        &self.agents
    }

    pub fn agents_mut(&self) -> std::sync::MutexGuard<'_, AgentService> {
        self.agents.write()
    }

    pub fn attachments(&self) -> &AttachmentServiceStore {
        &self.attachments
    }

    pub fn attachments_mut(&self) -> std::sync::MutexGuard<'_, AttachmentService> {
        self.attachments.write()
    }

    pub fn providers(&self) -> &ProviderProcessServiceStore {
        &self.providers
    }

    pub fn providers_mut(
        &self,
    ) -> crate::runtime::checked_lock::CheckedMutexGuard<'_, ProviderProcessService> {
        self.providers.write()
    }

    pub fn terminal(&self) -> &TerminalStreamStore {
        &self.terminal
    }

    pub(crate) fn terminal_health_store(&self) -> TerminalStreamHealthStore {
        self.terminal.health_store()
    }

    pub(crate) fn terminal_stream_store(&self) -> TerminalStreamStore {
        self.terminal.clone()
    }

    pub(crate) fn workflow_design_event_store(&self) -> WorkflowDesignEventStore {
        self.workflow_design_events.clone()
    }

    #[cfg(test)]
    pub(crate) fn terminal_mut(&mut self) -> &TerminalStreamStore {
        &self.terminal
    }

    pub fn pty(&self) -> &PtyManager {
        &self.pty
    }

    pub(crate) fn room_terminals(&self) -> crate::room_terminal::RoomTerminalService {
        self.room_terminals.clone()
    }

    pub(crate) fn pty_output_signal(&self) -> PtyOutputSignal {
        self.pty.output_signal()
    }

    pub(crate) fn pty_mut(&mut self) -> &mut PtyManager {
        &mut self.pty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::CreateAgentRequest;
    use crate::provider::LaunchProviderRequest;
    use crate::test_support::{TestTempDir, TestWorktree};

    #[test]
    fn durable_restore_keeps_sessions_bound_to_their_kernel_id() {
        let worktree = TestWorktree::new("shared-kernel-state");
        let state_dir = TestTempDir::new("shared-kernel-state");
        let state_path = state_dir.join("state.db");
        let mut config_a = DaemonConfig::for_tests();
        config_a.daemon_id = "kernel-a".to_string();
        config_a.user_config.state.path = Some(state_path.display().to_string());
        let session_id = {
            let mut app = DaemonApp::bootstrap(config_a.clone()).expect("kernel a should boot");
            let (session, _) = app
                .create_session(worktree.session_request())
                .expect("session should create");
            session.id().to_string()
        };

        let mut config_b = DaemonConfig::for_tests();
        config_b.daemon_id = "kernel-b".to_string();
        config_b.user_config.state.path = Some(state_path.display().to_string());
        config_b.user_config_path = config_a.user_config_path.clone();
        let app_b = DaemonApp::bootstrap(config_b).expect("kernel b should boot");
        assert!(app_b.sessions().list_sessions().is_empty());
        drop(app_b);

        let app_a = DaemonApp::bootstrap(config_a).expect("kernel a should reboot");
        assert!(app_a.sessions().get_session(&session_id).is_ok());
    }

    #[test]
    fn durable_restore_ignores_orphan_ephemeral_prompt_state() {
        let state_dir = TestTempDir::new("orphan-ephemeral-prompt-state");
        let state_path = state_dir.join("state.db");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_path.display().to_string());
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            app.durable_state_store()
                .append_event(
                    crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
                    Some("missing-worker-session".to_string()),
                    serde_json::json!({
                        "session_id": "missing-worker-session",
                        "agent_id": "missing-worker-agent",
                        "active_prompt": null,
                        "queued_prompts": [],
                    }),
                )
                .expect("orphan prompt event should persist");
        }

        let restored = DaemonApp::bootstrap(config)
            .expect("orphan ephemeral prompt state must not prevent restart");
        assert!(restored.sessions().list_sessions().is_empty());
    }

    #[test]
    fn durable_restore_keeps_slices_bound_to_their_owner_kernel_id() {
        let state_dir = TestTempDir::new("shared-slice-state");
        let state_path = state_dir.join("state.db");
        let mut config_a = DaemonConfig::for_tests();
        config_a.daemon_id = "kernel-a".to_string();
        config_a.user_config.state.path = Some(state_path.display().to_string());
        let slice_id = {
            let app = DaemonApp::bootstrap(config_a.clone()).expect("kernel a should boot");
            let slice = app
                .slices()
                .create(
                    &app.config().daemon_id,
                    &app.config().host_machine_id,
                    crate::slice::CreateSliceInput {
                        source_slice_ref: None,
                        name: "linux-dev".to_string(),
                        backend: crate::slice::SliceBackendKind::LocalDocker,
                        os: "linux".to_string(),
                        display_mode: crate::slice::SliceDisplayMode::Headed,
                        display_backend: Default::default(),
                        workspace_id: None,
                        worktree_id: None,
                        workspace_mount: Some("/repo".to_string()),
                        development: None,
                        worker_kernel_ref: None,
                        display_url: Some("http://127.0.0.1:6080".to_string()),
                        provider_auth: Vec::new(),
                        from_saved_state: None,
                        now_ms: 42,
                    },
                )
                .expect("slice should create");
            app.durable_state_store()
                .append_event(
                    "slice.created",
                    Some(slice.id.clone()),
                    serde_json::json!({ "slice": &slice }),
                )
                .expect("slice event should persist");
            slice.id
        };

        let mut config_b = DaemonConfig::for_tests();
        config_b.daemon_id = "kernel-b".to_string();
        config_b.user_config.state.path = Some(state_path.display().to_string());
        config_b.user_config_path = config_a.user_config_path.clone();
        let app_b = DaemonApp::bootstrap(config_b).expect("kernel b should boot");
        assert!(app_b.slices().list().is_empty());
        drop(app_b);

        let app_a = DaemonApp::bootstrap(config_a).expect("kernel a should reboot");
        assert_eq!(
            app_a
                .slices()
                .resolve("linux-dev")
                .expect("slice should restore")
                .id,
            slice_id
        );
    }

    #[test]
    fn daemon_restart_restores_sessions_after_shutdown_cleanup() {
        let worktree = TestWorktree::new("restart-preserves-sessions");
        let state_dir = TestTempDir::new("restart-preserves-sessions");
        let state_path = state_dir.join("state.db");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_path.display().to_string());

        let session_id = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            let (session, _) = app
                .create_session(worktree.session_request())
                .expect("session should create");
            app.shutdown_cleanup()
                .expect("shutdown should clean runtime without ending session");
            session.id().to_string()
        };

        let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
        let restored = app
            .sessions()
            .get_session(&session_id)
            .expect("session should restore after daemon restart");
        assert_ne!(restored.status(), crate::session::SessionStatus::Ended);
        assert!(
            app.agents().get_session_agents(&session_id).len() == 1,
            "default agent should restore for preserved session"
        );
    }

    #[test]
    fn durable_restore_ignores_newer_snapshot_from_other_kernel_owner() {
        let first_worktree = TestWorktree::new("shared-kernel-snapshot-owner-a");
        let second_worktree = TestWorktree::new("shared-kernel-snapshot-owner-b");
        let state_dir = TestTempDir::new("shared-kernel-snapshot-owner");
        let state_path = state_dir.join("state.db");
        let mut config_a = DaemonConfig::for_tests();
        config_a.daemon_id = "kernel-a".to_string();
        config_a.user_config.state.path = Some(state_path.display().to_string());
        let session_id = {
            let mut app = DaemonApp::bootstrap(config_a.clone()).expect("kernel a should boot");
            let (session, _) = app
                .create_session(first_worktree.session_request())
                .expect("session should create");
            session.id().to_string()
        };

        let mut config_b = DaemonConfig::for_tests();
        config_b.daemon_id = "kernel-b".to_string();
        config_b.user_config.state.path = Some(state_path.display().to_string());
        config_b.user_config_path = config_a.user_config_path.clone();
        {
            let mut app = DaemonApp::bootstrap(config_b).expect("kernel b should boot");
            app.create_session(second_worktree.session_request())
                .expect("kernel b session should create");
            app.save_durable_state_snapshot()
                .expect("kernel b should write latest snapshot");
        }

        let app = DaemonApp::bootstrap(config_a).expect("kernel a should reboot");
        let restored = app
            .sessions()
            .get_session(&session_id)
            .expect("kernel a session should restore from event log");
        assert_eq!(restored.host_daemon_id(), "kernel-a");
    }

    #[test]
    fn durable_restore_republishes_agent_runtime_profile_to_session_projection() {
        let worktree = TestWorktree::new("restart-agent-projection");
        let state_dir = TestTempDir::new("restart-agent-projection");
        let state_path = state_dir.join("state.db");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_path.display().to_string());

        let session_id = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            let (session, agent) = app
                .create_session(worktree.session_request())
                .expect("session should create");
            app.launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider should launch and persist runtime profile");
            session.id().to_string()
        };

        let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
        let projected = app
            .session_projection
            .get(&session_id)
            .expect("session projection should restore");
        let projected_agent = projected
            .agents()
            .first()
            .expect("projected session should include restored agent");

        assert_eq!(projected_agent.provider(), "claude-code");
        assert_eq!(projected_agent.model(), Some("sonnet"));
    }

    #[test]
    fn durable_restore_preserves_metaagent_event_inbox_state() {
        let worktree = TestWorktree::new("restart-metaagent-events");
        let state_dir = TestTempDir::new("restart-metaagent-events");
        let state_path = state_dir.join("state.db");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_path.display().to_string());

        let (metaagent_id, event_id, subscription_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            let (session, _default_agent) = app
                .create_session(worktree.session_request())
                .expect("session should create");
            let worker = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("worker"))
                .expect("worker should spawn");
            let metaagent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("meta"))
                .expect("metaagent should spawn");
            let metaagent = app
                .agents_mut()
                .activate_agent_meta_mode(metaagent.id(), None)
                .expect("agent should enter meta mode");
            let event = app.metaagent_event_store().record(
                crate::runtime::metaagent_event::NewMetaagentEvent {
                    session_id: session.id().to_string(),
                    metaagent_id: metaagent.id().to_string(),
                    owner_user_id: metaagent.owner_user_id().to_string(),
                    kind: "agent.turn.completed".to_string(),
                    source_agent_id: Some(worker.id().to_string()),
                    title: "Worker completed".to_string(),
                    summary: "Worker completed a turn".to_string(),
                    detail: serde_json::json!({ "turn_id": "turn-1" }),
                    injected_prompt_id: Some("prompt-1".to_string()),
                },
            );
            app.durable_state_store()
                .append_event(
                    "metaagent.event.recorded",
                    Some(event.event_id.clone()),
                    serde_json::json!({ "record": &event }),
                )
                .expect("recorded event should persist");
            let read_event = app
                .metaagent_event_store()
                .read(metaagent.id(), &event.event_id)
                .expect("event should read");
            app.durable_state_store()
                .append_event(
                    "metaagent.event.read",
                    Some(read_event.event_id.clone()),
                    serde_json::json!({ "record": &read_event }),
                )
                .expect("read event should persist");
            let acked_event = app
                .metaagent_event_store()
                .ack(metaagent.id(), &[event.event_id.clone()], None)
                .into_iter()
                .next()
                .expect("event should ack");
            app.durable_state_store()
                .append_event(
                    "metaagent.event.acked",
                    Some(acked_event.event_id.clone()),
                    serde_json::json!({ "record": &acked_event }),
                )
                .expect("acked event should persist");
            let subscription = app.metaagent_event_store().subscribe(
                metaagent.id(),
                "workflow.output.final".to_string(),
                None,
            );
            app.durable_state_store()
                .append_event(
                    "metaagent.subscription.created",
                    Some(subscription.subscription_id.clone()),
                    serde_json::json!({ "subscription": &subscription }),
                )
                .expect("subscription should persist");
            (
                metaagent.id().to_string(),
                event.event_id,
                subscription.subscription_id,
            )
        };

        let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
        let restored_events =
            app.metaagent_event_store()
                .list(&metaagent_id, Some("agent.turn.completed"), None, 10);
        assert_eq!(restored_events.len(), 1);
        let restored_event = &restored_events[0];
        assert_eq!(restored_event.event_id, event_id);
        assert!(
            restored_event.read_at_ms.is_some(),
            "read state should survive restart: {restored_event:?}"
        );
        assert!(
            restored_event.ack_at_ms.is_some(),
            "ack state should survive restart: {restored_event:?}"
        );
        assert_eq!(
            restored_event.injected_prompt_id.as_deref(),
            Some("prompt-1")
        );
        assert_eq!(
            app.metaagent_event_store()
                .list(&metaagent_id, None, Some("unacked"), 10)
                .len(),
            0
        );
        let subscriptions = app
            .metaagent_event_store()
            .list_subscriptions(&metaagent_id);
        assert!(subscriptions.iter().any(|subscription| {
            subscription.subscription_id == subscription_id
                && subscription.kind == "workflow.output.final"
        }));
    }
}

#[cfg(test)]
mod project_environment_managed_tests;
