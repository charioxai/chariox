// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Shared runtime-state facade and async orchestration wiring.
//!
//! Domain modules own the concrete session/provider/prompt/workflow and workspace live sync mutations.
//! This root keeps the public `KernelRuntimeState` entry points, shared fields, and cross-domain
//! plumbing that would otherwise create cycles between those modules.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use tokio::sync::{Mutex, Notify};

use crate::agent::AgentServiceStore;
use crate::app::{
    ActiveTurnStore, AttachedProviderTranscriptCursorStore, DaemonApp,
    ExternalProviderSessionIndexStore, PromptActivityStore, PromptWorkspaceClaimStore,
    ProviderLaunchFailureRetryStore, ProviderProcessTrackingStore, WorkflowDesignEventStore,
};
use crate::attachment::AttachmentServiceStore;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::history::{OperationalHistoryStore, SessionHistoryEntry};
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::provider::{ProviderProcessServiceStore, ProviderRunOperationLanes};
use crate::runtime::metaagent_event::MetaagentEventStore;
use crate::session::{SessionStateOwner, SessionStateStore};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use chariox_relay::protocol::ClientTarget;

mod agent_auth;
mod agent_result;
pub(crate) mod locked_turn;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod locked_turn_hold_tests;
pub(crate) mod service_parity_tools;
mod workspace_live_sync;
use workspace_live_sync::*;
mod workspace_live_sync_workspace_context;
use workspace_live_sync_workspace_context::*;
mod agent_move_abort;
mod agent_move_composition;
#[cfg(test)]
mod agent_move_launch_tests;
mod agent_move_peer;
mod agent_move_preflight;
mod agent_move_queue;
mod agent_move_runtime;
mod agent_move_slices;
mod agent_move_source;
mod agent_move_status;
mod agent_move_target;
mod agent_move_transport;
mod context_handoff;
mod failed_request_owned_state;
mod native_prompt_handoff;
use crate::local::SettingsApplies;
pub(crate) use agent_model_choice::Source as ModelSource;
pub(crate) use agent_settings_change::{SettingsContext, SettingsOrigin};
#[cfg(unix)]
pub(crate) use agent_settings_swap_runtime::HeldSettingsSwap;
use context_handoff::PendingAgentContextHandoff;
pub(crate) use context_handoff::PendingAgentContextHandoffStore;
pub(crate) mod agent_texts;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_account_runtime;
pub(crate) mod app_agent_prompt_card;
pub(crate) mod app_agent_remote_prompt;
pub(crate) mod app_agent_rules_runtime;
mod app_automation_owned_state;
mod app_connection_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_control_requests;
mod app_dev_runtime;
mod app_event_delivery_owned_state;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_event_routing_runtime;
mod app_sound_runtime;
pub(crate) mod appearance_tools;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) use app_event_routing_runtime::{
    Acting, ConnectionView, RouteSpec, RouteView, RoutingError, RoutingScope, TargetView,
};
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_event_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_inbox_runtime;
mod app_runtime_state;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_set_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_wake_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod workflow_publication_app_copy;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod workflow_publication_apps_runtime;
#[cfg(test)]
pub(crate) use provider_account_copy_wait::COPY_RETRY_INTERVAL;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) use workflow_publication_app_copy::fixture_copy_request_id;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_deployment_consent_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_file_pick_runtime;
mod app_folder_grants_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_foreground_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_host_runtime;
mod app_oauth_presentation;
mod app_request_card;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_validation_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_view_inspection;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_view_runtime;
mod computer_secret_input_runtime_state;
mod config_runtime_state;
mod critical_approval_passkey;
pub(in crate::runtime) mod kernel_access;
#[cfg(test)]
pub(crate) use kernel_access::force_open_access_decision_error_for_test;
pub(crate) use kernel_access::reach;
pub(crate) use kernel_access::AccessSubmission;
pub(crate) use kernel_access::{
    is_agent_messages_write, is_decided_by_agent_switches, is_sms_send,
};
mod outside_events;
use outside_events::InteractionPhase;
pub(crate) use outside_events::{is_outside_event_request, source_not_available, OutsideWaitGuard};
mod environment_tools;
mod file_copy_tool;
mod file_watch_runtime;
mod job_compute;
#[cfg(test)]
pub(super) use job_compute::stand_in_kernel;
mod archived_rooms;
pub(crate) mod archived_rooms_tools;
mod card_call;
mod job_kernel_access;
mod jobs;
mod kernel_enrollment;
pub(crate) use kernel_enrollment::is_kernel_enrollment_decision;
mod leased_agent_file_serve;
pub(crate) mod machine_acquisition;
mod owner_wait;
pub(crate) use machine_acquisition::{is_machine_acquisition_decision, AcquisitionHold, Approval};
mod folder_sync_runtime;
mod machine_files_runtime;
pub(crate) use file_watch_runtime::{FileWatchPermit, RemoteFileWatch};
pub(crate) mod machine_files_tools;
mod messages_runtime;
mod slice_home_pin;
pub(super) use slice_home_pin::provisioned_slice_home;
mod provider_login_vault;
mod remote_jobs;
mod sudo;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod user_app_view_runtime;
pub(crate) use user_app_view_runtime::assistant_app_view_request;
pub(crate) mod vault_command;
pub(crate) use vault_command::HomeVaultCaptureAnswer;
mod vault_generate;
mod vault_use;
mod visual;
mod visual_preview;
pub(crate) mod voice_slices_tools;
pub(crate) use agent_process_watch::{WatchedHandover, WatchedProcessTransfer};
pub(crate) use call_read::CALL_TEXT_ROW;
pub(crate) use call_room::room_keeps;
pub(crate) use card_action_state::APPROVE_CHOICE_ID;
#[cfg(test)]
pub(crate) use critical_approval_passkey::critical_approval_audit_payload;
pub(crate) use jobs::JobHandover;
#[cfg(test)]
pub(crate) use sudo::leased::LEASED_SUDO_PEER_PROTOCOL_VERSION;
pub(crate) use sudo::SudoWindowProjection;
#[cfg(test)]
pub(crate) use sudo::SUDO_WINDOW_LENGTH_FOR_TEST;
pub(crate) use sudo::{
    is_sudo_control, is_sudo_prompt, sudo_request_forbidden, sudo_window_minutes,
};
pub(crate) use sudo::{sudo_arguments, LimitGrant, RequestedRaise};
mod passkey_prompts;
pub(crate) use passkey_prompts::INTERACTION_CLOSED;
#[cfg(test)]
pub(crate) use passkey_prompts::PASSKEY_ALREADY_ANSWERED;
pub(crate) mod address_book;
mod contact_sync;
mod legacy_room_owner;
mod metadata_utility_scratch;
mod native_catalog_refresh;
mod owner_context_review;
mod owner_view;
pub(crate) mod person_contacts;
mod person_doc;
mod phone_sign_ins;
mod project_environment;
mod project_environment_check;
mod project_environment_draft;
mod project_environment_registrations;
mod project_environment_remote_setup;
mod project_environment_transfer;
mod project_prompt_promotion;
mod provider_output_deadline_store;
mod provider_reload;
mod room_computer_readiness;
#[cfg(test)]
mod room_computer_readiness_tests;
pub(crate) use provider_output_deadline_store::ProviderOutputDeadlineStore;
pub(crate) use provider_reload::*;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
mod app_event_path_tests;
mod browser_import_consent;
mod browser_import_execution_gate;
#[cfg(test)]
mod computer_hold_tests;
mod environment_execution_gate;
mod event_delivery_runtime_state;
mod human_browser_action_runtime_state;
mod human_environment_action_runtime_state;
mod leased_agent_operations;
mod managed_activity_runtime_state;
mod managed_file_activity;
mod managed_kernel_quiescence_state;
pub(crate) use managed_kernel_quiescence_state::{
    ManagedKernelAdmissionGuard, ManagedKernelQuiescenceChallenge, ManagedKernelQuiescenceGate,
    ManagedKernelQuiescenceOutcome,
};
mod agent_grants;
mod browser_h264_runtime;
mod claude_permission_rules;
mod native_provider_server;
mod provider_launch_defaults_owned_state;
mod provider_relaunch_runtime;
mod provider_reload_pending_runtime;
mod provider_run_read_state;
mod public_history;
mod publication_activation;
mod room_browser_artifact;
mod room_browser_controller;
mod room_browser_controller_admission;
mod room_browser_manifest_sync;
mod room_browser_start_failure;
mod room_computer_access;
mod room_computer_observation;
mod room_display;
mod room_environment_health;
mod room_environment_placement;
mod room_environment_state;
mod room_exec_place_runtime_state;
mod room_exec_runtime_state;
mod room_screenshot;
mod room_secret_observation;
mod room_setup_git;
mod room_setup_publish;
mod room_setup_runtime;
mod room_shared_display;
mod room_terminal_runtime_state;
mod runtime_tool_call_activity;
mod usage_snapshot;
mod visible_region_capture;
mod web_bot_auth_runtime;
pub(crate) use runtime_tool_call_activity::RuntimeToolCallActivity;

/// When Cloud's kernel directory was read, and the kernels it listed as unlinked.
type UnlinkedKernels = (u64, BTreeSet<String>);

#[cfg(test)]
pub(super) struct InboxDeliveryTracker {
    in_flight: std::sync::atomic::AtomicUsize,
    done: tokio::sync::watch::Sender<u64>,
}

#[cfg(test)]
pub(super) struct InboxDeliveryGuard {
    tracker: Arc<InboxDeliveryTracker>,
}

#[cfg(test)]
impl Drop for InboxDeliveryGuard {
    fn drop(&mut self) {
        self.tracker
            .in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.tracker.done.send_modify(|seq| *seq += 1);
    }
}

#[cfg(test)]
impl InboxDeliveryTracker {
    fn new() -> Self {
        let (done, _) = tokio::sync::watch::channel(0u64);
        Self {
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            done,
        }
    }

    pub(super) fn track(self: &Arc<Self>) -> InboxDeliveryGuard {
        self.in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        InboxDeliveryGuard {
            tracker: Arc::clone(self),
        }
    }

    async fn wait_until_idle(&self) {
        let mut rx = self.done.subscribe();
        loop {
            let _ = *rx.borrow_and_update();
            if self.in_flight.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct KernelRuntimeState {
    external_command_authority: Option<ExternalCommandAuthority>,
    skills_catalog_caller: Option<(
        crate::runtime::command::KernelCommandSource,
        crate::runtime::command::KernelCaller,
    )>,
    room_provider_origin: Option<(String, String)>,
    room_request_origin: Option<(String, LocalDaemonRequest)>,
    /// MP-08 / MP-11: the transport admitted this command from a terminal
    /// (local token or relay client), not from a granted or launched agent.
    terminal_caller: bool,
    interaction_answerer: Option<crate::runtime::command::KernelCaller>,
    relay_peer_authority: Option<crate::runtime::relay_peer_authority::RelayPeerAuthority>,
    forwarded_peer_binding: Option<forwarded_peer_authority::ForwardedPeerBinding>,
    gateway_requester: Option<gateway_requester::GatewayRequester>,
    job_router: Option<Arc<crate::runtime::router::CommandRouter>>,
    #[cfg(test)]
    app_lock_wait_probe: Option<Arc<tokio::sync::Notify>>,
    #[cfg(test)]
    prompt_abort_flush_probe: Option<Arc<prompt_abort_settlement_runtime::PromptAbortFlushProbe>>,
    #[cfg(test)]
    disk_volume_probe: Option<DiskVolumeProbe>,
    #[cfg(test)]
    queue_promotion_exit_probe: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    #[cfg(test)]
    in_flight_inbox_deliveries: Arc<InboxDeliveryTracker>,
    app: Arc<Mutex<DaemonApp>>,
    provider_runtime_lanes: ProviderRunOperationLanes,
    provider_history_appends: provider_history_runtime::ProviderHistoryAppends,
    in_flight_reads: Arc<in_flight_reads::InFlightReads>,
    leased_agent_operations: leased_agent_operations::LeasedAgentOperations,
    /// By home agent id: one renewal of an agent's lease at a time.
    remote_binding_renewals: leased_agent_operations::LeasedAgentOperations,
    detached_workflow_provider_launches: Arc<std::sync::Mutex<BTreeSet<String>>>,
    assistant_prewarm_claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Recovery operations this kernel life dispatched. One from an earlier life has no provider
    /// behind it any more, so restart recovery may supersede it instead of waiting for it.
    restart_recovery_dispatched: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// When this kernel life first saw each follow still waiting to learn its peer.
    unknown_peer_follows: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    /// Peer spawns this kernel life is creating, by sending kernel and request id.
    peer_spawns_in_flight: peer_agent_inbound::PeerSpawnsInFlight,
    /// Base ref and commit recorded when a local spawn created a new git worktree.
    spawned_worktree_bases: spawned_agent_facts::SpawnedWorktreeBases,
    /// File transfers whose destination is this kernel.
    file_transfers: Arc<crate::machine_files::TransferJobs>,
    /// Generic synced folders maintained by this kernel across paired owner machines.
    folder_syncs: Arc<crate::folder_sync::FolderSyncService>,
    account_copy_waits: provider_account_copy_wait::AccountCopyWaits,
    kernel_resource_changes: crate::transport::kernel_resource_feed::KernelResourceChanges,
    /// Protocol 1025: the person's open UI surfaces and the agent calls on them.
    ui_surfaces: crate::runtime::ui_surface::UiSurfaces,
    /// Row 1473: App prompts to an agent waiting on the person's first-use card.
    app_agent_prompts: app_agent_prompt_card::HeldAppPrompts,
    peer_file_watches: Arc<file_watch_runtime::PeerFileWatches>,
    /// One pass at a time deletes the peers whose creator ended.
    created_peer_release: Arc<tokio::sync::Mutex<()>>,
    /// The mark of the phone sign-in notices this machine read last.
    pub(in crate::runtime) phone_sign_in_notices_read:
        crate::runtime::person_inbox::phone_sign_in::NoticesRead,
    /// When Cloud's kernel directory was last read, and the kernels it listed as unlinked.
    unlinked_kernels: Arc<std::sync::Mutex<Option<UnlinkedKernels>>>,
    lifecycle_sweeps: lifecycle_sweep_flight::SweepFlight,
    slice_auth_inspections: slice_auth_inspection::SliceAuthInspections,
    /// Parents holding a finished child's wake for the siblings still working.
    sibling_windows: child_finish_window::SiblingWindows,
    /// The last input each Tab took and refused, for the agent whose card shows it.
    browser_input_log: browser_input_log::BrowserInputLog,
    /// One peer outcome delivery pass at a time, apart from the lifecycle sweep.
    peer_outcome_deliveries: lifecycle_sweep_flight::SweepFlight,
    /// The relay link is back: the next delivery pass sends every owed outcome, due or not.
    peer_outcomes_owed_now: Arc<std::sync::atomic::AtomicBool>,
    /// One settlement pass over the follows of peers this kernel no longer pairs with at a time,
    /// apart from the lifecycle sweep.
    unpaired_peer_follow_settlements: lifecycle_sweep_flight::SweepFlight,
    /// The work the lifecycle sweep started for a task and does not wait for, once per task and kind.
    task_work: task_work_flight::TaskWorkFlight,
    trigger_firings: agent_trigger_firings::TriggerFirings,
    /// What the person granted with "Allow for this session" on Claude permission prompts, per
    /// agent, so a restarted Claude process starts with it again.
    claude_session_grants: claude_permission_rules::StandingGrants,
    /// The agents whose terminal input a person allowed for the session.
    terminal_input_grants: agent_grants::AgentGrants,
    /// The agents whose watched commands and jobs a person allowed outside the provider sandbox.
    watched_process_grants: agent_grants::AgentGrants,
    /// The only strong handle on the terminal wake driver. The driver holds a runtime copy made
    /// before this field was set, and the Room terminal service and wake registry hold it weakly,
    /// so dropping the runtime frees the kernel instead of leaving a cycle.
    terminal_wake_driver: Option<Arc<terminal_wake::TerminalWakeDriver>>,
    /// Keeps the driver of adopted background commands alive; the registry holds it weakly.
    adopted_process_wake_driver: Option<Arc<adopted_process_wake::AdoptedProcessDriver>>,
    interaction_wake_driver: Option<Arc<interaction_wake::InteractionWakeDriver>>,
    owner_wait_driver: Option<Arc<owner_wait::OwnerWaitDriver>>,
    job_wake_driver: Option<Arc<jobs::JobDriver>>,
    /// MP-08 / MP-09 / MP-10 / MP-11: work services retain this callback weakly
    /// so it cannot own the runtime state that owns those services.
    managed_work_activity: Option<Arc<dyn Fn() + Send + Sync>>,
    owned: KernelRuntimeOwnedState,
}

/// (task, worker kernel, lease) of a leased task whose worker did not answer.
type UncertainLeasedTasks = Arc<
    std::sync::Mutex<BTreeMap<(String, String, String), leased_task_connectivity::Uncertainty>>,
>;

/// What each reached limit found to stop at its first cleanup attempt, by (room, agent, deadline),
/// until the Room is told. A retry after earlier work was cleared must not report an empty agent.
type DeadlineWorkFound = Arc<
    std::sync::Mutex<
        std::collections::BTreeMap<(String, String, u64), agent_deadline_notices::DeadlineWork>,
    >,
>;

/// The (room, agent, deadline, level) time-limit warnings this kernel already sent.
type DeadlineWarningsSent =
    Arc<std::sync::Mutex<std::collections::BTreeSet<(String, String, u64, u64)>>>;

#[derive(Clone)]
struct KernelRuntimeOwnedState {
    agent_deadline_edit: Arc<tokio::sync::Mutex<()>>,
    /// The person's cards that opened or ended, in order, until their source is told (row 1223).
    person_card_changes: person_card_notifications::PersonCardChanges,
    /// Held across the worker requests of a rearm pass, and by every deadline edit before
    /// `agent_deadline_edit`, so a worker never ends on the older of two values.
    agent_deadline_rearm: Arc<tokio::sync::Mutex<()>>,
    deadline_warnings_sent: DeadlineWarningsSent,
    deadline_work_found: DeadlineWorkFound,
    app_control: crate::runtime::app_control::AppControlService,
    dev_app_bindings: Arc<app_dev_runtime::DevAppBindings>,
    pending_app_inbox_settlements: Arc<app_inbox_runtime::PendingInboxSettlements>,
    critical_approval_passkeys: critical_approval_passkey::CriticalApprovalPasskeys,
    passkey_prompts: Arc<passkey_prompts::PasskeyPromptBoard>,
    kernel_access: crate::runtime::kernel_access::AccessStore,
    outside_waits: outside_events::OutsideWaitTracker,
    sudo_turns: sudo::SudoStore,
    agent_auth_registrations: agent_auth::RegistrationClaims,
    /// Window timer proof of life: entry -> (armed revision, alerted revision).
    sudo_timers: Arc<std::sync::Mutex<BTreeMap<String, (u64, u64)>>>,
    /// Pending machine-acquisition correlation tags, purposes, and anonymous-request dedup state.
    pending_machine_acquires: Arc<machine_acquisition::pending::PendingAcquires>,
    /// Row 1256: conditional room tools latched per provider run token `(cancel_wait, hide_sub_agents)`
    /// so once a wait or sub-agent appears for a running provider, the tool stays listed until the run
    /// ends (arming at most one reload for Codex and avoiding repeated list_changed churn when waits end).
    sticky_conditional_tools: Arc<std::sync::Mutex<BTreeMap<String, (bool, bool)>>>,
    /// Row 582: machines this kernel acquired that it already asked about while they await their context.
    agent_install_attempts: Arc<crate::runtime::agent_machine_install::InstallAttempts>,
    /// Row 582: active per-allocation watchers waiting for newly acquired managed machines to finish installing logins.
    agent_install_watchers: Arc<crate::runtime::agent_machine_install::InstallWatchers>,
    /// Row 582: acquiring Room session and preflight launch_id per managed allocation.
    agent_install_contexts: Arc<crate::runtime::agent_machine_install::AgentInstallContexts>,
    /// Row 582: how this kernel starts and observes the transfer of its owner's logins to such a machine; set once at spawn.
    agent_install_driver:
        Arc<std::sync::OnceLock<crate::runtime::agent_machine_install::AgentInstallDriver>>,
    sudo_timer_changes: Arc<RuntimeChangeSignal>,
    sudo_end_wakes: Arc<std::sync::Mutex<BTreeMap<String, (crate::local::KernelSudoTurn, String)>>>,
    /// What agents are told in their inbox about their commands that wait for room.
    process_wait_notices: Arc<std::sync::Mutex<process_wait_notices::WaitNotices>>,
    sudo_verified_at: Arc<std::sync::Mutex<BTreeMap<String, (std::time::Instant, u64)>>>,
    /// Worker side of A10 leased sudo windows, keyed by backing agent.
    leased_sudo_grants: Arc<std::sync::Mutex<BTreeMap<String, sudo::leased::WorkerSudoGrant>>>,
    /// Home side of A10: windows whose first worker fence was confirmed.
    leased_sudo_fenced: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    config_projection: crate::runtime::projection::DaemonConfigProjectionStore,
    web_bot_auth: Arc<web_bot_auth_runtime::WebBotAuthState>,
    session_store: SessionStateStore,
    agent_store: AgentServiceStore,
    attachment_store: AttachmentServiceStore,
    provider_store: ProviderProcessServiceStore,
    agent_moves: crate::agent_move::AgentMoveStore,
    room_setup: crate::session::RoomSetupStore,
    /// The model lists a settings change resolves against, held here so reading them never waits
    /// for the app lock that provider launches and output hold.
    provider_catalog_projection: crate::runtime::projection::ProviderCatalogProjectionStore,
    pending_provider_launch_credentials: Arc<
        std::sync::Mutex<
            BTreeMap<String, crate::provider::ProviderCredentialEnvironment>,
        >,
    >,
    pending_provider_launch_focus_generations: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    trigger_resend_claims: agent_trigger_runtime_state::TriggerResendClaims,
    workflow_provider_launch_lock: Arc<std::sync::Mutex<()>>,
    workflow_instance_provision_lock: Arc<std::sync::Mutex<()>>,
    workflow_entry_claims: workflow_queue_durable::WorkflowEntryClaims,
    publication_activation: Arc<publication_activation::PublicationActivation>,
    provider_process_tracking: ProviderProcessTrackingStore,
    provider_launch_failure_retries: ProviderLaunchFailureRetryStore,
    external_provider_sessions: ExternalProviderSessionIndexStore,
    external_history_wake: Arc<tokio::sync::Notify>,
    attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore,
    slice_store: crate::slice::SliceStore,
    kernel_browser_host: crate::runtime::kernel_browser_host::KernelBrowserHost,
    /// Row 1363: waits for the lock while a film may lie on this device's screen.
    film_lock_watch: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    app_sounds: crate::runtime::app_sound::AppSounds,
    dictation: Arc<crate::dictation::DictationService>,
    device: Arc<crate::device::DeviceServices>,
    calls: Arc<crate::calls::CallService>,
    messages: Arc<std::sync::RwLock<Arc<crate::messages::MessagesService>>>,
    messages_changes: Arc<RuntimeChangeSignal>,
    voice: Arc<crate::voice::VoiceService>,
    voice_conversations: Arc<crate::voice::conversation::VoiceConversations>,
    leased_computer_changes: Arc<std::sync::Mutex<()>>,
    leased_computer_grants: Arc<
        std::sync::Mutex<BTreeMap<String, crate::transport::relay_peer::LeasedComputerGrant>>,
    >,
    app_grant_epochs: Arc<capability_grant_runtime::AppGrantEpochs>,
    browser_controller_processes:
        crate::runtime::browser_controller_process::BrowserControllerProcessStore,
    browser_import_admission: crate::runtime::browser_import_admission::BrowserImportAdmission,
    human_control_task_waits: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    uncertain_leased_tasks: UncertainLeasedTasks,
    /// The prompt and sentence an agent's room last read about a message without confirmation.
    unconfirmed_prompts_shown: Arc<std::sync::Mutex<BTreeMap<String, (String, &'static str)>>>,
    /// Running provider runs whose working directory the sweep has seen as a git worktree.
    git_workspaces_seen: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Recently forgotten remote machine registrations kept in memory for undo-forget parity.
    forgotten_remote_machines:
        Arc<std::sync::Mutex<BTreeMap<String, crate::config::PersistedMachineRegistration>>>,
    room_display_leases: room_shared_display::RoomDisplayLeases,
    room_secret_observations: room_secret_observation::RoomSecretObservations,
    kernel_browser_secret_observations: room_secret_observation::RoomSecretObservations,
    /// MP-08 / MP-09 / MP-10 / MP-11: card payments the owner approved, briefly.
    vault_payment_grants: Arc<std::sync::Mutex<Vec<vault_use::VaultPaymentGrant>>>,
    /// Card payments waiting on the owner's card, by decision id.
    vault_payment_asks:
        Arc<std::sync::Mutex<std::collections::HashMap<String, vault_use::VaultPayment>>>,
    room_terminals: crate::room_terminal::RoomTerminalService,
    room_execs: crate::room_exec::RoomExecService,
    disk_usage: crate::runtime::disk_usage::DiskUsageStore,
    active_file_operations: Arc<std::sync::atomic::AtomicUsize>,
    managed_context_transfers: crate::managed_context::transfer::ManagedContextTransferStore,
    environment_execution_gates: environment_execution_gate::EnvironmentExecutionGates,
    computer_input_executions:
        crate::runtime::computer_input_execution::ComputerInputExecutionStore,
    /// Row 1477: transient per-task retry counter for retryable provider errors on `/goal` continuation turns.
    goal_continuation_retries: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// Row 1649: goals whose first message is still on its way to an agent that is starting.
    goal_first_messages: agent_goal_runtime::GoalFirstMessages,
    /// Row 1477: base backoff in milliseconds for `/goal` continuation retries (2s -> 4s -> 8s; overridable in tests).
    goal_continuation_retry_base_ms: Arc<AtomicU64>,
    /// Row 1477: upper bound in milliseconds a turn may remain in `Settling` with no in-flight runtime tools before forced settlement.
    settling_deadline_ms: Arc<AtomicU64>,
    /// Row 1477: transient per-agent retry counter when a provider stops responding (`StreamEnded`) on a non-goal turn.
    unresponsive_turn_retries: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// Row 1477: grace period before escalating a parent/coordinator-notified turn failure to the person's Inbox if nobody acts.
    parent_failure_escalation_grace_ms: Arc<AtomicU64>,
    room_browser_health_inflight: Arc<std::sync::Mutex<BTreeSet<String>>>,
    next_room_browser_health_at_ms: Arc<AtomicU64>,
    room_environment_health_probes: Arc<room_environment_health::RoomEnvironmentHealthProbes>,
    browser_controller_generations:
        Arc<std::sync::Mutex<BTreeMap<String, browser_controller_runtime_state::ControllerGenerationObservation>>>,
    session_projection: crate::runtime::projection::SessionStateProjectionStore,
    agent_runtime_projection: crate::runtime::projection::AgentRuntimeProjectionStore,
    provider_run_projection: crate::runtime::projection::ProviderRunProjectionStore,
    provider_process_projection: crate::runtime::projection::ProviderProcessProjectionStore,
    operational_history_store: OperationalHistoryStore,
    transcript_history_append_lock: Arc<std::sync::Mutex<()>>,
    durable_state_store: DurableKernelStateStore,
    /// The watcher runs of this kernel life.
    watcher_runs: Arc<watchers::WatcherRuns>,
    managed_activity_transitions:
        managed_activity_persistence::ManagedActivityTransitionState,
    // Serializes local activity-bearing mutations with their durable observation. Callers must
    // release this boundary before async or provider I/O.
    managed_activity_mutation_lock: Arc<std::sync::Mutex<()>>,
    managed_kernel_quiescence: Option<Arc<ManagedKernelQuiescenceGate>>,
    managed_kernel_quiescence_client:
        Option<crate::runtime::managed_kernel_quiescence::ManagedKernelQuiescenceClient>,
    #[cfg(test)]
    managed_activity_before_record_pause: Arc<
        std::sync::Mutex<Option<managed_activity_runtime_state::ManagedActivityRecordPause>>,
    >,
    #[cfg(test)]
    managed_activity_next_lock_probe: Arc<
        std::sync::Mutex<Option<managed_activity_runtime_state::ManagedActivityLockProbe>>,
    >,
    #[cfg(test)]
    managed_activity_record_calls: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    transport_pump_iterations: Arc<std::sync::atomic::AtomicU64>,
    legacy_workflow_history: crate::app::LegacyWorkflowHistoryStore,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    relay_registration: crate::app::RelayRegistrationSource,
    provider_usage_refresher: Arc<crate::runtime::provider_usage_refresh::ProviderUsageRefresher>,
    provider_login_processes: ProviderLoginProcessStore,
    provider_auth_recovery_runs: Arc<std::sync::Mutex<BTreeSet<String>>>,
    claude_token_checks: Arc<claude_token_checks::ClaudeTokenChecks>,
    event_connection_registry: crate::event_connection::EventConnectionRegistry,
    prompt_state_owner: crate::runtime::prompt_state::PromptStateOwner,
    active_turns: ActiveTurnStore,
    prompt_activity: PromptActivityStore,
    provider_output_deadlines: ProviderOutputDeadlineStore,
    provider_stalls: Arc<std::sync::Mutex<BTreeMap<String, provider_stall::PublishedStall>>>,
    prompt_workspace_claims: PromptWorkspaceClaimStore,
    structured_output_records: crate::app::provider_output::StructuredOutputRecordStore,
    pty_output_signal: crate::pty::PtyOutputSignal,
    terminal_stream: crate::terminal::TerminalStreamStore,
    runtime_projection_changes: Arc<RuntimeChangeSignal>,
    skill_inventories: Arc<skills_native_inventory::SkillInventories>,
    installed_skill_inventories: Arc<skills_installed_inventory::InstalledSkillInventories>,
    settled_worker_runs: Arc<skills_settled_worker_runs::SettledWorkerRuns>,
    skill_receipts: Arc<skills_receipt_outbox::SkillReceiptOutbox>,
    owner_view: Arc<owner_view::OwnerView>,
    person_inbox_changes: Arc<RuntimeChangeSignal>,
    address_book: Arc<address_book::AddressBookLive>,
    contact_sync: Arc<contact_sync::ContactSyncLive>,
    person_contacts: Arc<person_contacts::PersonContactsLive>,
    saving_stopped_card: Arc<crate::runtime::person_inbox::saving_stopped::SavingStoppedCard>,
    person_doc: Arc<person_doc::PersonDocLive>,
    workflow_design_events: WorkflowDesignEventStore,
    workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    workspace_live_sync_coordinator: Arc<Mutex<crate::io::ArtifactEditCoordinator>>,
    workspace_live_sync_external_changes: crate::io::ArtifactExternalChangeMonitor,
    workspace_identity_monitor:
        crate::runtime::workspace_identity_monitor::WorkspaceIdentityMonitor,
    pending_agent_context_handoffs: PendingAgentContextHandoffStore,
    pending_settings_notices: agent_settings_change::PendingSettingsNotices,
    /// How fast the stopped agents of each account go on.
    usage_limit_paces: Arc<std::sync::Mutex<usage_limit_pace::AccountPaces>>,
    /// Which accounts were blocked at the last look, to see one come back.
    usage_reset_watch: Arc<std::sync::Mutex<usage_reset_runtime::UsageResetWatch>>,
    /// The agents whose claimed resume this kernel is still sending.
    usage_limit_sends: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Told each time one of those sends ends.
    usage_limit_send_ended: Arc<tokio::sync::Notify>,
    /// The agents whose last resume failed, so the pane says why once.
    usage_limit_resume_failures: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pending_mcp_continuations: PendingMcpContinuationStore,
    background_holds: background_hold::BackgroundHolds,
    private_assessment_results: agent_assessment_result::AssessmentResults,
    private_work_results: agent_assessment_result::AssessmentResults,
    /// The turn each Claude native-bridge run was last seen on, to settle it once it ends.
    native_bridge_turns: std::sync::Arc<
        std::sync::Mutex<std::collections::BTreeMap<String, crate::session::PromptQueueItem>>,
    >,
    private_assessment_dispatch: agent_assessment_result::PrivateAssessmentDispatch,
    metaagent_events: crate::runtime::metaagent_event::MetaagentEventStore,
    metaagent_trace_subscriptions: crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
    connector_adapter_processes: crate::connector::ConnectorAdapterProcessPool,
    pending_provider_reloads: PendingProviderReloadStore,
    pending_interactions: PendingInteractionStore,
    provider_decisions_closed: tokio::sync::watch::Sender<bool>,
    /// Set when the kernel starts to stop (a restart or a hot reload): a card that ends from then on
    /// ended because of the stop, not because the owner or the clock decided.
    kernel_stopping: Arc<std::sync::atomic::AtomicBool>,
    browser_region_cards: Arc<std::sync::Mutex<BTreeSet<String>>>,
    handoff_claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
    git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore,
    completed_git_turn_snapshots: crate::git_observer::CompletedGitTurnSnapshotStore,
    workspace_live_sync_journal: crate::git_observer::WorkspaceLiveSyncJournal,
    remote_workspace_live_sync_invocations:
        Arc<Mutex<BTreeMap<String, RemoteWorkspaceLiveSyncInvocationState>>>,
    remote_extension_invocations: Arc<Mutex<BTreeMap<String, RemoteExtensionInvocationState>>>,
    remote_extension_cancellations: Arc<Mutex<std::collections::BTreeSet<String>>>,
    remote_home_extension_inflight:
        Arc<Mutex<BTreeMap<String, Vec<RemoteHomeExtensionInflightInvocation>>>>,
    remote_extension_manifest_retry_counts: Arc<Mutex<BTreeMap<String, u32>>>,
    agent_message_idempotency: Arc<Mutex<AgentMessageIdempotencyStore>>,
    agent_run_waiters: agent_run_waiters::AgentRunWaiters,
    runtime_tool_call_activity: RuntimeToolCallActivity,
    next_provider_process_gc_at_ms: Arc<AtomicU64>,
    next_agent_lifecycle_sweep_ms: Arc<AtomicU64>,
    task_settlement_revisions: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    agent_wakes: Arc<agent_wake_scheduler::AgentWakeMonitor>,
    vault_capture_claims: vault_command::CaptureClaims,
    relay_state: Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>,
    slice_private_relay_connectors: crate::transport::relay_client::SlicePrivateRelayConnectors,
    notification_inventory_projection: crate::runtime::projection::RemoteRelayInventoryProjectionStore,
    notification_source_probes: workflow_notification_source_probe::NotificationSourceProbes,
    /// Row 682: held while the kernel's presence source has a follower (`sync_kernel_presence_watch`).
    kernel_presence_watch:
        Arc<std::sync::Mutex<Option<crate::runtime::projection::RemoteInventoryWatch>>>,
    remote_prompt_projection_drains:
        remote_prompt_claim_runtime::RemotePromptProjectionDrainClaimStore,
    remote_prompt_projection_serial: Arc<remote_prompt_claim_runtime::RemotePromptProjectionSerialStore>,
    /// Rung on every Stop of a remote turn.
    remote_prompt_stopped: Arc<tokio::sync::Notify>,
    remote_prompt_recoveries: remote_prompt_claim_runtime::RemotePromptRecoveryClaimStore,
    remote_steer_receipt_reconciliations:
        Arc<std::sync::Mutex<BTreeSet<(String, String, String)>>>,
    /// The committed leased endings (session, prompt) one finisher is writing right now.
    remote_prompt_settlement_finishers: Arc<std::sync::Mutex<BTreeSet<(String, String)>>>,
    /// Committed leased endings whose end this kernel run already showed (git turn, completion
    /// message); each leaves when its record is finished.
    remote_prompt_endings_shown: Arc<std::sync::Mutex<BTreeSet<(String, String)>>>,
    agent_trigger_gateways: agent_trigger_gateway::AgentTriggerGatewayStore,
    workflow_publication_runtimes:
        crate::runtime::state::workflow_publication_runtime_lifecycle::WorkflowPublicationRuntimeProcessStore,
    project_environment_setups: Arc<crate::project_environment::SetupRuns>,
    environment_operations: Arc<crate::project_environment::EnvironmentOperations>,
    environment_operation_changes: crate::project_environment::OperationChanges,
}

#[derive(Debug, Clone)]
struct RemoteHomeExtensionInflightInvocation {
    context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
    metadata: crate::extension::RemoteExtensionInvocationMetadata,
}

#[derive(Debug, Clone)]
struct RemoteExtensionInvocationState {
    invocation_id: String,
    result: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
struct RemoteWorkspaceLiveSyncInvocationState {
    request_fingerprint: String,
    result: Option<RemoteWorkspaceLiveSyncInvocationResult>,
    completion_tx: tokio::sync::watch::Sender<Option<RemoteWorkspaceLiveSyncInvocationResult>>,
    finalized: bool,
}

#[derive(Debug, Default)]
struct AgentMessageIdempotencyStore {
    entries: BTreeMap<String, AgentMessageIdempotencyEntry>,
    order: VecDeque<String>,
}

#[derive(Debug, Clone)]
struct AgentMessageIdempotencyEntry {
    fingerprint: String,
    result: crate::transport::runtime_tools::RuntimeToolResult,
}

impl AgentMessageIdempotencyStore {
    const LIMIT: usize = 1_024;

    fn record(
        &mut self,
        operation_id: String,
        fingerprint: String,
        result: crate::transport::runtime_tools::RuntimeToolResult,
    ) {
        if !self.entries.contains_key(&operation_id) {
            self.order.push_back(operation_id.clone());
        }
        self.entries.insert(
            operation_id,
            AgentMessageIdempotencyEntry {
                fingerprint,
                result,
            },
        );
        while self.entries.len() > Self::LIMIT {
            if let Some(expired) = self.order.pop_front() {
                self.entries.remove(&expired);
            }
        }
    }
}

type RemoteWorkspaceLiveSyncInvocationResult = (
    crate::transport::runtime_tools::RuntimeToolResult,
    Vec<crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState>,
);

mod agent_config_owned_state;
mod agent_config_runtime_state;
mod agent_hidden_runtime_state;
mod agent_instructions_runtime_state;
mod agent_lifecycle_owned_state;
mod agent_model_choice;
mod agent_model_resolution;
mod agent_notification_ancestry;
mod agent_notification_app;
mod agent_notification_expiry;
mod agent_profile_compaction;
mod agent_profile_owned_state;
mod agent_profile_turn_end;
mod agent_release_notes;
mod agent_settings_change;
pub(crate) use agent_settings_change::{
    can_relaunch_run_with_held_credential, run_eligible_for_mid_turn_settings_swap,
    run_profile_is_stale_for_agent,
};
mod agent_settings_swap_runtime;
#[cfg(test)]
mod agent_trigger_address_tests;
mod agent_trigger_gateway;
mod agent_trigger_http;
mod agent_trigger_notification;
mod agent_trigger_notification_availability;
mod agent_trigger_runtime_state;
mod agent_trigger_visitor_agents;
mod agent_trigger_visitors;
mod agent_turn_actions_runtime_state;
mod agent_utility_runtime_state;
mod app_event_notifications;
mod attachment_owned_state;
mod browser_controller_action_cancellation_runtime_state;
mod browser_controller_action_execution_runtime_state;
mod browser_controller_compatibility_runtime_state;
mod kernel_presence_notifications;
mod notification_pane_status;
mod notification_subscriptions;
mod owner_action_notifications;
mod person_card_notifications;
mod run_finished_notifications;
mod usage_limit_interactions;
mod usage_limit_pace;
mod usage_limit_runtime;
mod usage_limit_stop_transitions;
mod usage_reset_runtime;
mod wake_driver;
mod watchers;
#[cfg(test)]
mod watchers_tests;
mod workflow_notification_source_probe;
pub(crate) use browser_controller_action_execution_runtime_state::BrowserControllerActionExecution;
mod browser_configuration_runtime_state;
mod browser_controller_runtime_state;
mod browser_download_cancellation_runtime_state;
mod browser_snapshot_observation_runtime_state;
mod browser_upload_runtime_state;
mod capability_owned_state;
mod decision_holder;
mod detached_provider_run_owned_state;
mod owned;
mod pending_runtime_state;
mod remote_agent_profile_runtime;
mod remote_profile_account_runtime;
mod room_browser_health;
pub(crate) use capability_grant_runtime::AppBindingApproval;
pub(crate) use decision_holder::ChildDecisionStatus;
use decision_holder::DecisionHolder;
pub(in crate::runtime) use pending_runtime_state::PendingInteractionResolution;
use pending_runtime_state::*;
pub(crate) use tool_dispatch::agent_wakes::WithdrawCardStatus;
mod held_remote_steer;
mod idle_provider_exit;
mod local_prompt_dispatch_runtime;
mod local_prompt_submission_owned_state;
mod managed_activity_persistence;
mod steer_delivery_notes;
mod stored_agent_model_resolution;
mod structured_prompt_dispatch;
pub(crate) use managed_activity_persistence::ManagedActivityObservation;
mod metaagent_event_owned_state;
mod metaagent_task_runtime_state;
pub(crate) use metaagent_task_runtime_state::parse_meta_slash_command;
mod active_prompt_steering;
mod external_command_authority;
mod gateway_requester;
mod project_runtime_state;
pub(crate) use project_runtime_state::{ManagedContextRegistrationFailure, RetainedProjects};
mod assistants;
mod prompt;
mod prompt_abort_settlement_runtime;
mod prompt_activity_owned_state;
mod prompt_cancellation_owned_state;
mod prompt_dispatch;
#[cfg(unix)]
mod prompt_reload_hold;
mod resource_register;
#[cfg(test)]
pub(crate) use assistants::arm_assistant_prewarm_prep_pause_for_test;
pub(crate) use assistants::DEFAULT_ASSISTANT;
mod room_pin;
mod session_activity_owned_state;
use external_command_authority::ExternalCommandAuthority;
mod claude_login_for_worker;
mod prompt_git_observer_runtime;
mod prompt_queue_owned_state;
mod prompt_transcript_owned_state;
mod provider;
mod provider_account_admission;
mod provider_account_authority;
mod provider_account_copy;
mod provider_account_copy_offer;
mod provider_account_copy_wait;
mod provider_focus_owned_state;
mod provider_launch_failure_runtime;
pub(crate) mod provider_launch_owned_state;
mod provider_launch_runtime;
mod provider_usage_owned_state;
mod vault_entry_copy;
pub(crate) use provider_launch_runtime::{PromptProviderStart, ProviderLaunchStartOutcome};
mod claude_setup_token_capture;
mod provider_liveness_runtime;
pub(in crate::runtime) use claude_setup_token_capture::{
    SetupTokenScan, CLAUDE_SETUP_TOKEN_COLUMNS, CLAUDE_SETUP_TOKEN_ROWS,
};
mod claude_setup_token_vault;
pub(in crate::runtime) use claude_setup_token_vault::ClaudeSetupTokenStoreOutcome;
mod provider_login_state;
pub(in crate::runtime) use provider_login_state::{
    ClaudeSetupTokenLogin, ClaudeSetupTokenVaultPrompt, OpenCodeConsoleKeyFingerprints,
    ProviderAuthProcessOperation, ProviderLoginProcessBackend, ProviderLoginProcessRecord,
    ProviderLoginProcessStore, PROVIDER_LOGIN_TIMEOUT_MS,
};
mod provider_history_runtime;
mod provider_mcp_continuation_runtime;
pub(crate) use provider_mcp_continuation_runtime::arms_catalog_reload;
mod claude_trust_card;
mod provider_mcp_task_continuation_runtime;
mod provider_output_pump_runtime;
mod provider_output_runtime;
mod provider_process_runtime_state;
pub(crate) use provider_process_runtime_state::*;
mod forwarded_peer_authority;
mod leased_profile_transition_runtime;
mod provider_auth_recovery;
#[cfg(test)]
mod provider_output_runtime_tests;
mod provider_prompt_failure_runtime;
mod provider_prompt_settlement_runtime;
mod provider_stall;
mod provider_substitute_runtime;
mod provider_turn_admission;
mod relay_peer_runtime_state;
#[cfg(test)]
pub(crate) use relay_peer_runtime_state::admission_cut;
mod remote_binding_refresh;
mod remote_completion_harvest;
mod remote_native_provider_launch;
mod remote_prompt_claim_runtime;
mod remote_prompt_dispatch_execution_runtime;
mod remote_prompt_dispatch_runtime;
mod remote_prompt_dispatch_settlement_runtime;
mod remote_prompt_ending_runtime;
mod remote_prompt_lifecycle_runtime;
mod remote_prompt_owned_state;
mod remote_prompt_projection_drain_runtime;
mod remote_prompt_receipt_reconciliation_runtime;
mod remote_prompt_stop_runtime;
mod remote_prompt_worker_submission_runtime;
mod remote_provider_failure_runtime;
#[cfg(test)]
mod remote_queue_advance_tests;
mod remote_worker_format;
mod restart_recovery_runtime;
mod worker_lease_trust;
pub(crate) use restart_recovery_runtime::is_internal_recovery_prompt_attachment;
mod agent_batch_runtime_state;
mod claude_token_checks;
mod claude_token_first_use;
mod provider_login_workflow;
mod runtime_interaction_owned_state;
#[cfg(test)]
pub(crate) use runtime_interaction_owned_state::access_popup_copy_for_tests;
pub(crate) use runtime_interaction_owned_state::interaction_waits;
pub(crate) use runtime_interaction_owned_state::{
    antigravity_native_permission_card, antigravity_native_question_card, InteractionSurface,
    LiveRoomInteraction,
};
mod account_join_state;
mod browser_input_log;
mod browser_region_card;
mod disk_pressure;
mod disk_usage;
mod in_flight_reads;
mod kernel_restart_gate;
mod kernel_restart_tool;
pub(crate) use kernel_restart_tool::kernel_restart_spec;
mod owner_vault;
mod process_wait_notices;
mod process_waits;
mod runtime_interaction_state;
mod runtime_notice_owned_state;
mod runtime_state_views;
mod runtime_vault_unlock_state;
#[cfg(test)]
pub(crate) use runtime_vault_unlock_state::VaultUnlockGuard;
mod session;
mod session_collaboration_state;
mod session_lifecycle_runtime_state;
mod session_lookup_state;
mod session_process_control;
mod slice_development_runtime_state;
mod slice_project_source;
mod slice_runtime_state;
pub(crate) use kernel_restart_gate::restart_refused;
mod vault_owner_gate;
mod vault_secret_request;
pub(crate) use vault_secret_request::{SecretRequest, VAULT_SECRET_OPERATION};
pub(crate) mod agent_install;
mod vault_carry_hold;
mod vault_creation;
pub(crate) mod vault_unlock_request;
mod vault_unlock_requests;
mod waiting_tool_call_handover;
pub(crate) use slice_runtime_state::SliceAgentRelaunchManifest;
#[cfg(unix)]
pub(crate) use waiting_tool_call_handover::WaitingToolCallHandover;
pub(in crate::runtime::state) use waiting_tool_call_handover::WaitingToolCallRegistration;
pub(crate) use waiting_tool_call_handover::{ActionCardRunner, WaitingToolCallKind};
mod kernel_browser_audience;
mod kernel_browser_command_error;
mod kernel_browser_downloads;
mod kernel_browser_exclusive;
mod kernel_browser_favicons;
mod kernel_browser_film;
mod kernel_browser_find;
mod kernel_browser_mirror;
mod kernel_browser_password_save;
mod kernel_browser_qr;
mod kernel_browser_receipts;
mod kernel_browser_reply;
mod kernel_browser_runtime;
mod kernel_browser_secret_runtime;
mod kernel_browser_state_wait;
mod kernel_browser_tool_ops;
mod kernel_browser_upload;
mod kernel_browser_vault_capture;
mod kernel_browser_wait;
mod owner_handoff_runtime;
pub(crate) use owner_handoff_runtime::{is_handoff_interaction_id, HANDOFF_OBLIGATION_KIND};
mod call_agent_failure;
mod call_agent_stall;
mod call_read;
mod call_room;
mod call_text_lock;
mod call_texts;
pub(crate) use call_texts::is_started_for_a_guest;
mod call_tools;
mod call_voice_notice;
pub(crate) mod calls_runtime;
mod declined_workspace_trust_runtime;
// Device events come only from the Linux device services.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
mod device_events;
#[cfg(test)]
mod device_events_tests;
pub(crate) mod device_runtime;
mod dictation_runtime;
#[cfg(test)]
mod file_copy_tool_tests;
mod kernel_computer_runtime;
#[cfg(test)]
mod leased_agent_deadline_rearm_tests;
#[cfg(test)]
mod leased_agent_deadline_tests;
mod leased_computer_runtime;
#[cfg(test)]
mod leased_computer_runtime_tests;
#[cfg(test)]
mod leased_failed_start_queue_tests;
#[cfg(test)]
mod leased_mid_turn_settings_tests;
#[cfg(test)]
mod leased_queue_ready_run_tests;
#[cfg(test)]
mod leased_worker_route_tests;
mod notes_runtime;
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
mod press_to_talk;
mod provider_turn_adoption;
#[cfg(test)]
mod saving_stopped_tests;
mod skills_catalog_runtime;
mod voice_runtime;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
mod wake_word;
pub(crate) use skills_catalog_runtime::control_capabilities;
pub(crate) use voice_runtime::PromptAnswer;
mod skills_dispatch;
mod skills_installed_inventory;
mod skills_native_inventory;
mod skills_receipt_outbox;
mod skills_remote;
mod skills_settled_worker_runs;
mod skills_subscription;
mod skills_turn_authority;
mod structured_provider_output_runtime;
mod terminal_runtime_state;
mod terminal_subscription_runtime;
mod tool_dispatch;
#[cfg(test)]
pub(crate) use tool_dispatch::extra_runtime_tool_specs_for_test;
pub(crate) use tool_dispatch::ui_command;
mod transport_runtime_state;
mod user_domain_access_runtime;
#[cfg(test)]
mod vault_leased_run_tests;

mod capability_grant_runtime;
mod workflow;
mod workflow_access_owned_state;
mod workflow_admin;
mod workflow_agent_owned_state;
mod workflow_artifact_request_runtime_state;
mod workflow_blocked_claim_retry;
mod workflow_claim_release;
mod workflow_code_request_runtime_state;
mod workflow_code_request_support;
mod workflow_completion_owned_state;
mod workflow_completion_snapshot_owned_state;
mod workflow_console_tool;
mod workflow_definition_owned_state;
mod workflow_definition_settings_owned_state;
mod workflow_dispatch;
mod workflow_endpoint_owned_state;
mod workflow_history_admission;
mod workflow_launch_owned_state;
mod workflow_node_owned_state;
mod workflow_output_tool;
mod workflow_prompt_dispatches;
mod workflow_prompt_queue_owned_state;
mod workflow_queue_durable;
mod workflow_responsible_prompt;
mod workflow_responsible_state;
mod workflow_run_help;
mod workflow_source_request_runtime_state;
use workflow_prompt_dispatches::*;
mod outside_agent_notification;
mod room_workflow_control_runtime_state;
mod workflow_gate_inputs;
mod workflow_gate_runtime;
mod workflow_notification_grants;
mod workflow_notification_peers;
mod workflow_notification_remote;
mod workflow_notification_router;
mod workflow_prompt_failure_owned_state;
pub(crate) mod workflow_publication_endpoint_runtime;
mod workflow_publication_owned_state;
pub(crate) mod workflow_publication_runtime_lifecycle;
mod workflow_query_owned_state;
mod workflow_registry_request_runtime_state;
mod workflow_request_runtime_state;
mod workflow_resume_owned_state;
mod workflow_run_request_runtime_state;
mod workflow_scheduling_owned_state;
mod workflow_start_alert;
mod workflow_tool;
mod workflow_turn_admin_owned_state;
mod workflow_turn_prompt_owned_state;

impl KernelRuntimeState {
    pub(crate) fn event_connection_registry(
        &self,
    ) -> &crate::event_connection::EventConnectionRegistry {
        &self.owned.event_connection_registry
    }

    #[allow(dead_code)]
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing new_with_owned_state operation signature and explicit context arguments"
    )]
    pub(crate) fn new_with_owned_state(
        app: Arc<Mutex<DaemonApp>>,
        config_projection: crate::runtime::projection::DaemonConfigProjectionStore,
        session_store: SessionStateStore,
        agent_store: AgentServiceStore,
        attachment_store: AttachmentServiceStore,
        provider_store: ProviderProcessServiceStore,
        provider_process_tracking: ProviderProcessTrackingStore,
        slice_store: crate::slice::SliceStore,
        session_projection: crate::runtime::projection::SessionStateProjectionStore,
        provider_run_projection: crate::runtime::projection::ProviderRunProjectionStore,
        operational_history_store: OperationalHistoryStore,
        durable_state_store: DurableKernelStateStore,
        prompt_state_owner: crate::runtime::prompt_state::PromptStateOwner,
        active_turns: ActiveTurnStore,
        prompt_activity: PromptActivityStore,
        prompt_workspace_claims: PromptWorkspaceClaimStore,
        structured_output_records: crate::app::provider_output::StructuredOutputRecordStore,
        terminal_stream: crate::terminal::TerminalStreamStore,
        workflow_design_events: WorkflowDesignEventStore,
        metaagent_events: MetaagentEventStore,
        workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    ) -> Self {
        let (
            external_provider_sessions,
            attached_provider_transcript_cursors,
            pty_output_signal,
            provider_account_profiles,
        ) = {
            let started = Instant::now();
            loop {
                if let Ok(app) = app.try_lock() {
                    break (
                        app.external_provider_session_index_store(),
                        app.attached_provider_transcript_cursor_store(),
                        app.pty_output_signal(),
                        app.provider_account_profile_registry(),
                    );
                }
                if started.elapsed() >= Duration::from_secs(5) {
                    panic!(
                        "KernelRuntimeState could not acquire the app lock for external provider session state during bootstrap"
                    );
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        Self::new_with_owned_state_and_lanes(
            app,
            ProviderRunOperationLanes::default(),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            external_provider_sessions,
            attached_provider_transcript_cursors,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            provider_account_profiles,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            pty_output_signal,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore::default(),
            workspace_coordinator,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing new_with_owned_state_and_lanes operation signature and explicit context arguments"
    )]
    pub(crate) fn new_with_owned_state_and_lanes(
        app: Arc<Mutex<DaemonApp>>,
        provider_runtime_lanes: ProviderRunOperationLanes,
        config_projection: crate::runtime::projection::DaemonConfigProjectionStore,
        session_store: SessionStateStore,
        agent_store: AgentServiceStore,
        attachment_store: AttachmentServiceStore,
        provider_store: ProviderProcessServiceStore,
        provider_process_tracking: ProviderProcessTrackingStore,
        external_provider_sessions: ExternalProviderSessionIndexStore,
        attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore,
        slice_store: crate::slice::SliceStore,
        session_projection: crate::runtime::projection::SessionStateProjectionStore,
        provider_run_projection: crate::runtime::projection::ProviderRunProjectionStore,
        operational_history_store: OperationalHistoryStore,
        durable_state_store: DurableKernelStateStore,
        provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
        prompt_state_owner: crate::runtime::prompt_state::PromptStateOwner,
        active_turns: ActiveTurnStore,
        prompt_activity: PromptActivityStore,
        prompt_workspace_claims: PromptWorkspaceClaimStore,
        structured_output_records: crate::app::provider_output::StructuredOutputRecordStore,
        pty_output_signal: crate::pty::PtyOutputSignal,
        terminal_stream: crate::terminal::TerminalStreamStore,
        workflow_design_events: WorkflowDesignEventStore,
        metaagent_events: MetaagentEventStore,
        metaagent_trace_subscriptions:
            crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
        workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    ) -> Self {
        let (
            kernel_resource_changes,
            completed_git_turn_snapshots,
            provider_process_projection,
            provider_launch_failure_retries,
            relay_state,
            slice_private_relay_connectors,
            notification_inventory_projection,
            legacy_workflow_history,
            agent_runtime_projection,
            app_control,
            managed_kernel_registration,
            managed_context_transfers,
            runtime_tool_call_activity,
            kernel_browser_host,
            dictation,
            device,
            calls,
            voice,
            sudo_windows,
            pending_agent_context_handoffs,
            room_terminals,
            agent_moves,
            room_setup,
            provider_catalog_projection,
            ui_surfaces,
            relay_registration,
        ) = {
            let started = Instant::now();
            loop {
                if let Ok(app) = app.try_lock() {
                    break (
                        app.kernel_resource_changes(),
                        app.completed_git_turn_snapshot_store(),
                        app.provider_process_projection_store(),
                        app.provider_launch_failure_retry_store(),
                        app.relay_client_state(),
                        app.connected_relays().slice_private,
                        app.remote_relay_inventory_projection_store(),
                        app.legacy_workflow_history_store(),
                        app.agent_runtime_projection_store(),
                        app.app_control_service(),
                        app.managed_kernel_registration(),
                        app.managed_context_transfer_store(),
                        app.runtime_tool_call_activity.clone(),
                        app.kernel_browser_host.clone(),
                        app.dictation.clone(),
                        app.device.clone(),
                        app.calls(),
                        app.voice.clone(),
                        app.sudo_window_projection(),
                        app.pending_agent_context_handoff_store(),
                        app.room_terminals(),
                        app.agent_moves.clone(),
                        app.room_setup.clone(),
                        app.provider_catalog_projection_store(),
                        app.ui_surfaces(),
                        app.relay_registration_source(),
                    );
                }
                if started.elapsed() >= Duration::from_secs(5) {
                    panic!("KernelRuntimeState could not acquire the app lock during bootstrap");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let event_config = config_projection.snapshot();
        durable_state_store
            .outside_mutate(
                crate::durable_state::agent_lifecycle::outside::Mutation::Identity {
                    kernel: event_config.daemon_id.clone(),
                    machine: event_config.host_machine_id.clone(),
                },
            )
            .expect("outside event identity must be durable before runtime admission");
        durable_state_store
            .outside_mutate(
                crate::durable_state::agent_lifecycle::outside::Mutation::Restart {
                    keep: kernel_access::grant_inboxes_to_keep(&durable_state_store)
                        .expect("access grants must be readable before runtime admission"),
                },
            )
            .expect("outside subscriptions must end when their home kernel restarts");
        agent_store
            .write()
            .bind_outside_events(durable_state_store.clone());
        room_terminals.bind_outside_events(durable_state_store.clone());
        call_text_lock::connect(&durable_state_store, &config_projection);
        let workspace_live_sync_journal =
            match crate::git_observer::WorkspaceLiveSyncJournal::restore_from_durable_state(
                &durable_state_store,
            ) {
                Ok(journal) => journal,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.workspace_live_sync",
                        "failed to restore workspace live sync journal",
                        serde_json::json!({
                            "error": error.to_string(),
                        }),
                    );
                    crate::git_observer::WorkspaceLiveSyncJournal::default()
                }
            };
        let publication_activation = Arc::new(publication_activation::PublicationActivation::new(
            config_projection
                .snapshot()
                .publication_control_state_root
                .is_some(),
        ));
        let config = config_projection.snapshot();
        if let Err(error) =
            crate::project_environment::remove_schema_1_state(&config.private_runtime_state_root())
        {
            crate::logging::warn_with_fields(
                "daemon.project_environment",
                "removing the schema 1 Project environments failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        let managed_activity_kernel_id = managed_kernel_registration
            .is_some()
            .then(|| config.daemon_id.clone());
        let managed_activity_transitions =
            managed_activity_persistence::ManagedActivityTransitionState::new(
                durable_state_store.clone(),
                managed_activity_kernel_id.clone(),
            );
        if let Err(error) = managed_activity_transitions.prepare() {
            crate::logging::error_with_fields(
                "managed_kernel.activity",
                "managed activity could not be restored before runtime admission",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        let managed_activity_mutation_lock = Arc::new(std::sync::Mutex::new(()));
        let managed_kernel_quiescence = managed_kernel_registration.as_ref().map(|_| {
            let kernel_id = config.daemon_id.clone();
            match ManagedKernelQuiescenceGate::restore(
                durable_state_store.clone(),
                kernel_id.clone(),
                Arc::clone(&managed_activity_mutation_lock),
                ) {
                Ok(gate) => gate,
                Err(error) => {
                    crate::logging::error_with_fields(
                        "managed_kernel.quiescence",
                        "durable provider admission fence could not be restored; admissions are closed",
                        serde_json::json!({
                            "kernel_id": kernel_id,
                            "error": error.to_string(),
                        }),
                    );
                    ManagedKernelQuiescenceGate::unavailable(
                        durable_state_store.clone(),
                        kernel_id,
                        Arc::clone(&managed_activity_mutation_lock),
                        error.to_string(),
                    )
                }
            }
        });
        let managed_kernel_quiescence_client =
            match crate::runtime::managed_kernel_quiescence::ManagedKernelQuiescenceClient::from_runtime(
                &config,
                managed_kernel_registration.as_ref(),
            ) {
                Ok(client) => client,
                Err(error) => {
                    crate::logging::error_with_fields(
                        "managed_kernel.quiescence",
                        "managed kernel quiescence transport is unavailable",
                        serde_json::json!({
                            "kernel_id": config.daemon_id,
                            "error": error.to_string(),
                        }),
                    );
                    None
                }
            };
        provider_store.set_managed_kernel_admission_gate(managed_kernel_quiescence.clone());
        let room_secret_observations = room_secret_observation::RoomSecretObservations::new(
            config
                .private_runtime_state_root()
                .join("room-observation-quarantine"),
            session_store
                .list_all_sessions()
                .into_iter()
                .filter(|session| {
                    config.room_environment_worker_binding.is_some()
                        || session_store
                            .room_environment_snapshot(session.id())
                            .is_ok()
                })
                .map(|session| {
                    config
                        .room_environment_worker_binding
                        .as_ref()
                        .map(|binding| binding.session_id.clone())
                        .unwrap_or_else(|| session.id().to_string())
                })
                .collect(),
        )
        .with_identity(&config.relay_private_key)
        .with_worker_room(
            config
                .room_environment_worker_binding
                .as_ref()
                .map(|binding| binding.session_id.clone()),
        );
        // MP-08 / MP-11 A09: capture only newly admitted, sanitized public rows.
        let projection_protection = room_secret_observations.clone();
        operational_history_store.set_public_history_projector(Arc::new(move |event| {
            projection_protection
                .public_history_document(event, event.public_history_owner_user_id.as_deref()?)
        }));
        let room_secret_observations =
            room_secret_observations.with_public_history(operational_history_store.clone());
        let (private_assessment_dispatch, person_inbox_changes) = {
            let started = Instant::now();
            loop {
                if let Ok(mut app) = app.try_lock() {
                    let dispatch = app
                        .private_assessment_dispatch
                        .get_or_insert_with(|| {
                            PrivateAssessmentDispatch::new(
                                config_projection.clone(),
                                durable_state_store.clone(),
                                room_secret_observations.clone(),
                            )
                        })
                        .clone();
                    break (dispatch, Arc::clone(&app.person_inbox_changes));
                }
                if started.elapsed() >= Duration::from_secs(5) {
                    panic!("KernelRuntimeState could not bind private assessment dispatch");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let environment_operation_changes = crate::project_environment::OperationChanges::new();
        let mut runtime = Self {
            external_command_authority: None,
            skills_catalog_caller: None,
            room_provider_origin: None,
            room_request_origin: None,
            terminal_caller: false,
            interaction_answerer: None,
            relay_peer_authority: None,
            forwarded_peer_binding: None,
            gateway_requester: None,
            job_router: None,
            #[cfg(test)]
            app_lock_wait_probe: None,
            #[cfg(test)]
            prompt_abort_flush_probe: None,
            #[cfg(test)]
            disk_volume_probe: None,
            #[cfg(test)]
            queue_promotion_exit_probe: None,
            #[cfg(test)]
            in_flight_inbox_deliveries: Arc::new(InboxDeliveryTracker::new()),
            app,
            provider_runtime_lanes,
            provider_history_appends: Default::default(),
            in_flight_reads: Default::default(),
            leased_agent_operations: leased_agent_operations::LeasedAgentOperations::default(),
            remote_binding_renewals: leased_agent_operations::LeasedAgentOperations::default(),
            detached_workflow_provider_launches: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            assistant_prewarm_claims: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            restart_recovery_dispatched: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            unknown_peer_follows: Default::default(),
            peer_spawns_in_flight: Default::default(),
            spawned_worktree_bases: Default::default(),
            file_transfers: Default::default(),
            folder_syncs: Default::default(),
            account_copy_waits: Default::default(),
            kernel_resource_changes,
            ui_surfaces,
            app_agent_prompts: Default::default(),
            peer_file_watches: Default::default(),
            created_peer_release: Default::default(),
            phone_sign_in_notices_read: Default::default(),
            unlinked_kernels: Default::default(),
            lifecycle_sweeps: Default::default(),
            slice_auth_inspections: Default::default(),
            sibling_windows: Default::default(),
            browser_input_log: Default::default(),
            peer_outcome_deliveries: Default::default(),
            peer_outcomes_owed_now: Default::default(),
            unpaired_peer_follow_settlements: Default::default(),
            task_work: Default::default(),
            trigger_firings: Default::default(),
            claude_session_grants: claude_permission_rules::StandingGrants::default(),
            terminal_input_grants: agent_grants::AgentGrants::default(),
            watched_process_grants: agent_grants::AgentGrants::default(),
            terminal_wake_driver: None,
            adopted_process_wake_driver: None,
            interaction_wake_driver: None,
            owner_wait_driver: None,
            job_wake_driver: None,
            managed_work_activity: None,
            owned: KernelRuntimeOwnedState {
                agent_deadline_edit: Arc::new(tokio::sync::Mutex::new(())),
                person_card_changes: Default::default(),
                agent_deadline_rearm: Arc::new(tokio::sync::Mutex::new(())),
                deadline_warnings_sent: Arc::default(),
                deadline_work_found: Arc::default(),
                provider_usage_refresher:
                    crate::runtime::provider_usage_refresh::ProviderUsageRefresher::for_kernel(
                        provider_account_profiles.clone(),
                        provider_run_projection.clone(),
                        session_projection.clone(),
                        config_projection.clone(),
                        Box::new({
                            let agents = agent_store.clone();
                            let profiles = provider_account_profiles.clone();
                            let config = config_projection.clone();
                            move || usage_limit_runtime::waited_for_accounts(&agents, &profiles, &config)
                        }),
                    ),
                app_control,
                dev_app_bindings: Default::default(),
                pending_app_inbox_settlements: Default::default(),
                critical_approval_passkeys:
                    critical_approval_passkey::CriticalApprovalPasskeys::new(
                        &config_projection.snapshot().user_config.credential_vault,
                    ),
                passkey_prompts: Arc::default(),
                kernel_access: Arc::new(std::sync::Mutex::new(
                    crate::runtime::kernel_access::AccessState {
                        // A handed-over run keeps its id: so does the owner's revoke of it.
                        #[cfg(unix)]
                        revoked_reach_runs: crate::hot_reload::take_revoked_reach_runs(),
                        ..Default::default()
                    },
                )),
                outside_waits: Default::default(),
                sudo_turns: sudo_windows.store(),
                forgotten_remote_machines: Default::default(),
                agent_auth_registrations: Default::default(),
                sudo_timers: Default::default(),
                pending_machine_acquires: Default::default(),
                sticky_conditional_tools: Default::default(),
                agent_install_attempts: Default::default(),
                agent_install_watchers: Default::default(),
                agent_install_contexts: Default::default(),
                agent_install_driver: Default::default(),
                sudo_timer_changes: Default::default(),
                sudo_verified_at: Default::default(),
                sudo_end_wakes: Default::default(),
                process_wait_notices: Default::default(),
                leased_sudo_grants: Default::default(),
                leased_sudo_fenced: Default::default(),
                config_projection,
                web_bot_auth: Default::default(),
                session_store,
                agent_store,
                attachment_store,
                provider_store,
                agent_moves,
                room_setup,
                provider_catalog_projection,
                pending_provider_launch_credentials: Arc::new(std::sync::Mutex::new(
                    BTreeMap::new(),
                )),
                pending_provider_launch_focus_generations: Arc::new(std::sync::Mutex::new(
                    BTreeMap::new(),
                )),
                trigger_resend_claims: Default::default(),
                workflow_provider_launch_lock: Arc::new(std::sync::Mutex::new(())),
                workflow_instance_provision_lock: Arc::new(std::sync::Mutex::new(())),
                workflow_entry_claims: workflow_queue_durable::WorkflowEntryClaims::default(),
                publication_activation,
                provider_process_tracking,
                provider_launch_failure_retries,
                external_provider_sessions,
                external_history_wake: Arc::new(tokio::sync::Notify::new()),
                attached_provider_transcript_cursors,
                slice_store,
                kernel_browser_host,
                film_lock_watch: Default::default(),
                app_sounds: crate::runtime::app_sound::AppSounds::default(),
                dictation,
                // Conversations talk on the same live voice engine as calls.
                voice_conversations: crate::voice::conversation::VoiceConversations::new(
                    Arc::clone(calls.live_voice_sessions()),
                    Arc::clone(&device),
                ),
                device,
                calls,
                messages: Arc::new(std::sync::RwLock::new(Arc::new(
                    crate::messages::MessagesService::new(
                        {
                            #[cfg(test)]
                            {
                                Arc::new(crate::messages::sms_backend::UnsupportedSmsBackend)
                            }
                            #[cfg(not(test))]
                            {
                                crate::messages::sms_backend::default_sms_backend()
                            }
                        },
                        Arc::new(durable_state_store.clone()),
                    ),
                ))),
                messages_changes: Arc::new(RuntimeChangeSignal::default()),
                voice,
                leased_computer_changes: Default::default(),
                leased_computer_grants: Default::default(),
                app_grant_epochs: Arc::default(),
                browser_controller_processes:
                    crate::runtime::browser_controller_process::BrowserControllerProcessStore::from_environment(),
                browser_import_admission:
                    crate::runtime::browser_import_admission::BrowserImportAdmission::default(),
                environment_execution_gates: Default::default(),
                human_control_task_waits: Default::default(),
                uncertain_leased_tasks: Default::default(),
                unconfirmed_prompts_shown: Default::default(),
                git_workspaces_seen: Default::default(),
                room_secret_observations,
                room_display_leases: Default::default(),
                kernel_browser_secret_observations: room_secret_observation::RoomSecretObservations::new(
                    config.private_runtime_state_root().join("kernel-browser/observations"),
                    BTreeSet::new(),
                ).with_identity(&config.relay_private_key),
                vault_payment_grants: Default::default(),
                vault_payment_asks: Default::default(),
                room_terminals,
                room_execs: Default::default(),
                disk_usage: Default::default(),
                active_file_operations: Default::default(),
                managed_context_transfers,
                computer_input_executions:
                    crate::runtime::computer_input_execution::ComputerInputExecutionStore::default(),
                goal_continuation_retries: Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                goal_first_messages: Default::default(),
                goal_continuation_retry_base_ms: Arc::new(AtomicU64::new(
                    agent_goal_runtime::DEFAULT_GOAL_CONTINUATION_RETRY_BASE_MS,
                )),
                settling_deadline_ms: Arc::new(AtomicU64::new(
                    provider_prompt_settlement_runtime::DEFAULT_SETTLING_DEADLINE_MS,
                )),
                unresponsive_turn_retries: Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                parent_failure_escalation_grace_ms: Arc::new(AtomicU64::new(
                    failed_turn_told::DEFAULT_PARENT_FAILURE_ESCALATION_GRACE_MS,
                )),
                room_browser_health_inflight: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
                next_room_browser_health_at_ms: Arc::new(AtomicU64::new(0)),
                room_environment_health_probes: Arc::new(room_environment_health::RoomEnvironmentHealthProbes::default()),
                browser_controller_generations: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
                session_projection,
                agent_runtime_projection,
                provider_run_projection,
                provider_process_projection,
                operational_history_store,
                transcript_history_append_lock: Arc::new(std::sync::Mutex::new(())),
                event_connection_registry:
                    crate::event_connection::EventConnectionRegistry::new(
                        durable_state_store.clone(),
                    ),
                durable_state_store,
                watcher_runs: Default::default(),
                managed_activity_transitions,
                managed_activity_mutation_lock,
                managed_kernel_quiescence,
                managed_kernel_quiescence_client,
                #[cfg(test)]
                managed_activity_before_record_pause: Arc::new(std::sync::Mutex::new(None)),
                #[cfg(test)]
                managed_activity_next_lock_probe: Arc::new(std::sync::Mutex::new(None)),
                #[cfg(test)]
                managed_activity_record_calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                #[cfg(test)]
                transport_pump_iterations: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                legacy_workflow_history,
                provider_account_profiles,
                relay_registration,
                provider_login_processes: ProviderLoginProcessStore::default(),
                provider_auth_recovery_runs: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
                claude_token_checks: Arc::default(),
                prompt_state_owner,
                active_turns,
                prompt_activity,
                provider_output_deadlines: ProviderOutputDeadlineStore::default(),
                provider_stalls: Arc::default(),
                prompt_workspace_claims,
                structured_output_records,
                pty_output_signal,
                terminal_stream,
                runtime_projection_changes: Arc::new(RuntimeChangeSignal::default()),
                skill_inventories: Arc::default(),
                installed_skill_inventories: Arc::default(),
                settled_worker_runs: Arc::default(),
                skill_receipts: Arc::default(),
                owner_view: Arc::new(owner_view::OwnerView::default()),
                person_inbox_changes,
                address_book: Arc::default(),
                contact_sync: Arc::default(),
                person_contacts: Arc::default(),
                saving_stopped_card: Arc::default(),
                person_doc: Arc::new(person_doc::PersonDocLive::new(
                    crate::person_assets::PersonAssetStore::new(config.person_asset_root()),
                )),
                workflow_design_events,
                workspace_coordinator,
                workspace_live_sync_coordinator: Arc::new(Mutex::new(
                    crate::io::ArtifactEditCoordinator::new(),
                )),
                workspace_live_sync_external_changes:
                    crate::io::ArtifactExternalChangeMonitor::default(),
                workspace_identity_monitor:
                    crate::runtime::workspace_identity_monitor::WorkspaceIdentityMonitor::default(),
                pending_agent_context_handoffs,
                pending_settings_notices: Default::default(),
                usage_limit_paces: Default::default(),
                usage_reset_watch: Default::default(),
                usage_limit_sends: Default::default(),
                usage_limit_send_ended: Default::default(),
                usage_limit_resume_failures: Default::default(),
                pending_mcp_continuations: PendingMcpContinuationStore::shared(),
                background_holds: Default::default(),
                private_assessment_results: Default::default(),
                private_work_results: private_assessment_dispatch.work_results.clone(),
                private_assessment_dispatch,
                native_bridge_turns: Default::default(),
                metaagent_events,
                metaagent_trace_subscriptions,
                connector_adapter_processes: crate::connector::ConnectorAdapterProcessPool::default(
                ),
                pending_provider_reloads: PendingProviderReloadStore::default(),
                pending_interactions: PendingInteractionStore::shared(),
                provider_decisions_closed: tokio::sync::watch::channel(false).0,
                kernel_stopping: Arc::default(),
                browser_region_cards: Arc::default(),
                handoff_claims: Arc::default(),
                git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore::default(),
                completed_git_turn_snapshots,
                workspace_live_sync_journal,
                remote_workspace_live_sync_invocations: Arc::new(Mutex::new(BTreeMap::new())),
                remote_extension_invocations: Arc::new(Mutex::new(BTreeMap::new())),
                remote_extension_cancellations: Arc::new(Mutex::new(
                    std::collections::BTreeSet::new(),
                )),
                remote_home_extension_inflight: Arc::new(Mutex::new(BTreeMap::new())),
                remote_extension_manifest_retry_counts: Arc::new(Mutex::new(BTreeMap::new())),
                agent_message_idempotency: Arc::new(Mutex::new(
                    AgentMessageIdempotencyStore::default(),
                )),
                agent_run_waiters: Default::default(),
                runtime_tool_call_activity,
                next_provider_process_gc_at_ms: Arc::new(AtomicU64::new(0)),
                next_agent_lifecycle_sweep_ms: Arc::new(AtomicU64::new(0)),
                task_settlement_revisions: Arc::default(),
                agent_wakes: Arc::new(agent_wake_scheduler::AgentWakeMonitor::new()),
                vault_capture_claims: Default::default(),
                relay_state,
                notification_inventory_projection,
                notification_source_probes: Default::default(),
                kernel_presence_watch: Default::default(),
                remote_prompt_projection_drains: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
                remote_prompt_projection_serial: Arc::default(),
                remote_prompt_stopped: Arc::default(),
                remote_prompt_recoveries: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
                remote_steer_receipt_reconciliations: Arc::new(std::sync::Mutex::new(
                    BTreeSet::new(),
                )),
                remote_prompt_settlement_finishers: Arc::default(),
                remote_prompt_endings_shown: Arc::default(),
                slice_private_relay_connectors,
                agent_trigger_gateways: Default::default(),
                workflow_publication_runtimes:
                    crate::runtime::state::workflow_publication_runtime_lifecycle::WorkflowPublicationRuntimeProcessStore::default(),
                project_environment_setups: crate::project_environment::SetupRuns::new(
                    &config.private_runtime_state_root(),
                    environment_operation_changes.clone(),
                ),
                environment_operations: crate::project_environment::EnvironmentOperations::new(
                    &config.private_runtime_state_root(),
                    environment_operation_changes.clone(),
                ),
                environment_operation_changes,
            },
        };
        runtime.link_work_to_managed_kernel();
        runtime.register_terminal_wake_driver();
        runtime.register_adopted_process_wake_driver();
        runtime.register_job_wake_driver();
        runtime.register_interaction_wake_driver();
        runtime.register_owner_wait_driver();
        runtime.register_usage_alert_observer();
        runtime
            .owned
            .provider_store
            .set_skill_prompt_bridge(skills_dispatch::bridge(&runtime));
        runtime.owned.record_managed_activity_transition();
        runtime.recover_sudo_notices();
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        if crate::runtime::builtin_apps::builtin_apps_dir().is_some() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let builtin_store = runtime.owned.durable_state_store.clone();
                let builtin_control = runtime.app_control().clone();
                let builtin_owner = runtime.owned.config_projection.local_owner_user_id();
                let builtin_rt = handle.clone();
                handle.spawn(async move {
                    crate::runtime::builtin_apps::ensure_builtin_apps_installed(
                        builtin_store,
                        builtin_control,
                        builtin_owner,
                        builtin_rt,
                    )
                    .await;
                });
            }
        }
        // Access grants are process-bound and never survive a kernel restart.
        runtime.retire_notification_grants_at_start();
        runtime
    }

    pub(crate) fn notify_external_history_poller(&self) {
        self.owned.external_history_wake.notify_one();
    }

    pub(crate) fn external_history_wake_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.owned.external_history_wake.notified()
    }

    #[cfg(test)]
    pub(crate) fn pending_provider_reload_for_test(&self, agent_id: &str) -> bool {
        self.owned
            .pending_provider_reloads
            .write()
            .contains_key(agent_id)
    }

    /// The lanes this runtime itself takes before it writes to a provider.
    #[cfg(test)]
    pub(crate) fn provider_runtime_lanes_for_test(&self) -> ProviderRunOperationLanes {
        self.provider_runtime_lanes.clone()
    }

    #[cfg(test)]
    pub(crate) fn observe_app_lock_wait_for_test(&mut self, probe: Arc<tokio::sync::Notify>) {
        self.app_lock_wait_probe = Some(probe);
    }

    pub(crate) async fn with_app_side_effect<R>(
        &self,
        operation: impl FnOnce(&mut DaemonApp) -> R,
    ) -> R {
        #[cfg(test)]
        if let Some(probe) = &self.app_lock_wait_probe {
            probe.notify_one();
        }
        let holder = crate::runtime::app_lock::operation_name(&operation);
        let (result, dispatches) = {
            let mut app =
                crate::runtime::app_lock::lock_app_instrumented(&self.app, "kernel_runtime_state")
                    .await;
            let held = crate::runtime::app_lock::mark_holder(holder);
            let result = operation(&mut app);
            drop(held);
            let dispatches = app.take_deferred_workflow_remote_prompt_dispatches();
            (result, dispatches)
        };
        self.spawn_deferred_workflow_remote_prompt_dispatches(dispatches);
        result
    }

    pub(crate) async fn with_app_side_effect_blocking<R, F>(
        &self,
        operation: F,
    ) -> Result<R, DaemonError>
    where
        F: FnOnce(&mut DaemonApp) -> Result<R, DaemonError> + Send + 'static,
        R: Send + 'static,
    {
        let app = Arc::clone(&self.app);
        #[cfg(test)]
        let probe = self.app_lock_wait_probe.clone();
        let (result, dispatches) = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(probe) = probe {
                probe.notify_one();
            }
            let holder = crate::runtime::app_lock::operation_name(&operation);
            let mut app = app.blocking_lock();
            let held = crate::runtime::app_lock::mark_holder(holder);
            let result = operation(&mut app);
            drop(held);
            let dispatches = app.take_deferred_workflow_remote_prompt_dispatches();
            (result, dispatches)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "run blocking kernel app side effect",
            message: error.to_string(),
        })?;
        self.spawn_deferred_workflow_remote_prompt_dispatches(dispatches);
        result
    }

    pub(crate) fn provider_usage_refresher(
        &self,
    ) -> &Arc<crate::runtime::provider_usage_refresh::ProviderUsageRefresher> {
        &self.owned.provider_usage_refresher
    }

    pub(crate) fn provider_account_profile_registry(
        &self,
    ) -> &crate::account_profile::ProviderAccountProfileRegistry {
        &self.owned.provider_account_profiles
    }

    pub(crate) fn operational_history_store(&self) -> &crate::history::OperationalHistoryStore {
        &self.owned.operational_history_store
    }

    pub(crate) fn usage_agent_and_session_labels(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> (Option<String>, Option<String>) {
        let session_alias = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| session.alias().map(str::to_string));
        let agent_label = self
            .owned
            .agent_store
            .get_agent(agent_id)
            .ok()
            .map(|agent| {
                agent
                    .alias()
                    .filter(|alias| !alias.trim().is_empty())
                    .unwrap_or_else(|| agent.agent_ref())
                    .to_string()
            });
        (session_alias, agent_label)
    }

    pub(crate) fn provider_account_authority_owner_user_id(
        &self,
        runtime_owner_user_id: &str,
    ) -> String {
        crate::account_profile::provider_account_authority_owner_user_id(
            &self.owned.config_projection.snapshot(),
            runtime_owner_user_id,
        )
    }

    pub(in crate::runtime) fn provider_login_kernel_id(&self) -> String {
        self.owned.config_projection.snapshot().daemon_id
    }

    pub(in crate::runtime) fn config_projection_snapshot(&self) -> crate::config::DaemonConfig {
        self.owned.config_projection.snapshot()
    }

    pub(in crate::runtime) fn current_cloud_enrollment(&self) -> Option<(String, String, String)> {
        let cloud = self.owned.config_projection.snapshot().cloud_relay?;
        let credential = cloud.kernel_credential.filter(|v| !v.trim().is_empty())?;
        if cloud.api_url.trim().is_empty() || cloud.account_id.trim().is_empty() {
            return None;
        }
        Some((cloud.api_url, cloud.account_id, credential))
    }

    pub(in crate::runtime) fn provider_login_process_store(&self) -> &ProviderLoginProcessStore {
        &self.owned.provider_login_processes
    }

    fn try_with_app_side_effect<R>(
        &self,
        operation: impl FnOnce(&mut DaemonApp) -> R,
    ) -> Option<R> {
        let can_spawn_dispatches = tokio::runtime::Handle::try_current().is_ok();
        let (result, dispatches) = {
            let holder = crate::runtime::app_lock::operation_name(&operation);
            let mut app = self.app.try_lock().ok()?;
            let held = crate::runtime::app_lock::mark_holder(holder);
            let result = operation(&mut app);
            drop(held);
            let dispatches = if can_spawn_dispatches {
                app.take_deferred_workflow_remote_prompt_dispatches()
            } else {
                Vec::new()
            };
            (result, dispatches)
        };
        self.spawn_deferred_workflow_remote_prompt_dispatches(dispatches);
        Some(result)
    }

    fn spawn_deferred_workflow_remote_prompt_dispatches(
        &self,
        dispatches: Vec<crate::app::KernelRemotePromptDispatch>,
    ) {
        for dispatch in dispatches {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
    }

    async fn append_agent_durable_event(
        &self,
        kind: &'static str,
        agent: &crate::agent::AgentInstance,
        capability_name: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.record_agent_durable_event(kind, agent, capability_name)
    }

    fn record_agent_durable_event(
        &self,
        kind: &'static str,
        agent: &crate::agent::AgentInstance,
        capability_name: Option<&str>,
    ) -> Result<(), DaemonError> {
        #[cfg(test)]
        crate::agent::agent_write_hook::run(agent.id());
        self.owned.durable_state_store.append_event(
            kind,
            Some(agent.id().to_string()),
            serde_json::json!({
                "agent": agent,
                "capability_name": capability_name,
            }),
        )?;
        Ok(())
    }

    async fn append_session_durable_event(
        &self,
        kind: &'static str,
        session: &crate::session::RuntimeSession,
        reason: &'static str,
    ) -> Result<(), DaemonError> {
        if kind == "session.deleted" {
            self.owned
                .durable_state_store
                .persist_session_deleted(session, reason)?;
            return Ok(());
        }
        if kind == "session.updated" && reason == "workflow" {
            self.owned
                .persist_workflow_runtime_session(session.id(), reason)?;
            return Ok(());
        }
        let session = session.durable_runtime_snapshot();
        self.owned.durable_state_store.append_event(
            kind,
            Some(session.id().to_string()),
            serde_json::json!({
                "session": &session,
                "reason": reason,
            }),
        )?;
        Ok(())
    }

    pub(crate) async fn capability_context(
        &self,
        session_id: &str,
        attachment_id: &str,
        capability: &'static str,
    ) -> Result<CapabilityRuntimeSnapshot, DaemonError> {
        self.owned
            .capability_context(session_id, attachment_id, capability)
    }
}

#[derive(Debug, Default)]
pub(crate) struct RuntimeChangeSignal {
    sequence: AtomicU64,
    notify: Notify,
}

impl RuntimeChangeSignal {
    pub(crate) fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub(crate) fn record_change(&self) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }

    pub(crate) async fn wait_for_change_after(&self, sequence: u64) {
        if self.sequence() != sequence {
            return;
        }
        let notified = self.notify.notified();
        if self.sequence() != sequence {
            return;
        }
        notified.await;
    }
}

pub(crate) struct CapabilityRuntimeSnapshot {
    pub(crate) workspace_id: String,
    pub(crate) worktree_root: std::path::PathBuf,
    pub(crate) workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    pub(crate) operational_history_store: crate::history::OperationalHistoryStore,
    pub(crate) operational_artifact_root: std::path::PathBuf,
    pub(crate) operational_artifact_index_path: std::path::PathBuf,
    pub(crate) history_archive_enabled: bool,
}

#[cfg(test)]
mod runtime_change_signal_tests {
    use super::RuntimeChangeSignal;
    use std::time::Duration;

    #[tokio::test]
    async fn runtime_change_signal_wakes_waiters() {
        let signal = std::sync::Arc::new(RuntimeChangeSignal::default());
        let sequence = signal.sequence();
        let waiter = {
            let signal = std::sync::Arc::clone(&signal);
            tokio::spawn(async move {
                signal.wait_for_change_after(sequence).await;
            })
        };

        signal.record_change();

        tokio::time::timeout(Duration::from_millis(100), waiter)
            .await
            .expect("change waiter should wake")
            .expect("wait task should complete");
    }

    #[tokio::test]
    async fn runtime_change_signal_returns_when_sequence_already_changed() {
        let signal = RuntimeChangeSignal::default();
        let sequence = signal.sequence();
        signal.record_change();

        tokio::time::timeout(
            Duration::from_millis(100),
            signal.wait_for_change_after(sequence),
        )
        .await
        .expect("changed sequence should not wait");
    }
}

#[cfg(test)]
mod workspace_live_sync_external_change_notice_tests;

// Exercise the actual post-lock worker submission seam from caller contract tests.
#[cfg(test)]
impl KernelRuntimeState {
    pub(crate) async fn submit_remote_prompt_to_worker_for_test(
        &self,
        dispatch: &mut crate::app::KernelRemotePromptDispatch,
    ) -> Result<String, DaemonError> {
        self.owned.mark_active_prompt_delivery(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )?;
        remote_prompt_worker_submission_runtime::submit_remote_prompt_to_worker_with_binding_refresh(
            self, dispatch, dispatch.prompt.clone(), Vec::new(),
        ).await
        .map(|run| run.expect("the prompt was relayed"))
    }
}

mod created_peers;
mod peer_agent_follow;
pub(crate) use peer_agent_follow::peer_source_stamp;
pub(crate) mod peer_agent_inbound;
pub(crate) use peer_agent_inbound::peer_message_stamp;
pub(crate) mod peer_agent_outbound;
mod peer_rooms;
mod room_cards;
use room_cards::AgentInteractionAnswer;
mod room_agent_admission;

mod agent_assessment_result;
mod agent_delegation_runtime;
pub(crate) use agent_assessment_result::PrivateAssessmentDispatch;
mod agent_deadline_notices;
mod agent_deadline_runtime;
mod agent_deadline_status;
mod leased_agent_deadline_rearm;
mod provider_terminal_pane;
mod spawned_agent_facts;
pub(crate) use spawned_agent_facts::SpawnedAgentFacts;
mod agent_delivery_settlement;
pub(crate) mod agent_finished_cleanup;
mod agent_goal_context;
mod agent_goal_migration;
mod agent_goal_native_approval;
mod agent_goal_runtime;
pub(crate) use agent_goal_runtime::GoalControlInput;
mod agent_inbox_delivery;
mod agent_inbox_inline;
mod agent_inbox_leased_steer;
mod agent_inbox_sender;
mod agent_inbox_wake_text;
mod agent_leased_process_home;
mod agent_leased_process_receipts;
mod agent_leased_process_worker;
mod agent_lifecycle_runtime;
pub(crate) use agent_lifecycle_runtime::earlier_turn_id_refusal;
#[cfg(test)]
mod agent_membership_read_tests;
mod agent_parent_runtime;
mod agent_queued_messages;
mod agent_run;
#[cfg(test)]
mod agent_run_test_support;
mod agent_run_waiters;
mod agent_spawn_prompt;
mod agent_subtree_cascade;
pub(crate) use agent_run::WorkerCaller;
pub(crate) use agent_run_waiters::WorkerEnd;
mod agent_task_completion;
mod agent_tree_runtime;
mod background_answer_turn;
mod background_hold;
mod child_finish_window;
mod child_finished_event;
mod failed_turn_told;

mod adopted_process_wake;
mod agent_blocked_task;
#[cfg(test)]
mod agent_delivery_recovery_tests;
mod agent_gone_announcement;
#[cfg(test)]
mod agent_inbox_brief_tests;
mod agent_issued_cancel;
mod agent_owner_cancellation;
mod agent_process_group;
mod agent_process_output;
mod agent_process_watch;
#[cfg(test)]
mod agent_reply_tests;
#[cfg(test)]
mod agent_start_retry_tests;
mod agent_task_cancellation;
#[cfg(test)]
mod agent_task_cancellation_sweep_tests;
mod agent_task_failure;
mod agent_task_human_control_wait;
mod agent_task_owner_interactions;
mod agent_task_owner_resolution;
mod agent_task_projection;
mod agent_task_settlement;
mod agent_trigger_firings;
#[cfg(test)]
mod agent_turn_task_tests;
mod agent_wait_rows;
mod agent_wake_cancellation;
mod agent_wake_scheduler;
mod agent_workflow_tasks;
mod agent_working_question;
mod agent_workspace_loss;
mod card_action_state;
#[cfg(test)]
mod idle_agent_load_tests;
mod interaction_wake;
mod leased_background_hold;
mod leased_task_connectivity;
mod leased_worker_stop_obligation;
mod lifecycle_sweep_flight;
#[cfg(test)]
mod lifecycle_sweep_load_tests;
#[cfg(test)]
mod peer_gone_tests;
#[cfg(test)]
mod pump_stall_tests;
#[cfg(test)]
mod resident_room_scan_tests;
mod room_dispatch_obligation;
mod slice_auth_inspection;
mod stranded_agent;
mod supervision_step;
mod task_work_flight;
mod terminal_wake;
mod terminal_wake_worker;
mod turn_start_waits;
#[cfg(test)]
mod workflow_blocked_claim_retry_tests;
// MD-3: typed internal seam for display integration; public protocol remains coordinator-owned.
pub(crate) use kernel_browser_runtime::{
    listed_once_loaded, KernelBrowserDisplayRequest, KernelBrowserPushCredit,
};

#[cfg(test)]
type DiskVolumeProbe = fn(&std::path::Path) -> Option<(u64, u64, u64)>;

#[cfg(test)]
pub(crate) use managed_activity_persistence::ManagedActivityCounts;
