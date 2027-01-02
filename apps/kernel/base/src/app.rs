// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

pub mod attachment_artifacts;
pub mod config_runtime;
pub mod durable_runtime_state;
pub mod state_check;
pub use state_check::check_state;
pub mod external_provider_session_discovery;
#[cfg(test)]
mod restored_agent_names_tests;
#[cfg(test)]
mod room_environment_durability_tests;
pub use external_provider_session_discovery::find_external_provider_prompt_recovery_match;
pub mod agent_move_backing;
#[cfg(unix)]
pub mod lease_handover;
pub mod leased_agent_table;
#[cfg(unix)]
pub use lease_handover::LeaseHandover;
#[cfg(all(any(test, feature = "test-support"), unix))]
pub use lease_handover::ANSWER_MAY_BE_MISSING;
pub mod external_provider_sessions;
pub mod history_access;
pub mod history_event_context;
pub mod kernel_agent;
pub mod kernel_api_facade;
pub mod kernel_session;
pub mod legacy_workflow_history;
pub mod prompt_activity;
pub mod prompt_lifecycle;
pub mod prompt_state_owner;
pub mod provider_account_authority;
pub mod provider_activation;
pub mod provider_focus;
pub mod provider_launch_failure_retry;
pub mod provider_launch_policy;
pub mod provider_launch_request;
pub use provider_launch_request::{chosen_workspace, handed_over_credentials};
pub mod provider_liveness;
pub mod provider_output;
pub mod provider_output_claude_native;
pub mod provider_output_fanout;
pub mod provider_output_prompt_settlement;
pub mod provider_output_resume;
pub use provider_output_resume::delivery_without_session;
#[cfg(any(test, feature = "test-support"))]
pub use provider_output_resume::persist_resolved_resume_state;
pub mod provider_output_trace;
pub mod provider_processes;
pub mod provider_prompt_launch;
pub use crate::boundary_types::PromptProviderRun;
pub mod provider_run_read;
pub mod provider_runtime;
pub mod provider_tool_close;
pub mod provider_tracking;
pub use crate::boundary_types::RelayRegistrationSource;
pub mod remote_agent_binding;
pub use remote_agent_binding::{strip_worker_lease_credentials, RemoteAgentSpawnPlan};
pub mod remote_kernel_selection;
pub mod remote_lease;
pub mod remote_workspace_live_sync_fanout;
pub mod session_runtime;
pub mod terminal_fanout;
pub mod terminal_input;
pub mod turn_substitute;
pub mod upper_services;
pub mod workflow_design_events;
pub mod workflow_output_follow_up;
pub mod workflow_runtime;
pub mod workflow_workspace_claims;

pub use attachment_artifacts::{attachment_artifact_root, attachment_artifact_roots};
pub use external_provider_session_discovery::{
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
pub use external_provider_sessions::{
    AttachedProviderTranscriptCursorKey, AttachedProviderTranscriptCursorStore,
    ExternalProviderSessionAttachmentRef, ExternalProviderSessionIndexStore,
};
pub use history_event_context::{HistoryEventContextOverrides, HistoryEventContextResolver};
pub use prompt_activity::{
    last_non_empty_output_line, ActivePromptState, ActiveTurnPhase, ActiveTurnState,
    ActiveTurnStore, PromptActivityStore, PromptWorkspaceClaimStore,
};
pub use prompt_lifecycle::{
    serialize_remote_prompt_attachments, KernelPreparedPromptSubmission, KernelPromptAbortDispatch,
    KernelPromptCancellation, KernelPromptDispatch, KernelPromptSubmission,
    KernelQueuedPromptCancellation, KernelQueuedPromptSteer, KernelQueuedPromptUpdate,
    KernelRemotePromptDispatch, KernelRemotePromptDispatchIntent,
};
pub use provider_output_claude_native::clear_claude_context_delivery_for_settled_prompt;
#[cfg(any(test, feature = "test-support"))]
pub use provider_output_claude_native::startup_test_helpers::{
    startup_readiness_run, StartupTrustBridge,
};
pub use provider_output_claude_native::{
    claude_headless_owner_decision_pending, claude_headless_prompt_queued_behind_running_turn,
    claude_headless_prompt_written, claude_headless_stuck_screen_line,
    claude_native_pending_prompt_cancel_input, claude_native_recent_terminal_failure,
    claude_native_trust_dialog_update, claude_native_trust_interaction_id,
    claude_native_trust_keys, claude_permission_title, claude_workspace_trust_declined,
    fence_cancelled_claude_turn, format_claude_permission_message,
    write_claude_hook_context_response, ClaudeNativeDispatchAttempt, ClaudeNativeProcessOutcome,
    ClaudeTrustDialog, ClaudeTrustKeys, NativeContextRequest, NativePromptHandoffPolicy,
    CLAUDE_NATIVE_CONTEXT_REJECTION_MESSAGE,
};
#[cfg(any(test, feature = "test-support"))]
pub use provider_output_claude_native::{
    finish_claude_workspace_trust_resolution, write_claude_hook_context_rejection,
    write_claude_permission_payload, ProviderOutputClaudeNativeBridge,
};
pub use provider_tool_close::{
    background_calls, ended_background_call_ids, ended_background_provider_tool_rows,
    ended_open_provider_tool_rows, interrupted_foreground_provider_tool_rows, is_work_of_a_turn,
    live_running_background_calls, running_background_calls, BackgroundCalls, EndedProviderToolRow,
    ProviderToolEnding, RunningBackgroundCall, FOREGROUND_COMMAND_RESTART_REASON,
    JOB_ROW_KEY_PREFIX,
};
pub use provider_tracking::{
    ProviderCatalogCacheStore, ProviderProcessTrackingStore, TrackedProviderProcess,
};
pub use workflow_design_events::WorkflowDesignEventStore;

use crate::agent::{AgentService, AgentServiceStore};
use crate::attachment::{AttachmentService, AttachmentServiceStore};
use crate::config::DaemonConfig;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::execution_lease::{ExecutionLease, LeasedWorkflowTurnBinding};
use crate::history::{OperationalHistoryStore, SessionHistoryStore};
#[cfg(any(test, feature = "test-support"))]
use crate::provider::OpenCodeProviderCatalog;
use crate::provider::{
    ProviderProcessInfo, ProviderProcessService, ProviderProcessServiceStore,
    ProviderRunOperationLanes, RuntimeProviderRun,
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
pub use kernel_agent::KernelAgentService;
#[cfg(any(test, feature = "test-support"))]
pub use kernel_agent::BEFORE_QUEUE_COMMIT;
#[cfg(any(test, feature = "test-support"))]
pub use kernel_session::settle_remote_spawn_failure;
pub use kernel_session::{KernelSessionReadService, KernelSessionService};
pub use legacy_workflow_history::LegacyWorkflowHistoryStore;
pub use prompt_lifecycle::{ProviderPromptDispatcher, RemoteWorkflowTurnContextResolver};
pub use provider_activation::StartedProviderLaunch;
pub use provider_launch_failure_retry::{
    ProviderLaunchFailureRetry, ProviderLaunchFailureRetryScheduleOutcome,
    ProviderLaunchFailureRetryStore,
};
pub use provider_launch_policy::{
    apply_metaagent_launch_policy, default_provider_env_remove,
    failed_provider_resume_state_replacement,
    failed_provider_resume_state_replacement_from_message, generate_runtime_mcp_auth_token,
    granted_mcp_servers_for_agent_launch, is_opencode_compaction_poison_failure,
    resolve_mcp_credentials_for_launch, sanitize_resume_state_for_launch,
    workspace_live_sync_protected_roots,
};
pub use provider_liveness::ProviderRunExitSessionSummary;
pub use provider_processes::{
    stop_processes_left_by_dead_kernels, ProviderLaunchProcessRuntime, ProviderProcessReapSummary,
    ProviderProcessTracker,
};
pub use provider_run_read::ProviderRunReadService;
pub use remote_lease::{
    DrainedLeasedProjection, HeldTurnRecovery, LeaseCallerBinding, PreparedLeasedProviderRun,
    RemoteCompletionHarvest, RemoteLeaseRuntime, TURN_REPEAT_PREFIX,
};
#[cfg(any(test, feature = "test-support"))]
pub use remote_lease::{
    LeasedAgentCleanupPhase, ProviderCleanupFailurePoint, REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS,
};

pub struct DaemonApp {
    pub config: DaemonConfig,
    started_at_ms: u64,
    relay_peer_port: Arc<dyn crate::transport::relay_ports::RelayPeerPort>,
    relay_peer_client_port: Arc<dyn crate::transport::relay_ports::RelayPeerClientPort>,
    pub agents: AgentServiceStore,
    pub attachments: AttachmentServiceStore,
    pub pty: PtyManager,
    /// Shared with the runtime state; held here so lease teardown, which
    /// runs on the app alone, can end a leased Room's terminals.
    room_terminals: crate::room_terminal::RoomTerminalService,
    pub providers: ProviderProcessServiceStore,
    pub provider_catalog_cache: ProviderCatalogCacheStore,
    pub provider_process_tracking: ProviderProcessTrackingStore,
    provider_launch_failure_retries: ProviderLaunchFailureRetryStore,
    external_provider_sessions: ExternalProviderSessionIndexStore,
    attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore,
    pub active_turns: ActiveTurnStore,
    pub prompt_activity: PromptActivityStore,
    pub runtime_tool_call_activity: crate::boundary_stores::RuntimeToolCallActivity,
    // MP-08 / MP-10 / MP-11: one authority across independently built runtime actors.
    kernel_browser_host_slot: Arc<dyn std::any::Any + Send + Sync>,
    calls_slot: Arc<dyn std::any::Any + Send + Sync>,
    pub call_agent_flags: crate::app::upper_services::CallAgentFlagsFn,
    pub dictation: Arc<crate::dictation::DictationService>,
    device_slot: Arc<dyn std::any::Any + Send + Sync>,
    voice_slot: Arc<dyn std::any::Any + Send + Sync>,
    pub voice_replies: Arc<crate::device_shared::voice_replies::ReplyListeners>,
    pub private_assessment_dispatch:
        Option<Arc<dyn crate::boundary_stores::PrivateAssessmentDispatcher>>,
    prompt_workspace_claims: PromptWorkspaceClaimStore,
    pub prompt_state_owner: PromptStateOwner,
    pub sessions: SessionStateStore,
    history: SessionHistoryStore,
    operational_history: OperationalHistoryStore,
    pub durable_state: DurableKernelStateStore,
    pub person_inbox_changes: Arc<crate::boundary_stores::RuntimeChangeSignal>,
    app_control: Arc<dyn upper_services::AppControlPort>,
    pub worker_prompt_receipts:
        crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptStore,
    worker_steer_receipts: crate::durable_state::worker_steer_receipts::WorkerSteerReceiptStore,
    pub agent_moves: crate::agent_move::AgentMoveStore,
    pub room_setup: crate::session::RoomSetupStore,
    managed_context_transfers: crate::managed_context::transfer::ManagedContextTransferStore,
    managed_context_outbound:
        crate::managed_context::outbound_service::ManagedContextOutboundOperationStore,
    pub managed_kernel_registration:
        Option<crate::managed_bootstrap::ConfirmedManagedKernelRegistration>,
    legacy_workflow_history: LegacyWorkflowHistoryStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    metaagent_events: crate::runtime::metaagent_event::MetaagentEventStore,
    metaagent_trace_subscriptions: crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
    config_projection: DaemonConfigProjectionStore,
    session_projection: SessionStateProjectionStore,
    sudo_window_projection: crate::boundary_stores::SudoWindowProjection,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    pub provider_catalog_projection: ProviderCatalogProjectionStore,
    kernel_resource_changes: crate::boundary_stores::KernelResourceChanges,
    ui_surfaces: crate::runtime::ui_surface::UiSurfaces,
    pub provider_run_projection: ProviderRunProjectionStore,
    pending_agent_context_handoffs_slot: Arc<dyn std::any::Any + Send + Sync>,
    provider_process_projection: ProviderProcessProjectionStore,
    remote_relay_inventory_projection: RemoteRelayInventoryProjectionStore,
    credential_enrollment_control: crate::boundary_stores::CredentialEnrollmentControl,
    transport_health: TransportHealthStore,
    workspace_coordinator: WorkspaceCoordinator,
    terminal: TerminalStreamStore,
    workflow_design_events: WorkflowDesignEventStore,
    pending_structured_output_records: provider_output::StructuredOutputRecordStore,
    pending_workflow_remote_prompt_dispatches: Vec<KernelRemotePromptDispatch>,
    pub execution_leases: BTreeMap<String, ExecutionLease>,
    pub leased_agents: leased_agent_table::LeasedAgentTable,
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
    #[cfg(any(test, feature = "test-support"))]
    leased_runtime_projection_pauses: BTreeMap<String, std::sync::Weak<()>>,
    leased_agent_cleanup_phases: BTreeMap<String, remote_lease::LeasedAgentCleanupPhase>,
    #[cfg(any(test, feature = "test-support"))]
    leased_agent_cleanup_failures: BTreeMap<String, remote_lease::LeasedAgentCleanupPhase>,
    #[cfg(any(test, feature = "test-support"))]
    leased_agent_provider_cleanup_failures:
        BTreeMap<String, remote_lease::ProviderCleanupFailurePoint>,
    /// Workflow bindings are keyed by backing/home prompt, not provider run.
    /// A provider run can have one active turn plus queued turns, each with a
    /// different workflow context and capability snapshot.
    leased_workflow_turns: BTreeMap<String, LeasedWorkflowTurnBinding>,
    leased_queued_steers: BTreeMap<String, Vec<crate::execution_lease::QueuedLeasedPromptSteer>>,
    leased_turns_waiting_for_capacity: VecDeque<remote_lease::LeasedTurnWaitingForCapacity>,
    pub remote_git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore,
    completed_git_turn_snapshots: crate::git_observer::CompletedGitTurnSnapshotStore,
    slices: crate::slice::SliceStore,
    pub next_execution_lease_number: u64,
    next_leased_agent_number: u64,
    turn_substitute_launch: Option<turn_substitute::TurnSubstituteLaunch>,
}

impl DaemonApp {
    pub fn bootstrap(config: DaemonConfig) -> Result<Self, DaemonError> {
        // Bootstrap also resolves ambient provider homes and writes their files.
        // Keep those test reads/writes inside the fixture environment boundary.
        #[cfg(any(test, feature = "test-support"))]
        let _environment = crate::env_lock::lock();
        let bootstrap_started = Instant::now();
        let validate_started = Instant::now();
        config.validate()?;
        crate::runtime::process_resources::configure(config.user_config.kernel.resource_protection);
        crate::provider::state_confinement::configure(&config)?;
        if config.user_config.credential_vault.backend
            == crate::config::CredentialVaultBackend::CharioxEncrypted
        {
            match crate::secret::restore_transferred_vault_unlock(
                &config.user_config.credential_vault.path,
                &config.daemon_id,
                &config.relay_private_key,
            ) {
                Ok(_) => {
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
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "credential_vault",
                        "Transferred Chariox vault key could not be read at startup; vault remains locked and the file was left untouched",
                        serde_json::json!({
                            "path": config.user_config.credential_vault.path,
                            "reason": error.to_string(),
                        }),
                    );
                }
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
        let operational_history = OperationalHistoryStore::open_with_read_delay(
            config.operational_history_path(),
            config.operational_history_read_delay_ms,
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
            crate::agent_move::AgentMoveStore::open(managed_context_root.join("agent-moves"));
        if agent_moves.has_unidentified_damage() {
            let prior = crate::app::remote_lease::load_pre_boot_remote_agent_keys(&durable_state)
                .map_err(|_| ());
            agent_moves.note_pre_boot_remote_agents(prior);
        }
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
        let allow_isolated_transfer_recovery = config.kernel_runtime_role
            != crate::config::KernelRuntimeRole::RemoteLeaseWorker
            && managed_context_launch_recovery.is_none();
        let managed_context_transfers =
            crate::managed_context::transfer::ManagedContextTransferStore::open_for_startup(
                managed_context_root.join("managed-context-transfers"),
                managed_context_launch_recovery.as_ref(),
                allow_isolated_transfer_recovery,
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
            crate::managed_context::outbound_service::ManagedContextOutboundOperationStore::open_for_startup(
                managed_context_root.join("managed-context-outbound"),
            );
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
        if let Err(error) = provider_account_profiles.finish_pending_account_removals(&config) {
            tracing::warn!(%error, "A removed account still needs local cleanup");
        }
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

        let dictation = crate::dictation::DictationService::new(
            config.private_runtime_state_root().join("dictation"),
        );
        let voice_replies =
            Arc::new(crate::device_shared::voice_replies::ReplyListeners::default());
        let config_projection = DaemonConfigProjectionStore::new(config.clone());
        let upper_bundle = upper_services::build_upper_app_bundle(
            &config,
            &durable_state,
            &config_projection,
            &dictation,
            &voice_replies,
        )?;
        let restore_workflow_publication_tunnels =
            upper_bundle.restore_workflow_publication_tunnels;
        let mut app = Self {
            agents: AgentServiceStore::new(
                AgentService::new()
                    .with_move_recovery(&agent_moves)
                    .with_durable_state(durable_state.clone()),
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
            runtime_tool_call_activity: crate::boundary_stores::RuntimeToolCallActivity::default(),
            kernel_browser_host_slot: upper_bundle.kernel_browser_host,
            calls_slot: upper_bundle.calls_service,
            call_agent_flags: upper_bundle.call_agent_flags,
            dictation,
            device_slot: upper_bundle.device_services,
            voice_slot: upper_bundle.voice_service,
            voice_replies,
            private_assessment_dispatch: None,
            prompt_workspace_claims: PromptWorkspaceClaimStore::default(),
            prompt_state_owner: PromptStateOwner::default(),
            sessions: SessionStateStore::new(
                SessionService::new(&config).with_durability(durable_state.clone()),
            ),
            history,
            operational_history,
            app_control: upper_bundle.app_control,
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
            config_projection,
            session_projection: SessionStateProjectionStore::default(),
            sudo_window_projection: Default::default(),
            agent_runtime_projection: AgentRuntimeProjectionStore::default(),
            provider_catalog_projection: ProviderCatalogProjectionStore::default(),
            kernel_resource_changes: Default::default(),
            ui_surfaces: Default::default(),
            provider_run_projection: ProviderRunProjectionStore::default(),
            pending_agent_context_handoffs_slot: upper_bundle.pending_agent_context_handoffs,
            provider_process_projection: ProviderProcessProjectionStore::default(),
            remote_relay_inventory_projection: RemoteRelayInventoryProjectionStore::default(),
            credential_enrollment_control:
                crate::boundary_stores::CredentialEnrollmentControl::default(),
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
            #[cfg(any(test, feature = "test-support"))]
            leased_runtime_projection_pauses: BTreeMap::new(),
            leased_agent_cleanup_phases: BTreeMap::new(),
            #[cfg(any(test, feature = "test-support"))]
            leased_agent_cleanup_failures: BTreeMap::new(),
            #[cfg(any(test, feature = "test-support"))]
            leased_agent_provider_cleanup_failures: BTreeMap::new(),
            leased_workflow_turns: BTreeMap::new(),
            leased_queued_steers: BTreeMap::new(),
            leased_turns_waiting_for_capacity: VecDeque::new(),
            remote_git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore::default(),
            completed_git_turn_snapshots:
                crate::git_observer::CompletedGitTurnSnapshotStore::default(),
            slices: crate::slice::SliceStore::default(),
            next_execution_lease_number: 0,
            next_leased_agent_number: 0,
            turn_substitute_launch: None,
            started_at_ms: crate::session::unix_epoch_ms(),
            relay_peer_port: upper_bundle.relay_peer_port,
            relay_peer_client_port: upper_bundle.relay_peer_client_port,
            person_inbox_changes: Arc::new(crate::boundary_stores::RuntimeChangeSignal::default()),
            config,
        };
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
        app.finish_account_join()?;
        app.enroll_existing_local_state()?;
        let local_owner = app.config_projection.local_owner_user_id();
        if let Err(error) = app.durable_state.notify(
            crate::durable_state::workflow_notifications::NotificationOperation::ClearKernelPresence {
                only_if_owner_differs_from: Some(local_owner),
            },
        ) {
            crate::logging::warn_with_fields(
                "kernel",
                "failed to prune stale-owner workflow notification kernel presence on startup",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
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
            restore_workflow_publication_tunnels(&sessions, crate::session::unix_epoch_ms())?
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

    pub fn provider_run_operation_lanes(&self) -> ProviderRunOperationLanes {
        self.providers.run_operation_lanes()
    }

    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    pub fn calls_slot(&self) -> &Arc<dyn std::any::Any + Send + Sync> {
        &self.calls_slot
    }

    pub fn device_slot(&self) -> &Arc<dyn std::any::Any + Send + Sync> {
        &self.device_slot
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_device_slot(&mut self, slot: Arc<dyn std::any::Any + Send + Sync>) {
        self.device_slot = slot;
    }

    pub fn voice_slot(&self) -> &Arc<dyn std::any::Any + Send + Sync> {
        &self.voice_slot
    }

    pub fn voice_replies(&self) -> &Arc<crate::device_shared::voice_replies::ReplyListeners> {
        &self.voice_replies
    }

    pub fn set_runtime_mcp_port(&mut self, port: u16) {
        self.config.runtime_mcp_port = port;
    }

    pub fn slices(&self) -> crate::slice::SliceStore {
        self.slices.clone()
    }

    pub fn relay_peer_port(&self) -> Arc<dyn crate::transport::relay_ports::RelayPeerPort> {
        Arc::clone(&self.relay_peer_port)
    }

    pub fn relay_peer_client_port(
        &self,
    ) -> Arc<dyn crate::transport::relay_ports::RelayPeerClientPort> {
        Arc::clone(&self.relay_peer_client_port)
    }

    pub fn app_control_port(&self) -> Arc<dyn upper_services::AppControlPort> {
        Arc::clone(&self.app_control)
    }

    pub fn kernel_browser_host_slot(&self) -> &Arc<dyn std::any::Any + Send + Sync> {
        &self.kernel_browser_host_slot
    }

    pub fn pending_agent_context_handoffs_slot(&self) -> &Arc<dyn std::any::Any + Send + Sync> {
        &self.pending_agent_context_handoffs_slot
    }

    pub fn credential_enrollment_control(
        &self,
    ) -> crate::boundary_stores::CredentialEnrollmentControl {
        self.credential_enrollment_control.clone()
    }

    pub fn config_projection_store(&self) -> DaemonConfigProjectionStore {
        self.config_projection.clone()
    }

    pub fn started_at_ms(&self) -> u64 {
        self.started_at_ms
    }

    pub fn session_state_store(&self) -> SessionStateStore {
        self.sessions.clone()
    }

    pub fn sessions(&self) -> SessionService {
        self.sessions.snapshot()
    }

    pub fn history_store(&self) -> SessionHistoryStore {
        self.history.clone()
    }

    pub fn operational_history_store(&self) -> OperationalHistoryStore {
        self.operational_history.clone()
    }

    pub fn durable_state_store(&self) -> DurableKernelStateStore {
        self.durable_state.clone()
    }

    pub fn provider_account_profiles(
        &self,
    ) -> &crate::account_profile::ProviderAccountProfileRegistry {
        &self.provider_account_profiles
    }

    pub fn managed_context_transfer_store(
        &self,
    ) -> crate::managed_context::transfer::ManagedContextTransferStore {
        self.managed_context_transfers.clone()
    }

    pub fn managed_context_outbound_operation_store(
        &self,
    ) -> crate::managed_context::outbound_service::ManagedContextOutboundOperationStore {
        self.managed_context_outbound.clone()
    }

    pub fn managed_kernel_registration(
        &self,
    ) -> Option<crate::managed_bootstrap::ConfirmedManagedKernelRegistration> {
        self.managed_kernel_registration.clone()
    }

    pub fn legacy_workflow_history_store(&self) -> LegacyWorkflowHistoryStore {
        self.legacy_workflow_history.clone()
    }

    pub fn provider_account_profile_registry(
        &self,
    ) -> crate::account_profile::ProviderAccountProfileRegistry {
        self.provider_account_profiles.clone()
    }

    pub fn metaagent_event_store(&self) -> crate::runtime::metaagent_event::MetaagentEventStore {
        self.metaagent_events.clone()
    }

    pub fn metaagent_trace_subscription_store(
        &self,
    ) -> crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore {
        self.metaagent_trace_subscriptions.clone()
    }

    pub fn session_state_projection_store(&self) -> SessionStateProjectionStore {
        self.session_projection.clone()
    }

    pub fn agent_runtime_projection_store(&self) -> AgentRuntimeProjectionStore {
        self.agent_runtime_projection.clone()
    }

    pub fn prompt_state_owner(&self) -> PromptStateOwner {
        self.prompt_state_owner.clone()
    }

    pub fn prompt_id_allocator(&self) -> crate::session::PromptIdAllocator {
        self.sessions.prompt_id_allocator()
    }

    pub fn sudo_window_projection(&self) -> crate::boundary_stores::SudoWindowProjection {
        self.sudo_window_projection.clone()
    }

    pub fn update_session_projection(&self, mut session: RuntimeSession) {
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
        self.session_projection.update_then(session, |agreed| {
            self.agent_runtime_projection.update_session(agreed)
        });
    }

    pub fn provider_process_tracking_store(&self) -> ProviderProcessTrackingStore {
        self.provider_process_tracking.clone()
    }

    pub fn provider_launch_failure_retry_store(&self) -> ProviderLaunchFailureRetryStore {
        self.provider_launch_failure_retries.clone()
    }

    pub fn external_provider_session_index_store(&self) -> ExternalProviderSessionIndexStore {
        self.external_provider_sessions.clone()
    }

    pub fn attached_provider_transcript_cursor_store(
        &self,
    ) -> AttachedProviderTranscriptCursorStore {
        self.attached_provider_transcript_cursors.clone()
    }

    pub fn provider_catalog_projection_store(&self) -> ProviderCatalogProjectionStore {
        self.provider_catalog_projection.clone()
    }

    pub fn kernel_resource_changes(&self) -> crate::boundary_stores::KernelResourceChanges {
        self.kernel_resource_changes.clone()
    }

    pub fn ui_surfaces(&self) -> crate::runtime::ui_surface::UiSurfaces {
        self.ui_surfaces.clone()
    }

    pub fn remote_relay_inventory_projection_store(&self) -> RemoteRelayInventoryProjectionStore {
        self.remote_relay_inventory_projection.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn update_provider_catalog_projection(&self, catalog: OpenCodeProviderCatalog) {
        self.provider_catalog_projection.update(catalog);
    }

    pub fn invalidate_provider_catalog_projection(&self) {
        self.provider_catalog_projection.invalidate();
    }

    pub fn provider_run_projection_store(&self) -> ProviderRunProjectionStore {
        self.provider_run_projection.clone()
    }

    pub fn provider_process_projection_store(&self) -> ProviderProcessProjectionStore {
        self.provider_process_projection.clone()
    }

    pub fn transport_health_store(&self) -> TransportHealthStore {
        self.transport_health.clone()
    }

    pub fn prompt_activity_store(&self) -> PromptActivityStore {
        self.prompt_activity.clone()
    }

    pub fn active_turn_store(&self) -> ActiveTurnStore {
        self.active_turns.clone()
    }

    pub fn completed_git_turn_snapshot_store(
        &self,
    ) -> crate::git_observer::CompletedGitTurnSnapshotStore {
        self.completed_git_turn_snapshots.clone()
    }

    pub fn prompt_workspace_claim_store(&self) -> PromptWorkspaceClaimStore {
        self.prompt_workspace_claims.clone()
    }

    pub fn structured_output_record_store(&self) -> provider_output::StructuredOutputRecordStore {
        self.pending_structured_output_records.clone()
    }

    pub fn workspace_coordinator(&self) -> WorkspaceCoordinator {
        self.workspace_coordinator.clone()
    }

    pub fn update_provider_run_projection(&self, run: RuntimeProviderRun) {
        self.provider_run_projection.update(run);
        self.provider_process_projection.invalidate();
    }

    pub fn mark_leased_provider_run(&self, provider_run_id: &str) {
        self.provider_run_projection
            .mark_leased_provider_run(provider_run_id);
    }

    pub fn update_remote_provider_run_projection(
        &self,
        run: RuntimeProviderRun,
    ) -> RuntimeProviderRun {
        let run = self.provider_run_projection.update_remote_snapshot(run);
        self.provider_process_projection.invalidate();
        run
    }

    pub fn update_provider_process_projection(&self, processes: Vec<ProviderProcessInfo>) {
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

    pub fn terminal_health_store(&self) -> TerminalStreamHealthStore {
        self.terminal.health_store()
    }

    pub fn terminal_stream_store(&self) -> TerminalStreamStore {
        self.terminal.clone()
    }

    pub fn workflow_design_event_store(&self) -> WorkflowDesignEventStore {
        self.workflow_design_events.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn terminal_mut(&mut self) -> &TerminalStreamStore {
        &self.terminal
    }

    pub fn pty(&self) -> &PtyManager {
        &self.pty
    }

    pub fn room_terminals(&self) -> crate::room_terminal::RoomTerminalService {
        self.room_terminals.clone()
    }

    pub fn pty_output_signal(&self) -> PtyOutputSignal {
        self.pty.output_signal()
    }

    pub fn pty_mut(&mut self) -> &mut PtyManager {
        &mut self.pty
    }

    pub fn startup_message(&self) -> String {
        format!(
            "chariox daemon {} ready on machine {} ({})",
            self.config.daemon_id,
            self.config.host_machine_id,
            self.config.kernel_websocket_url()
        )
    }

    pub fn shutdown_cleanup(&mut self) -> Result<(), DaemonError> {
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            crate::hot_reload::hand_over_leases(self.lease_handovers());
        }
        self.providers.stop_launches_for_shutdown();
        let session_ids = self
            .sessions
            .list_non_ended_sessions_including_hidden()
            .into_iter()
            .map(|session| session.id().to_string())
            .collect::<Vec<_>>();
        let mut first_error = None;
        let mut reaps = crate::pty::PtyShutdownReaps::default();
        let mut offered_ptys = Vec::new();

        for session_id in session_ids {
            if let Err(error) =
                self.shutdown_cleanup_session_runtime(&session_id, &mut offered_ptys, &mut reaps)
            {
                crate::logging::error_with_fields(
                    "daemon.shutdown",
                    "failed to clean session runtime during daemon shutdown",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }

        if let Err(error) = provider_runtime::ProviderProcessTracker::new(self)
            .remove_remaining_provider_processes_for_shutdown(&offered_ptys, &mut reaps)
        {
            first_error.get_or_insert(error);
        }

        if let Err(error) = reaps.finish() {
            first_error.get_or_insert(error);
        }
        crate::provider::shutdown_opencode_account_endpoints();
        crate::provider::shutdown_codex_account_endpoints();

        if let Some(error) = first_error {
            return Err(error);
        }

        Ok(())
    }

    fn offer_provider_ptys_for_hot_reload(&self, session_id: &str) -> Vec<String> {
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            return self
                .providers
                .list_runs()
                .into_iter()
                .filter(|run| {
                    run.session_id() == session_id
                        && crate::provider::provider_descriptor(run.adapter_key()).is_some_and(
                            |descriptor| descriptor.capabilities.hands_over_pty_on_hot_reload,
                        )
                })
                .filter_map(|run| {
                    let pty = self.pty.handover(run.id()).ok()?;
                    crate::hot_reload::offer_provider_pty(run.id(), pty);
                    Some(run.id().to_string())
                })
                .collect();
        }
        Vec::new()
    }

    fn shutdown_cleanup_session_runtime(
        &mut self,
        session_id: &str,
        offered_ptys: &mut Vec<String>,
        reaps: &mut crate::pty::PtyShutdownReaps,
    ) -> Result<(), DaemonError> {
        let removed_attachments = self.attachments.remove_session_attachments(session_id);
        #[cfg(unix)]
        crate::hot_reload::hand_over_attachments(&removed_attachments);
        for attachment in &removed_attachments {
            match self
                .sessions
                .write()
                .remove_attachment_from_session(session_id, attachment.id())
            {
                Ok(_) | Err(DaemonError::AttachmentNotInSession { .. }) => {}
                Err(error) => return Err(error),
            }
        }

        offered_ptys.extend(self.offer_provider_ptys_for_hot_reload(session_id));
        #[cfg(unix)]
        let ending = if crate::hot_reload::handing_over() {
            for run in self.providers.list_runs() {
                if run.session_id() != session_id {
                    continue;
                }
                let Some(agent_id) = run.agent_instance_id() else {
                    continue;
                };
                if self
                    .prompt_owner_active_prompt_for_agent(session_id, agent_id)
                    .ok()
                    .flatten()
                    .is_some_and(|prompt| {
                        prompt.status() == crate::session::PromptStatus::Cancelling
                    })
                {
                    crate::hot_reload::note_deferred_stop(run.id());
                }
            }
            crate::provider::RunEnding::HandedOverToReload
        } else {
            crate::provider::RunEnding::Ended
        };
        #[cfg(not(unix))]
        let ending = crate::provider::RunEnding::Ended;
        let terminated_runs = self
            .providers
            .terminate_session_runs_provider_only(session_id, ending)?;
        let terminated_run_ids = terminated_runs
            .runs()
            .iter()
            .map(|outcome| outcome.run().id().to_string())
            .collect::<Vec<_>>();
        for outcome in terminated_runs.into_runs() {
            let run = outcome.into_run();
            if self
                .sessions
                .get_session(session_id)?
                .active_provider_run_id()
                == Some(run.id())
            {
                self.sessions.set_active_provider_run(session_id, None)?;
            }
            self.update_provider_run_projection(run.clone());
            if !offered_ptys.iter().any(|run_id| run_id == run.id()) {
                provider_runtime::ProviderProcessTracker::new(self)
                    .remove_run_with_reaps(run.id(), Some(reaps))?;
            }
        }

        for run in self.providers.list_runs() {
            if run.session_id() == session_id {
                crate::transport::flow_control::clear_prompt_activity(self, run.id());
            }
        }
        self.prompt_owner_remove_session(session_id);

        let mut session = self.sessions.get_session(session_id)?;
        let reconciliation = session.interrupt_runtime_for_shutdown();
        let agents = self.agents.get_session_agents(session_id);
        session.set_agents(agents);
        self.sessions.restore_session(session.clone());
        self.update_session_projection(session.clone());

        crate::logging::info_with_fields(
            "daemon.shutdown",
            "session runtime cleaned for daemon shutdown",
            serde_json::json!({
                "session_id": session_id,
                "session_status": session.status(),
                "removed_attachment_ids": removed_attachments
                    .iter()
                    .map(|attachment| attachment.id().to_string())
                    .collect::<Vec<_>>(),
                "terminated_provider_run_ids": terminated_run_ids,
                "cleared_active_provider_run": reconciliation.cleared_active_provider_run,
                "removed_orphaned_workflow_prompt_count": reconciliation.removed_orphaned_workflow_prompt_count,
                "interrupted_prompt_count": reconciliation.interrupted_prompt_count,
                "stopped_workflow_run_count": reconciliation.stopped_workflow_run_count,
            }),
        );

        Ok(())
    }

    pub fn relay_registration_source(&self) -> RelayRegistrationSource {
        RelayRegistrationSource {
            config_projection: self.config_projection.clone(),
            sessions: self.sessions.clone(),
            provider_account_profiles: self.provider_account_profiles.clone(),
            durable_state: self.durable_state.clone(),
            leased_agents: self.leased_agents.count(),
            available_providers: self.providers.registry().advertised_provider_ids(),
            kernel_started_at_ms: self.started_at_ms,
        }
    }

    pub fn block_on_relay_future<F, T>(&self, future: F) -> Result<T, DaemonError>
    where
        F: std::future::Future<Output = Result<T, DaemonError>> + Send,
        T: Send,
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            match handle.runtime_flavor() {
                tokio::runtime::RuntimeFlavor::MultiThread => {
                    tokio::task::block_in_place(|| handle.block_on(future))
                }
                tokio::runtime::RuntimeFlavor::CurrentThread => std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                        .spawn_scoped(scope, move || relay_runtime()?.block_on(future))
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "start relay runtime worker thread",
                            message: error.to_string(),
                        })?
                        .join()
                        .map_err(|_| DaemonError::LocalTransport {
                            operation: "block relay future",
                            message: "relay runtime worker thread panicked".to_string(),
                        })?
                }),
                _ => Err(DaemonError::LocalTransport {
                    operation: "block relay future",
                    message: "unsupported tokio runtime flavor for blocking relay future"
                        .to_string(),
                }),
            }
        } else {
            relay_runtime()?.block_on(future)
        }
    }
}

/// Relay futures run peer requests and Vault credential transfers, as deep as kernel work.
fn relay_runtime() -> Result<tokio::runtime::Runtime, DaemonError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .build()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "create relay runtime",
            message: error.to_string(),
        })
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

    #[test]
    fn row2908_unreadable_incoming_transfer_list_is_kept_beside_and_ordinary_bootstrap_starts() {
        let state_dir = TestTempDir::new("row2908-incoming-transfers");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let transfers_root = config
            .private_runtime_state_root()
            .join("managed-context-transfers");
        std::fs::create_dir_all(transfers_root.join("staging")).expect("create staging dir");
        std::fs::create_dir_all(transfers_root.join("archives")).expect("create archives dir");
        std::fs::write(transfers_root.join("state.json"), b"{corrupt-state")
            .expect("seed corrupt state.json");
        std::fs::write(
            transfers_root.join("owner-transfers.json"),
            b"{corrupt-owner",
        )
        .expect("seed corrupt owner-transfers.json");
        std::fs::write(transfers_root.join("staging/keep-staging.bin"), b"staging")
            .expect("seed staging sentinel");
        std::fs::write(transfers_root.join("archives/keep-archive.bin"), b"archive")
            .expect("seed archive sentinel");

        let _app = DaemonApp::bootstrap(config)
            .expect("unreadable incoming transfer list must not block ordinary kernel startup");

        let find_backup = |prefix: &str| {
            std::fs::read_dir(&transfers_root)
                .expect("read transfers dir")
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(prefix))
                })
                .collect::<Vec<_>>()
        };
        let state_backups = find_backup("state.json.damaged-");
        assert_eq!(state_backups.len(), 1, "old state.json must be kept beside");
        assert_eq!(
            std::fs::read(&state_backups[0]).expect("preserved state.json"),
            b"{corrupt-state"
        );
        let owner_backups = find_backup("owner-transfers.json.damaged-");
        assert_eq!(
            owner_backups.len(),
            1,
            "old owner-transfers.json must be kept beside"
        );
        assert_eq!(
            std::fs::read(&owner_backups[0]).expect("preserved owner-transfers.json"),
            b"{corrupt-owner"
        );
        assert_eq!(
            std::fs::read(transfers_root.join("staging/keep-staging.bin"))
                .expect("staging files must not be deleted"),
            b"staging"
        );
        assert_eq!(
            std::fs::read(transfers_root.join("archives/keep-archive.bin"))
                .expect("archive files must not be deleted"),
            b"archive"
        );
    }

    #[test]
    fn row2909_failed_outbound_cleanup_does_not_block_bootstrap_and_keeps_files() {
        let state_dir = TestTempDir::new("row2909-outbound-cleanup");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let outbound_root = config
            .private_runtime_state_root()
            .join("managed-context-outbound");
        crate::managed_context::outbound_service::create_private_directory(&outbound_root)
            .expect("create outbound root");
        let unresolved = outbound_root.join("bad.entry");
        std::fs::write(&unresolved, b"keep-old-artifact").expect("seed unresolved entry");

        let _app = DaemonApp::bootstrap(config)
            .expect("failed startup cleanup of old outgoing transfers must not block startup");
        assert_eq!(
            std::fs::read(&unresolved).expect("unresolved entry must remain untouched"),
            b"keep-old-artifact"
        );
    }

    #[test]
    fn row2908_remote_lease_worker_still_refuses_corrupt_incoming_transfer_list() {
        let state_dir = TestTempDir::new("row2908-lease-worker");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        config.remote_lease_capacity = Some(1);
        let transfers_root = config
            .private_runtime_state_root()
            .join("managed-context-transfers");
        std::fs::create_dir_all(&transfers_root).expect("create transfers dir");
        std::fs::write(transfers_root.join("state.json"), b"{corrupt-state")
            .expect("seed corrupt state.json");

        let error = match DaemonApp::bootstrap(config) {
            Ok(_) => {
                panic!("remote lease worker must still refuse corrupt incoming transfer state")
            }
            Err(error) => error,
        };
        assert!(
            matches!(error, DaemonError::ManagedContext { .. }),
            "expected managed-context transfer error, got {error:?}"
        );
    }

    #[test]
    fn row2908_single_damaged_file_keeps_healthy_sibling_in_place() {
        let find_backup = |root: &std::path::Path, prefix: &str| {
            std::fs::read_dir(root)
                .expect("read transfers dir")
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(prefix))
                })
                .collect::<Vec<_>>()
        };

        // Case 1: state.json is corrupt while owner-transfers.json is healthy.
        let state_dir_a = TestTempDir::new("row2908-sibling-owner-ok");
        let mut config_a = DaemonConfig::for_tests();
        config_a.user_config.state.path = Some(state_dir_a.join("state.db").display().to_string());
        let root_a = config_a
            .private_runtime_state_root()
            .join("managed-context-transfers");
        crate::managed_context::transfer::storage::ensure_private_directory(&root_a)
            .expect("create private transfers dir");
        let healthy_owner = br#"{"schema_version":1,"entries":{}}"#;
        crate::managed_context::transfer::storage::write_private_state_file(
            &root_a.join("owner-transfers.json"),
            healthy_owner,
        )
        .expect("seed healthy owner-transfers.json");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root_a.join("state.json"),
            b"{corrupt-state",
        )
        .expect("seed corrupt state.json");

        let _app_a = DaemonApp::bootstrap(config_a)
            .expect("ordinary kernel starts when only state.json is corrupt");
        assert_eq!(
            find_backup(&root_a, "state.json.damaged-").len(),
            1,
            "corrupt state.json must be kept beside"
        );
        assert!(
            find_backup(&root_a, "owner-transfers.json.damaged-").is_empty(),
            "healthy owner-transfers.json must not be moved aside"
        );
        assert_eq!(
            std::fs::read(root_a.join("owner-transfers.json")).expect("healthy owner file stays"),
            healthy_owner
        );

        // Case 2: owner-transfers.json is corrupt while state.json is healthy.
        let state_dir_b = TestTempDir::new("row2908-sibling-state-ok");
        let mut config_b = DaemonConfig::for_tests();
        config_b.user_config.state.path = Some(state_dir_b.join("state.db").display().to_string());
        let root_b = config_b
            .private_runtime_state_root()
            .join("managed-context-transfers");
        crate::managed_context::transfer::storage::ensure_private_directory(&root_b)
            .expect("create private transfers dir");
        let healthy_state = serde_json::to_vec(
            &crate::managed_context::transfer::PersistedTransferState::default(),
        )
        .expect("serialize healthy state.json");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root_b.join("state.json"),
            &healthy_state,
        )
        .expect("seed healthy state.json");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root_b.join("owner-transfers.json"),
            b"{corrupt-owner",
        )
        .expect("seed corrupt owner-transfers.json");

        let _app_b = DaemonApp::bootstrap(config_b)
            .expect("ordinary kernel starts when only owner-transfers.json is corrupt");
        assert_eq!(
            find_backup(&root_b, "owner-transfers.json.damaged-").len(),
            1,
            "corrupt owner-transfers.json must be kept beside"
        );
        assert!(
            find_backup(&root_b, "state.json.damaged-").is_empty(),
            "healthy state.json must not be moved aside"
        );
        assert_eq!(
            std::fs::read(root_b.join("state.json")).expect("healthy state.json stays"),
            healthy_state
        );
    }

    #[test]
    fn row2908_damaged_transfer_store_disables_incoming_transfer_operations_until_repaired() {
        let state_dir = TestTempDir::new("row2908-disabled-ops");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let root = config
            .private_runtime_state_root()
            .join("managed-context-transfers");
        crate::managed_context::transfer::storage::ensure_private_directory(&root)
            .expect("create private transfers dir");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root.join("state.json"),
            b"{corrupt-state",
        )
        .expect("seed corrupt state.json");

        let app = DaemonApp::bootstrap(config)
            .expect("ordinary kernel starts with damaged transfer store isolated");
        let store = app.managed_context_transfer_store();

        let archive = b"dummy-archive";
        let now_ms = crate::managed_context::transfer::policy::current_time_ms();
        let request = crate::managed_context::transfer::ArmManagedContextTransfer {
            plan: crate::managed_context::package::ManagedContextPlanBinding {
                destination: None,
                context_id: "context-row2908".to_string(),
                plan_digest: format!("sha256:{}", "1".repeat(64)),
                kernel_context:
                    crate::managed_context::package::ManagedContextKernelSelection::Empty,
                development:
                    crate::managed_context::package::ManagedContextDevelopmentSelection::SourceProjects {
                        projects: vec![
                            crate::managed_context::package::ManagedContextSourceProject {
                                project_id: "project-1".to_string(),
                                repositories: vec![
                                    crate::managed_context::development::DevelopmentSourceRepositoryBinding {
                                        role: crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                                        workspace_id: "workspace-1".to_string(),
                                        worktree_id: None,
                                    },
                                ],
                            },
                        ],
                    },
                provider_accounts:
                    crate::managed_context::package::ManagedContextProviderAccountSelection::None,
                git_credentials:
                    crate::managed_context::package::ManagedContextGitCredentialSelection::None,
                event_connections: Default::default(),
            },
            target_environment_id: "env-1".to_string(),
            target_kernel_id: "kernel-target".to_string(),
            target_key_thumbprint: crate::managed_context::transfer::policy::sha256_bytes(
                b"target-key",
            ),
            source_kernel_id: "kernel-source".to_string(),
            source_key_thumbprint: crate::managed_context::transfer::policy::sha256_bytes(
                b"source-key",
            ),
            owner_user_id: "user-1".to_string(),
            realm_id: "realm-1".to_string(),
            capability: "c".repeat(43),
            archive_sha256: crate::managed_context::transfer::policy::sha256_bytes(archive),
            archive_size_bytes: archive.len() as u64,
            destination_parent: state_dir.join("managed-projects"),
            expires_at_ms: now_ms + 60_000,
        };
        let arm_err = store
            .arm(request, now_ms)
            .expect_err("damaged transfer store must refuse arm() until repaired");
        assert!(
            arm_err.to_string().contains("disabled"),
            "expected disabled error from arm(), got {arm_err}"
        );
        assert!(
            !root.join("state.json").exists(),
            "disabled store must not write a replacement empty state.json"
        );

        let persist_err = store
            .persist_locked(&crate::managed_context::transfer::PersistedTransferState::default())
            .expect_err("damaged transfer store must refuse persist_locked()");
        assert!(
            persist_err.to_string().contains("disabled"),
            "expected disabled error from persist_locked(), got {persist_err}"
        );

        let launch_err = store
            .launch_target("context-row2908", &format!("sha256:{}", "1".repeat(64)))
            .expect_err("damaged transfer store must refuse launch_target()");
        assert!(
            launch_err.to_string().contains("disabled"),
            "expected disabled error from launch_target(), got {launch_err}"
        );

        let auth_err = store
            .authorize_owner_launch_target("context-row2908", "user-1", "realm-1", "key")
            .expect_err("damaged transfer store must refuse authorize_owner_launch_target()");
        assert!(
            auth_err.to_string().contains("disabled"),
            "expected disabled error from authorize_owner_launch_target(), got {auth_err}"
        );
    }

    #[test]
    fn row2908_damaged_transfer_store_stays_disabled_across_second_startup_until_repaired() {
        let state_dir = TestTempDir::new("row2908-second-startup");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let root = config
            .private_runtime_state_root()
            .join("managed-context-transfers");
        crate::managed_context::transfer::storage::ensure_private_directory(&root)
            .expect("create private transfers dir");
        let healthy_owner = br#"{"schema_version":1,"entries":{}}"#;
        crate::managed_context::transfer::storage::write_private_state_file(
            &root.join("owner-transfers.json"),
            healthy_owner,
        )
        .expect("seed healthy owner-transfers.json");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root.join("state.json"),
            b"{corrupt-state",
        )
        .expect("seed corrupt state.json");

        // First startup quarantines corrupt state.json and marks the store disabled.
        let first_app = DaemonApp::bootstrap(config.clone())
            .expect("first ordinary startup succeeds with damaged store isolated");
        assert!(
            first_app
                .managed_context_transfer_store()
                .disabled_reason()
                .is_some(),
            "first startup must mark incoming transfers disabled"
        );
        assert!(
            !root.join("state.json").exists(),
            "first startup must not create a replacement state.json"
        );
        drop(first_app);

        // Second startup without repair must STILL keep incoming transfers disabled
        // and must NOT create a replacement empty state.json.
        let second_app = DaemonApp::bootstrap(config.clone())
            .expect("second ordinary startup succeeds while still keeping store disabled");
        let second_store = second_app.managed_context_transfer_store();
        assert!(
            second_store.disabled_reason().is_some(),
            "second startup without repair must still report incoming transfers disabled"
        );
        assert!(
            !root.join("state.json").exists(),
            "second startup without repair must not create a replacement empty state.json"
        );
        assert_eq!(
            std::fs::read(root.join("owner-transfers.json")).expect("healthy sibling stays intact"),
            healthy_owner
        );
        let persist_err = second_store
            .persist_locked(&crate::managed_context::transfer::PersistedTransferState::default())
            .expect_err("second startup without repair must still refuse incoming persistence");
        assert!(
            persist_err.to_string().contains("disabled"),
            "expected disabled error on second startup, got {persist_err}"
        );
        drop(second_app);

        // Once repair removes the repair-required marker, the next startup re-enables transfers.
        std::fs::remove_file(root.join("repair-required.json"))
            .expect("clear repair marker after repair");
        let repaired_app =
            DaemonApp::bootstrap(config).expect("startup after clearing repair marker succeeds");
        assert!(
            repaired_app
                .managed_context_transfer_store()
                .disabled_reason()
                .is_none(),
            "transfers must re-enable once repair clears the marker"
        );
    }

    #[test]
    fn row2908_failed_repair_marker_write_leaves_damaged_index_for_next_startup() {
        // Case 1: damaged state.json inside transfers directory; marker persistence fails (e.g. ENOSPC).
        let state_dir = TestTempDir::new("row2908-marker-write-fail-index");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let root = config
            .private_runtime_state_root()
            .join("managed-context-transfers");
        crate::managed_context::transfer::storage::ensure_private_directory(&root)
            .expect("create private transfers dir");
        let healthy_owner = br#"{"schema_version":1,"entries":{}}"#;
        crate::managed_context::transfer::storage::write_private_state_file(
            &root.join("owner-transfers.json"),
            healthy_owner,
        )
        .expect("seed healthy owner-transfers.json");
        crate::managed_context::transfer::storage::write_private_state_file(
            &root.join("state.json"),
            b"{corrupt-state",
        )
        .expect("seed corrupt state.json");

        let first_store = crate::managed_context::transfer::ManagedContextTransferStore::open_for_startup_with_marker_writer_for_test(
            root.clone(),
            None,
            true,
            |_, _| {
                Err(crate::DaemonError::LocalTransport {
                    operation: "persist managed context transfer state",
                    message: "simulated no space left on device".to_string(),
                })
            },
        )
        .expect("ordinary startup must still succeed when repair marker persistence fails");
        assert!(
            first_store.disabled_reason().is_some(),
            "failed marker write must still disable incoming transfers in memory"
        );
        assert!(
            !root.join("repair-required.json").exists(),
            "repair marker was not written when persistence failed"
        );
        assert_eq!(
            std::fs::read(root.join("state.json"))
                .expect("damaged state.json must stay in place when marker persistence fails"),
            b"{corrupt-state"
        );
        assert_eq!(
            std::fs::read(root.join("owner-transfers.json")).expect("healthy sibling stays intact"),
            healthy_owner
        );
        let damaged_backups: Vec<_> = std::fs::read_dir(&root)
            .expect("list transfers dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".damaged-"))
            .collect();
        assert!(
            damaged_backups.is_empty(),
            "must not quarantine damaged index before repair marker is persisted"
        );
        drop(first_store);

        // Next startup after space is reclaimed must still see the damaged state.json,
        // persist the repair marker, quarantine state.json, and keep transfers disabled.
        let second_app = DaemonApp::bootstrap(config)
            .expect("second startup succeeds with damaged index still detected");
        assert!(
            second_app
                .managed_context_transfer_store()
                .disabled_reason()
                .is_some(),
            "second startup must not mistake the store for fresh"
        );
        assert!(
            root.join("repair-required.json").exists(),
            "second startup must persist repair marker before quarantining state.json"
        );
        assert!(
            !root.join("state.json").exists(),
            "second startup quarantines damaged state.json once marker is persisted"
        );
        assert_eq!(
            std::fs::read(root.join("owner-transfers.json")).expect("healthy sibling stays intact"),
            healthy_owner
        );
        drop(second_app);

        // Case 2: non-directory entry at transfers root; marker persistence fails after moving aside.
        let state_dir_file = TestTempDir::new("row2908-marker-write-fail-root-file");
        let mut config_file = DaemonConfig::for_tests();
        config_file.user_config.state.path =
            Some(state_dir_file.join("state.db").display().to_string());
        let root_file = config_file
            .private_runtime_state_root()
            .join("managed-context-transfers");
        std::fs::write(&root_file, b"blocking-file").expect("seed blocking file at root");

        let blocked_store = crate::managed_context::transfer::ManagedContextTransferStore::open_for_startup_with_marker_writer_for_test(
            root_file.clone(),
            None,
            true,
            |_, _| {
                Err(crate::DaemonError::LocalTransport {
                    operation: "persist managed context transfer state",
                    message: "simulated no space left on device".to_string(),
                })
            },
        )
        .expect("ordinary startup must still succeed when blocking-root marker write fails");
        assert!(blocked_store.disabled_reason().is_some());
        assert_eq!(
            std::fs::read(&root_file)
                .expect("blocking root file must be restored when marker write fails"),
            b"blocking-file"
        );
        drop(blocked_store);

        let second_file_app = DaemonApp::bootstrap(config_file)
            .expect("second startup still sees restored blocking root file");
        assert!(
            second_file_app
                .managed_context_transfer_store()
                .disabled_reason()
                .is_some(),
            "second startup must still keep incoming transfers disabled"
        );
        assert!(root_file.join("repair-required.json").exists());
    }

    #[test]
    fn row2909_damaged_outbound_root_file_is_kept_beside_and_bootstrap_starts() {
        let state_dir = TestTempDir::new("row2909-outbound-file");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        let outbound_root = config
            .private_runtime_state_root()
            .join("managed-context-outbound");
        std::fs::write(&outbound_root, b"old-outbound-file").expect("seed blocking file");

        let _app = DaemonApp::bootstrap(config)
            .expect("blocking file at managed-context-outbound must not block startup");
        assert!(outbound_root.is_dir(), "fresh outbound directory is ready");
        let backups: Vec<_> = std::fs::read_dir(state_dir.path())
            .expect("list state dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("managed-context-outbound.damaged-"))
            })
            .collect();
        assert_eq!(backups.len(), 1, "old file must be kept beside");
        assert_eq!(
            std::fs::read(&backups[0]).expect("preserved old file"),
            b"old-outbound-file"
        );
    }

    #[test]
    fn row3383_damaged_transferred_vault_key_does_not_block_bootstrap_and_keeps_vault_locked() {
        use sha2::{Digest, Sha256};

        let state_dir = TestTempDir::new("row3383-transferred-vault-key");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        let vault_path = state_dir.join("vault.json");
        config.user_config.credential_vault.path = vault_path.display().to_string();
        std::fs::write(&vault_path, b"{\"version\":1}").expect("seed vault file");
        let target_namespace = format!("{:x}", Sha256::digest(config.daemon_id.as_bytes()));
        let envelope_path = state_dir.join(format!(
            "vault.json.managed-context-key-{target_namespace}.json"
        ));
        std::fs::write(&envelope_path, b"{corrupt-transferred-vault-key")
            .expect("seed corrupt transferred vault key envelope");

        let _app = DaemonApp::bootstrap(config)
            .expect("damaged transferred Vault key file must not block startup");
        assert_eq!(
            std::fs::read(&envelope_path).expect("damaged envelope must remain untouched"),
            b"{corrupt-transferred-vault-key"
        );
        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status should remain readable while locked");
        assert!(
            !status.unlocked,
            "Vault must remain locked when its transferred key file is damaged"
        );
    }

    #[test]
    fn row3383_damaged_transferred_vault_key_still_runs_own_unlock_at_start() {
        use sha2::{Digest, Sha256};

        let state_dir = TestTempDir::new("row3383-transferred-vault-key-own-unlock");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        let vault_path = state_dir.join("vault.json");
        config.user_config.credential_vault.path = vault_path.display().to_string();

        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "invented-passphrase-row3383",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("create and unlock vault");
        crate::secret::seal_vault_unlock_at_start(
            &vault_path,
            &config.daemon_id,
            &config.relay_private_key,
        )
        .expect("seal own unlock-at-start key");
        crate::secret::clear_chariox_encrypted_vault_unlock(&vault_path)
            .expect("simulate cold kernel start");

        let target_namespace = format!("{:x}", Sha256::digest(config.daemon_id.as_bytes()));
        let envelope_path = state_dir.join(format!(
            "vault.json.managed-context-key-{target_namespace}.json"
        ));
        std::fs::write(&envelope_path, b"{corrupt-transferred-vault-key")
            .expect("seed corrupt transferred vault key envelope");

        let _app = DaemonApp::bootstrap(config)
            .expect("damaged transferred Vault key file must not block startup");
        assert_eq!(
            std::fs::read(&envelope_path).expect("damaged envelope must remain untouched"),
            b"{corrupt-transferred-vault-key"
        );
        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status should be readable");
        assert!(
            status.unlocked,
            "owner's own unlock-at-start key must still unlock the Vault when a transferred key file is damaged"
        );
        crate::secret::clear_chariox_encrypted_vault_unlock(&vault_path)
            .expect("clean up unlocked vault entry");
    }
}
