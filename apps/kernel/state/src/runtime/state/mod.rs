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

pub mod agent_auth;
pub mod agent_result;
pub mod locked_turn;
pub mod remote_spoken;
pub mod service_parity_tools;
pub mod workspace_live_sync;
use workspace_live_sync::*;
pub mod workspace_live_sync_workspace_context;
use workspace_live_sync_workspace_context::*;
pub mod agent_move_abort;
pub mod agent_move_composition;
#[cfg(test)]
pub mod agent_move_launch_tests;
pub mod agent_move_peer;
pub mod agent_move_preflight;
pub mod agent_move_queue;
pub mod agent_move_runtime;
pub mod agent_move_slices;
pub mod agent_move_source;
pub mod agent_move_status;
pub mod agent_move_target;
pub mod agent_move_transport;
pub mod context_handoff;
pub mod failed_request_owned_state;
pub mod native_prompt_handoff;
use crate::local::SettingsApplies;
pub use agent_model_choice::Source as ModelSource;
pub use agent_settings_change::{SettingsContext, SettingsOrigin};
#[cfg(unix)]
pub use agent_settings_swap_runtime::HeldSettingsSwap;
use context_handoff::PendingAgentContextHandoff;
pub use context_handoff::PendingAgentContextHandoffStore;
pub mod agent_texts;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_account_runtime;
pub mod app_agent_prompt_card;
pub mod app_agent_remote_prompt;
pub mod app_agent_rules_runtime;
pub mod app_automation_owned_state;
pub mod app_state_ext;
pub use app_state_ext::DaemonAppStateExt;
pub mod slice_execution_port;
pub use slice_execution_port::{
    register_slice_execution_port, SliceExecutionPort, SlicePortFuture,
};
pub mod app_connection_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_control_requests;
pub mod app_dev_runtime;
pub mod app_event_delivery_owned_state;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_event_routing_runtime;
pub mod app_sound_runtime;
pub mod appearance_tools;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub use app_event_routing_runtime::{
    Acting, ConnectionView, RouteSpec, RouteView, RoutingError, RoutingScope, TargetView,
};
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_event_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_inbox_runtime;
pub mod app_runtime_state;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_set_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_wake_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod workflow_publication_app_copy;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod workflow_publication_apps_runtime;
#[cfg(any(test, feature = "test-support"))]
pub use provider_account_copy_wait::COPY_RETRY_INTERVAL;
#[cfg(all(
    any(test, feature = "test-support"),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub use workflow_publication_app_copy::fixture_copy_request_id;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_deployment_consent_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_file_pick_runtime;
pub mod app_folder_grants_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_foreground_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_host_runtime;
pub mod app_oauth_presentation;
pub mod app_request_card;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_validation_pump_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_view_inspection;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_view_runtime;
pub mod computer_secret_input_runtime_state;
pub mod config_runtime_state;
pub mod critical_approval_passkey;
pub mod kernel_access;
#[cfg(any(test, feature = "test-support"))]
pub use kernel_access::force_open_access_decision_error_for_test;
pub use kernel_access::reach;
pub use kernel_access::AccessSubmission;
pub use kernel_access::{is_agent_messages_write, is_decided_by_agent_switches, is_sms_send};
pub mod outside_events;
use outside_events::InteractionPhase;
pub use outside_events::{is_outside_event_request, source_not_available, OutsideWaitGuard};
pub mod environment_tools;
pub mod file_copy_tool;
pub mod file_watch_runtime;
pub mod job_compute;
pub mod job_router_port;
#[cfg(any(test, feature = "test-support"))]
pub use job_compute::stand_in_kernel;
pub use job_router_port::JobRouterPort;
pub mod archived_rooms;
pub mod archived_rooms_tools;
pub mod card_call;
pub mod job_kernel_access;
pub mod jobs;
pub mod kernel_enrollment;
pub use kernel_enrollment::is_kernel_enrollment_decision;
pub mod leased_agent_file_serve;
pub mod machine_acquisition;
pub mod owner_wait;
pub use machine_acquisition::{is_machine_acquisition_decision, AcquisitionHold, Approval};
pub mod folder_sync_runtime;
pub mod machine_files_runtime;
pub use file_watch_runtime::{FileWatchPermit, RemoteFileWatch};
pub mod machine_files_tools;
pub mod messages_runtime;
pub mod slice_home_pin;
pub use slice_home_pin::provisioned_slice_home;
pub mod provider_login_vault;
pub mod remote_jobs;
pub mod sudo;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod user_app_view_runtime;
pub use user_app_view_runtime::assistant_app_view_request;
pub mod vault_command;
pub use vault_command::HomeVaultCaptureAnswer;
pub mod vault_generate;
pub mod vault_use;
pub mod visual;
pub mod visual_preview;
pub mod voice_slices_tools;
pub use agent_process_watch::{WatchedHandover, WatchedProcessTransfer};
pub use call_read::CALL_TEXT_ROW;
pub use call_room::room_keeps;
pub use card_action_state::APPROVE_CHOICE_ID;
#[cfg(any(test, feature = "test-support"))]
pub use critical_approval_passkey::critical_approval_audit_payload;
pub use jobs::JobHandover;
#[cfg(any(test, feature = "test-support"))]
pub use sudo::leased::LEASED_SUDO_PEER_PROTOCOL_VERSION;
pub use sudo::SudoWindowProjection;
#[cfg(any(test, feature = "test-support"))]
pub use sudo::SUDO_WINDOW_LENGTH_FOR_TEST;
pub use sudo::{is_sudo_control, is_sudo_prompt, sudo_request_forbidden, sudo_window_minutes};
pub use sudo::{sudo_arguments, LimitGrant, RequestedRaise};
pub mod passkey_prompts;
pub use passkey_prompts::INTERACTION_CLOSED;
#[cfg(any(test, feature = "test-support"))]
pub use passkey_prompts::PASSKEY_ALREADY_ANSWERED;
pub mod address_book;
pub mod contact_sync;
pub mod legacy_room_owner;
pub mod metadata_utility_scratch;
pub mod native_catalog_refresh;
pub mod owner_context_review;
pub mod owner_view;
pub mod person_contacts;
pub mod person_doc;
pub mod phone_sign_ins;
pub mod project_environment;
pub mod project_environment_check;
pub mod project_environment_draft;
pub mod project_environment_registrations;
pub mod project_environment_remote_setup;
pub mod project_environment_transfer;
pub mod project_prompt_promotion;
pub mod provider_output_deadline_store;
pub mod provider_reload;
pub mod room_computer_readiness;
#[cfg(test)]
pub mod room_computer_readiness_tests;
pub use provider_output_deadline_store::ProviderOutputDeadlineStore;
pub use provider_reload::*;
pub mod browser_import_consent;
pub mod browser_import_execution_gate;
#[cfg(test)]
pub mod computer_hold_tests;
pub mod environment_execution_gate;
pub mod event_delivery_runtime_state;
pub mod human_browser_action_runtime_state;
pub mod human_environment_action_runtime_state;
pub mod leased_agent_operations;
pub mod managed_activity_runtime_state;
pub mod managed_file_activity;
pub mod managed_kernel_quiescence_state;
pub use managed_kernel_quiescence_state::{
    ManagedKernelAdmissionGuard, ManagedKernelQuiescenceChallenge, ManagedKernelQuiescenceGate,
    ManagedKernelQuiescenceOutcome,
};
pub mod agent_grants;
pub mod browser_h264_runtime;
pub mod claude_permission_rules;
pub mod native_provider_server;
pub mod provider_launch_defaults_owned_state;
pub mod provider_relaunch_runtime;
pub mod provider_reload_pending_runtime;
pub mod provider_run_read_state;
pub mod public_history;
pub mod publication_activation;
pub mod room_browser_artifact;
pub mod room_browser_controller;
pub mod room_browser_controller_admission;
pub mod room_browser_manifest_sync;
pub mod room_browser_start_failure;
pub mod room_computer_access;
pub mod room_computer_observation;
pub mod room_display;
pub mod room_environment_health;
pub mod room_environment_placement;
pub mod room_environment_state;
pub mod room_exec_place_runtime_state;
pub mod room_exec_runtime_state;
pub mod room_screenshot;
pub mod room_secret_observation;
pub mod room_setup_git;
pub mod room_setup_publish;
pub mod room_setup_runtime;
pub mod room_shared_display;
pub mod room_terminal_runtime_state;
pub mod runtime_tool_call_activity;
pub mod usage_snapshot;
pub mod visible_region_capture;
pub mod web_bot_auth_runtime;
pub use runtime_tool_call_activity::RuntimeToolCallActivity;

/// Tracks in-flight inbox delivery attempts by event sequence so a concurrent caller that loses
/// durable admission can wait briefly for the winner's receipt without holding any lock over I/O.
#[derive(Default)]
pub struct InboxDeliveryFlights {
    active:
        std::sync::Mutex<std::collections::HashMap<u64, (usize, tokio::sync::watch::Sender<bool>)>>,
}

pub struct InboxDeliveryFlightGuard {
    flights: Arc<InboxDeliveryFlights>,
    sequences: Vec<u64>,
}

impl Drop for InboxDeliveryFlightGuard {
    fn drop(&mut self) {
        let mut active = self
            .flights
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for sequence in &self.sequences {
            if let Some((count, tx)) = active.get_mut(sequence) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    let _ = tx.send(true);
                    active.remove(sequence);
                }
            }
        }
    }
}

impl InboxDeliveryFlights {
    pub fn enter(
        self: &Arc<Self>,
        sequences: impl IntoIterator<Item = u64>,
    ) -> InboxDeliveryFlightGuard {
        let mut unique = Vec::new();
        for sequence in sequences {
            if !unique.contains(&sequence) {
                unique.push(sequence);
            }
        }
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for &sequence in &unique {
            active
                .entry(sequence)
                .and_modify(|(count, _)| *count += 1)
                .or_insert_with(|| (1, tokio::sync::watch::channel(false).0));
        }
        InboxDeliveryFlightGuard {
            flights: Arc::clone(self),
            sequences: unique,
        }
    }

    pub async fn wait_for(&self, sequence: u64, timeout: std::time::Duration) {
        let rx = {
            let active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            active.get(&sequence).map(|(_, tx)| tx.subscribe())
        };
        let Some(mut rx) = rx else {
            return;
        };
        let _ = tokio::time::timeout(timeout, rx.wait_for(|finished| *finished)).await;
    }
}

#[cfg(any(test, feature = "test-support"))]
struct InboxAttemptPause {
    sequence: Option<u64>,
    reached: tokio::sync::oneshot::Sender<u64>,
    resume: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct InboxDeliveryTracker {
    pub in_flight: std::sync::atomic::AtomicUsize,
    pub done: tokio::sync::watch::Sender<u64>,
    pause_before_attempt: std::sync::Mutex<Option<InboxAttemptPause>>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct InboxDeliveryGuard {
    pub tracker: Arc<InboxDeliveryTracker>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for InboxDeliveryGuard {
    fn drop(&mut self) {
        self.tracker
            .in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.tracker.done.send_modify(|seq| *seq += 1);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Default for InboxDeliveryTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl InboxDeliveryTracker {
    pub fn new() -> Self {
        let (done, _) = tokio::sync::watch::channel(0u64);
        Self {
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            done,
            pause_before_attempt: std::sync::Mutex::new(None),
        }
    }

    pub fn track(self: &Arc<Self>) -> InboxDeliveryGuard {
        self.in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        InboxDeliveryGuard {
            tracker: Arc::clone(self),
        }
    }

    pub async fn wait_until_idle(&self) {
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

    /// Pauses the next inbox delivery call right before durable attempt admission for `sequence`
    /// (or any sequence when `None`), returning `(reached, release)`.
    pub fn pause_next_attempt(
        &self,
        sequence: Option<u64>,
    ) -> (
        tokio::sync::oneshot::Receiver<u64>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        *self
            .pause_before_attempt
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(InboxAttemptPause {
            sequence,
            reached: reached_tx,
            resume: resume_rx,
        });
        (reached_rx, resume_tx)
    }

    pub async fn pause_before_attempt(&self, sequence: u64) {
        let pause = {
            let mut slot = self
                .pause_before_attempt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let matches = slot
                .as_ref()
                .is_some_and(|armed| armed.sequence.is_none_or(|target| target == sequence));
            if matches {
                slot.take()
            } else {
                None
            }
        };
        if let Some(pause) = pause {
            let _ = pause.reached.send(sequence);
            let _ = pause.resume.await;
        }
    }
}

#[derive(Clone)]
pub struct KernelRuntimeState {
    pub external_command_authority: Option<ExternalCommandAuthority>,
    pub skills_catalog_caller: Option<(
        crate::runtime::command::KernelCommandSource,
        crate::runtime::command::KernelCaller,
    )>,
    pub room_provider_origin: Option<(String, String)>,
    pub room_request_origin: Option<(String, LocalDaemonRequest)>,
    /// MP-08 / MP-11: the transport admitted this command from a terminal
    /// (local token or relay client), not from a granted or launched agent.
    pub terminal_caller: bool,
    pub interaction_answerer: Option<crate::runtime::command::KernelCaller>,
    pub forwarded_answering_assistant: Option<String>,
    pub relay_peer_authority: Option<crate::runtime::relay_peer_authority::RelayPeerAuthority>,
    pub forwarded_peer_binding: Option<forwarded_peer_authority::ForwardedPeerBinding>,
    pub gateway_requester: Option<gateway_requester::GatewayRequester>,
    pub job_router: Option<Arc<dyn JobRouterPort>>,
    pub remote_spoken: Arc<remote_spoken::Service>,
    /// The device event loop can create the first assistant through the existing session lanes.
    pub talk_sessions: Option<Arc<crate::runtime::session_actor::SessionRuntime>>,
    #[cfg(any(test, feature = "test-support"))]
    pub app_lock_wait_probe: Option<Arc<tokio::sync::Notify>>,
    #[cfg(any(test, feature = "test-support"))]
    pub prompt_abort_flush_probe:
        Option<Arc<prompt_abort_settlement_runtime::PromptAbortFlushProbe>>,
    #[cfg(any(test, feature = "test-support"))]
    pub disk_volume_probe: Option<DiskVolumeProbe>,
    #[cfg(any(test, feature = "test-support"))]
    pub queue_promotion_exit_probe: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    #[cfg(any(test, feature = "test-support"))]
    pub in_flight_inbox_deliveries: Arc<InboxDeliveryTracker>,
    pub inbox_delivery_flights: Arc<InboxDeliveryFlights>,
    pub app: Arc<Mutex<DaemonApp>>,
    pub provider_runtime_lanes: ProviderRunOperationLanes,
    pub provider_history_appends: provider_history_runtime::ProviderHistoryAppends,
    pub in_flight_reads: Arc<in_flight_reads::InFlightReads>,
    pub leased_agent_operations: leased_agent_operations::LeasedAgentOperations,
    /// By home agent id: one renewal of an agent's lease at a time.
    pub remote_binding_renewals: leased_agent_operations::LeasedAgentOperations,
    pub detached_workflow_provider_launches: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pub assistant_prewarm_claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Recovery operations this kernel life dispatched. One from an earlier life has no provider
    /// behind it any more, so restart recovery may supersede it instead of waiting for it.
    pub restart_recovery_dispatched: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// When this kernel life first saw each follow still waiting to learn its peer.
    pub unknown_peer_follows: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    /// Peer spawns this kernel life is creating, by sending kernel and request id.
    pub peer_spawns_in_flight: peer_agent_inbound::PeerSpawnsInFlight,
    /// Base ref and commit recorded when a local spawn created a new git worktree.
    pub spawned_worktree_bases: spawned_agent_facts::SpawnedWorktreeBases,
    /// File transfers whose destination is this kernel.
    pub file_transfers: Arc<crate::machine_files::TransferJobs>,
    /// Generic synced folders maintained by this kernel across paired owner machines.
    pub folder_syncs: Arc<crate::folder_sync::FolderSyncService>,
    pub account_copy_waits: provider_account_copy_wait::AccountCopyWaits,
    pub kernel_resource_changes: crate::boundary_stores::KernelResourceChanges,
    /// Protocol 1025: the person's open UI surfaces and the agent calls on them.
    pub ui_surfaces: crate::runtime::ui_surface::UiSurfaces,
    /// Row 2493: latest one-shot deferred page reveal on unlock per owner (generation + abort handle).
    pub pending_person_pages:
        Arc<std::sync::Mutex<BTreeMap<String, (u64, tokio::task::AbortHandle)>>>,
    /// Row 1473: App prompts to an agent waiting on the person's first-use card.
    pub app_agent_prompts: app_agent_prompt_card::HeldAppPrompts,
    pub peer_file_watches: Arc<file_watch_runtime::PeerFileWatches>,
    /// One pass at a time deletes the peers whose creator ended.
    pub created_peer_release: Arc<tokio::sync::Mutex<()>>,
    /// The mark of the phone sign-in notices this machine read last.
    pub phone_sign_in_notices_read: crate::runtime::person_inbox::phone_sign_in::NoticesRead,
    pub peer_directory: Arc<std::sync::Mutex<peer_agent_follow::PeerDirectory>>,
    pub lifecycle_sweeps: lifecycle_sweep_flight::SweepFlight,
    pub slice_auth_inspections: slice_auth_inspection::SliceAuthInspections,
    /// Parents holding a finished child's wake for the siblings still working.
    pub sibling_windows: child_finish_window::SiblingWindows,
    /// The last input each Tab took and refused, for the agent whose card shows it.
    pub browser_input_log: browser_input_log::BrowserInputLog,
    /// One peer outcome delivery pass at a time, apart from the lifecycle sweep.
    pub peer_outcome_deliveries: lifecycle_sweep_flight::SweepFlight,
    /// The relay link is back: the next delivery pass sends every owed outcome, due or not.
    pub peer_outcomes_owed_now: Arc<std::sync::atomic::AtomicBool>,
    /// One settlement pass over the follows of peers this kernel no longer pairs with at a time,
    /// apart from the lifecycle sweep.
    pub unpaired_peer_follow_settlements: lifecycle_sweep_flight::SweepFlight,
    /// The work the lifecycle sweep started for a task and does not wait for, once per task and kind.
    pub task_work: task_work_flight::TaskWorkFlight,
    pub prompt_abort_cleanup_notices: prompt_abort_settlement_runtime::PromptAbortCleanupNotices,
    pub trigger_firings: agent_trigger_firings::TriggerFirings,
    /// What the person granted with "Allow for this session" on Claude permission prompts, per
    /// agent, so a restarted Claude process starts with it again.
    pub claude_session_grants: claude_permission_rules::StandingGrants,
    /// The agents whose terminal input a person allowed for the session.
    pub terminal_input_grants: agent_grants::AgentGrants,
    /// The agents whose watched commands and jobs a person allowed outside the provider sandbox.
    pub watched_process_grants: agent_grants::AgentGrants,
    /// The startup task holds only a weak reference until it is polled. Dropping
    /// the kernel before then must release the durable store's ownership lease.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pending_app_startup: Option<Arc<std::sync::Mutex<Option<KernelRuntimeState>>>>,
    /// The only strong handle on the terminal wake driver. The driver holds a runtime copy made
    /// before this field was set, and the Room terminal service and wake registry hold it weakly,
    /// so dropping the runtime frees the kernel instead of leaving a cycle.
    pub terminal_wake_driver: Option<Arc<terminal_wake::TerminalWakeDriver>>,
    /// Keeps the driver of adopted background commands alive; the registry holds it weakly.
    pub adopted_process_wake_driver: Option<Arc<adopted_process_wake::AdoptedProcessDriver>>,
    pub interaction_wake_driver: Option<Arc<interaction_wake::InteractionWakeDriver>>,
    pub owner_wait_driver: Option<Arc<owner_wait::OwnerWaitDriver>>,
    pub job_wake_driver: Option<Arc<jobs::JobDriver>>,
    /// MP-08 / MP-09 / MP-10 / MP-11: work services retain this callback weakly
    /// so it cannot own the runtime state that owns those services.
    pub managed_work_activity: Option<Arc<dyn Fn() + Send + Sync>>,
    pub owned: KernelRuntimeOwnedState,
}

/// (task, worker kernel, lease) of a leased task whose worker did not answer.
pub type UncertainLeasedTasks = Arc<
    std::sync::Mutex<BTreeMap<(String, String, String), leased_task_connectivity::Uncertainty>>,
>;

/// What each reached limit found to stop at its first cleanup attempt, by (room, agent, deadline),
/// until the Room is told. A retry after earlier work was cleared must not report an empty agent.
pub type DeadlineWorkFound = Arc<
    std::sync::Mutex<
        std::collections::BTreeMap<(String, String, u64), agent_deadline_notices::DeadlineWork>,
    >,
>;

/// The (room, agent, deadline, level) time-limit warnings this kernel already sent.
pub type DeadlineWarningsSent =
    Arc<std::sync::Mutex<std::collections::BTreeSet<(String, String, u64, u64)>>>;

#[derive(Clone)]
pub struct KernelRuntimeOwnedState {
    pub agent_deadline_edit: Arc<tokio::sync::Mutex<()>>,
    /// The person's cards that opened or ended, in order, until their source is told (row 1223).
    pub person_card_changes: person_card_notifications::PersonCardChanges,
    /// Held across the worker requests of a rearm pass, and by every deadline edit before
    /// `agent_deadline_edit`, so a worker never ends on the older of two values.
    pub agent_deadline_rearm: Arc<tokio::sync::Mutex<()>>,
    pub deadline_warnings_sent: DeadlineWarningsSent,
    pub deadline_work_found: DeadlineWorkFound,
    pub app_control: crate::runtime::app_control::AppControlService,
    pub dev_app_bindings: Arc<app_dev_runtime::DevAppBindings>,
    pub pending_app_inbox_settlements: Arc<app_inbox_runtime::PendingInboxSettlements>,
    pub critical_approval_passkeys: critical_approval_passkey::CriticalApprovalPasskeys,
    pub passkey_prompts: Arc<passkey_prompts::PasskeyPromptBoard>,
    pub kernel_access: crate::runtime::kernel_access::AccessStore,
    pub outside_waits: outside_events::OutsideWaitTracker,
    pub sudo_turns: sudo::SudoStore,
    pub agent_auth_registrations: agent_auth::RegistrationClaims,
    /// Window timer proof of life: entry -> (armed revision, alerted revision).
    pub sudo_timers: Arc<std::sync::Mutex<BTreeMap<String, (u64, u64)>>>,
    /// Pending machine-acquisition correlation tags, purposes, and anonymous-request dedup state.
    pub pending_machine_acquires: Arc<machine_acquisition::pending::PendingAcquires>,
    /// Row 1256: conditional room tools latched per provider run token `(cancel_wait, hide_sub_agents)`
    /// so once a wait or sub-agent appears for a running provider, the tool stays listed until the run
    /// ends (arming at most one reload for Codex and avoiding repeated list_changed churn when waits end).
    pub sticky_conditional_tools: Arc<std::sync::Mutex<BTreeMap<String, (bool, bool)>>>,
    /// Newest valid IANA time zone reported by the owner's own terminal (never the host's).
    pub owner_time_zone: Arc<std::sync::RwLock<Option<String>>>,
    /// Row 2763: single revision-fenced cache entry for multi-page `chariox.history.read`
    /// of messages longer than 64K chars, cleared when the last page is served or revision changes.
    pub public_history_read_cache:
        Arc<std::sync::Mutex<Option<public_history::CachedPublicHistoryRead>>>,
    /// Row 582: machines this kernel acquired that it already asked about while they await their context.
    pub agent_install_attempts: Arc<crate::runtime::agent_machine_install::InstallAttempts>,
    /// Row 582: active per-allocation watchers waiting for newly acquired managed machines to finish installing logins.
    pub agent_install_watchers: Arc<crate::runtime::agent_machine_install::InstallWatchers>,
    /// Row 582: acquiring Room session and preflight launch_id per managed allocation.
    pub agent_install_contexts: Arc<crate::runtime::agent_machine_install::AgentInstallContexts>,
    /// Row 582: how this kernel starts and observes the transfer of its owner's logins to such a machine; set once at spawn.
    pub agent_install_driver:
        Arc<std::sync::OnceLock<crate::runtime::agent_machine_install::AgentInstallDriver>>,
    pub sudo_timer_changes: Arc<RuntimeChangeSignal>,
    pub sudo_end_wakes: Arc<std::sync::Mutex<BTreeMap<String, (crate::local::KernelSudoTurn, String)>>>,
    /// What agents are told in their inbox about their commands that wait for room.
    pub process_wait_notices: Arc<std::sync::Mutex<process_wait_notices::WaitNotices>>,
    pub sudo_verified_at: Arc<std::sync::Mutex<BTreeMap<String, (std::time::Instant, u64)>>>,
    /// Worker side of A10 leased sudo windows, keyed by backing agent.
    pub leased_sudo_grants: Arc<std::sync::Mutex<BTreeMap<String, sudo::leased::WorkerSudoGrant>>>,
    /// Home side of A10: windows whose first worker fence was confirmed.
    pub leased_sudo_fenced: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    pub config_projection: crate::runtime::projection::DaemonConfigProjectionStore,
    pub web_bot_auth: Arc<web_bot_auth_runtime::WebBotAuthState>,
    pub session_store: SessionStateStore,
    pub agent_store: AgentServiceStore,
    pub attachment_store: AttachmentServiceStore,
    pub provider_store: ProviderProcessServiceStore,
    pub agent_moves: crate::agent_move::AgentMoveStore,
    pub room_setup: crate::session::RoomSetupStore,
    /// The model lists a settings change resolves against, held here so reading them never waits
    /// for the app lock that provider launches and output hold.
    pub provider_catalog_projection: crate::runtime::projection::ProviderCatalogProjectionStore,
    pub pending_provider_launch_credentials: Arc<
        std::sync::Mutex<
            BTreeMap<String, crate::provider::ProviderCredentialEnvironment>,
        >,
    >,
    pub pending_provider_launch_focus_generations: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    pub trigger_resend_claims: agent_trigger_runtime_state::TriggerResendClaims,
    pub workflow_provider_launch_lock: Arc<std::sync::Mutex<()>>,
    pub workflow_instance_provision_lock: Arc<std::sync::Mutex<()>>,
    pub workflow_entry_claims: workflow_queue_durable::WorkflowEntryClaims,
    pub publication_activation: Arc<publication_activation::PublicationActivation>,
    pub provider_process_tracking: ProviderProcessTrackingStore,
    pub provider_launch_failure_retries: ProviderLaunchFailureRetryStore,
    pub external_provider_sessions: ExternalProviderSessionIndexStore,
    pub external_history_wake: Arc<tokio::sync::Notify>,
    pub attached_provider_transcript_cursors: AttachedProviderTranscriptCursorStore,
    pub slice_store: crate::slice::SliceStore,
    pub kernel_browser_host: crate::runtime::kernel_browser_host::KernelBrowserHost,
    /// Row 1363: waits for the lock while a film may lie on this device's screen.
    pub film_lock_watch: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    pub app_sounds: crate::runtime::app_sound::AppSounds,
    pub dictation: Arc<crate::dictation::DictationService>,
    pub device: Arc<crate::device::DeviceServices>,
    pub calls: Arc<crate::calls::CallService>,
    pub messages: Arc<std::sync::RwLock<Arc<crate::messages::MessagesService>>>,
    pub messages_changes: Arc<RuntimeChangeSignal>,
    pub voice: Arc<crate::voice::VoiceService>,
    pub voice_conversations: Arc<crate::voice::conversation::VoiceConversations>,
    pub leased_computer_changes: Arc<std::sync::Mutex<()>>,
    pub leased_computer_grants: Arc<
        std::sync::Mutex<BTreeMap<String, crate::transport::relay_peer::LeasedComputerGrant>>,
    >,
    pub app_grant_epochs: Arc<capability_grant_runtime::AppGrantEpochs>,
    pub browser_controller_processes:
        crate::runtime::browser_controller_process::BrowserControllerProcessStore,
    pub browser_import_admission: crate::runtime::browser_import_admission::BrowserImportAdmission,
    pub human_control_task_waits: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    pub uncertain_leased_tasks: UncertainLeasedTasks,
    /// The prompt and sentence an agent's room last read about a message without confirmation.
    pub unconfirmed_prompts_shown: Arc<std::sync::Mutex<BTreeMap<String, (String, &'static str)>>>,
    /// Running provider runs whose working directory the sweep has seen as a git worktree.
    pub git_workspaces_seen: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Recently forgotten remote machine registrations kept in memory for undo-forget parity.
    pub forgotten_remote_machines:
        Arc<std::sync::Mutex<BTreeMap<String, crate::config::PersistedMachineRegistration>>>,
    pub room_display_leases: room_shared_display::RoomDisplayLeases,
    pub room_secret_observations: room_secret_observation::RoomSecretObservations,
    pub kernel_browser_secret_observations: room_secret_observation::RoomSecretObservations,
    /// MP-08 / MP-09 / MP-10 / MP-11: card payments the owner approved, briefly.
    pub vault_payment_grants: Arc<std::sync::Mutex<Vec<vault_use::VaultPaymentGrant>>>,
    /// Card payments waiting on the owner's card, by decision id.
    pub vault_payment_asks:
        Arc<std::sync::Mutex<std::collections::HashMap<String, vault_use::VaultPayment>>>,
    pub room_terminals: crate::room_terminal::RoomTerminalService,
    pub room_execs: crate::room_exec::RoomExecService,
    pub disk_usage: crate::runtime::disk_usage::DiskUsageStore,
    pub active_file_operations: Arc<std::sync::atomic::AtomicUsize>,
    pub pending_uploads: Arc<std::sync::Mutex<BTreeMap<uuid::Uuid, tokio::time::Instant>>>,
    pub managed_context_transfers: crate::managed_context::transfer::ManagedContextTransferStore,
    pub environment_execution_gates: environment_execution_gate::EnvironmentExecutionGates,
    pub computer_input_executions:
        crate::runtime::computer_input_execution::ComputerInputExecutionStore,
    /// Row 1477: transient per-task retry counter for retryable provider errors on `/goal` continuation turns.
    pub goal_continuation_retries: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// Row 1649: goals whose first message is still on its way to an agent that is starting.
    pub goal_first_messages: agent_goal_runtime::GoalFirstMessages,
    /// Row 1477: base backoff in milliseconds for `/goal` continuation retries (2s -> 4s -> 8s; overridable in tests).
    pub goal_continuation_retry_base_ms: Arc<AtomicU64>,
    /// Row 1477: upper bound in milliseconds a turn may remain in `Settling` with no in-flight runtime tools before forced settlement.
    pub settling_deadline_ms: Arc<AtomicU64>,
    /// Row 1477: transient per-agent retry counter when a provider stops responding (`StreamEnded`) on a non-goal turn.
    pub unresponsive_turn_retries: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// Row 1477: grace period before escalating a parent/coordinator-notified turn failure to the person's Inbox if nobody acts.
    pub parent_failure_escalation_grace_ms: Arc<AtomicU64>,
    pub room_browser_health_inflight: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pub next_room_browser_health_at_ms: Arc<AtomicU64>,
    pub room_environment_health_probes: Arc<room_environment_health::RoomEnvironmentHealthProbes>,
    pub browser_controller_generations:
        Arc<std::sync::Mutex<BTreeMap<String, browser_controller_runtime_state::ControllerGenerationObservation>>>,
    pub session_projection: crate::runtime::projection::SessionStateProjectionStore,
    pub agent_runtime_projection: crate::runtime::projection::AgentRuntimeProjectionStore,
    pub provider_run_projection: crate::runtime::projection::ProviderRunProjectionStore,
    pub provider_process_projection: crate::runtime::projection::ProviderProcessProjectionStore,
    pub operational_history_store: OperationalHistoryStore,
    pub transcript_history_append_lock: Arc<std::sync::Mutex<()>>,
    pub durable_state_store: DurableKernelStateStore,
    /// The watcher runs of this kernel life.
    pub watcher_runs: Arc<watchers::WatcherRuns>,
    pub managed_activity_transitions:
        managed_activity_persistence::ManagedActivityTransitionState,
    // Serializes local activity-bearing mutations with their durable observation. Callers must
    // release this boundary before async or provider I/O.
    pub managed_activity_mutation_lock: Arc<std::sync::Mutex<()>>,
    pub managed_kernel_quiescence: Option<Arc<ManagedKernelQuiescenceGate>>,
    pub managed_kernel_quiescence_client:
        Option<crate::runtime::managed_kernel_quiescence::ManagedKernelQuiescenceClient>,
    #[cfg(any(test, feature = "test-support"))]
    pub managed_activity_before_record_pause: Arc<
        std::sync::Mutex<Option<managed_activity_runtime_state::ManagedActivityRecordPause>>,
    >,
    #[cfg(any(test, feature = "test-support"))]
    pub managed_activity_next_lock_probe: Arc<
        std::sync::Mutex<Option<managed_activity_runtime_state::ManagedActivityLockProbe>>,
    >,
    #[cfg(any(test, feature = "test-support"))]
    pub managed_activity_record_calls: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    pub transport_pump_iterations: Arc<std::sync::atomic::AtomicU64>,
    pub legacy_workflow_history: crate::app::LegacyWorkflowHistoryStore,
    pub provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    pub relay_registration: crate::app::RelayRegistrationSource,
    pub provider_usage_refresher: Arc<crate::runtime::provider_usage_refresh::ProviderUsageRefresher>,
    pub provider_login_processes: ProviderLoginProcessStore,
    pub provider_auth_recovery_runs: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Prompts that already replayed once on a fresh OpenCode session after compaction-template
    /// poison, bounded so a prompt can never loop.
    pub opencode_compaction_replayed_prompts:
        Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    pub claude_token_checks: Arc<claude_token_checks::ClaudeTokenChecks>,
    pub event_connection_registry: crate::event_connection::EventConnectionRegistry,
    pub prompt_state_owner: crate::runtime::prompt_state::PromptStateOwner,
    pub active_turns: ActiveTurnStore,
    pub prompt_activity: PromptActivityStore,
    pub provider_output_deadlines: ProviderOutputDeadlineStore,
    pub provider_stalls: Arc<std::sync::Mutex<BTreeMap<String, provider_stall::PublishedStall>>>,
    pub silenced_still_commands:
        Arc<std::sync::Mutex<BTreeSet<provider_stall::SilencedStillCommand>>>,
    pub queued_start_timeouts:
        Arc<std::sync::Mutex<project_prompt_promotion::QueuedStartTimeoutState>>,
    pub prompt_workspace_claims: PromptWorkspaceClaimStore,
    pub structured_output_records: crate::app::provider_output::StructuredOutputRecordStore,
    pub pty_output_signal: crate::pty::PtyOutputSignal,
    pub terminal_stream: crate::terminal::TerminalStreamStore,
    pub runtime_projection_changes: Arc<RuntimeChangeSignal>,
    pub skill_inventories: Arc<skills_native_inventory::SkillInventories>,
    pub installed_skill_inventories: Arc<skills_installed_inventory::InstalledSkillInventories>,
    pub settled_worker_runs: Arc<skills_settled_worker_runs::SettledWorkerRuns>,
    pub skill_receipts: Arc<skills_receipt_outbox::SkillReceiptOutbox>,
    pub owner_view: Arc<owner_view::OwnerView>,
    pub person_inbox_changes: Arc<RuntimeChangeSignal>,
    pub address_book: Arc<address_book::AddressBookLive>,
    pub contact_sync: Arc<contact_sync::ContactSyncLive>,
    pub person_contacts: Arc<person_contacts::PersonContactsLive>,
    pub low_space_card: Arc<crate::runtime::person_inbox::low_space::LowSpaceCard>,
    pub saving_stopped_card: Arc<crate::runtime::person_inbox::saving_stopped::SavingStoppedCard>,
    pub person_doc: Arc<person_doc::PersonDocLive>,
    pub workflow_design_events: WorkflowDesignEventStore,
    pub workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    pub workspace_live_sync_coordinator: Arc<Mutex<crate::io::ArtifactEditCoordinator>>,
    pub workspace_live_sync_external_changes: crate::io::ArtifactExternalChangeMonitor,
    pub workspace_identity_monitor:
        crate::runtime::workspace_identity_monitor::WorkspaceIdentityMonitor,
    pub pending_agent_context_handoffs: PendingAgentContextHandoffStore,
    pub pending_settings_notices: agent_settings_change::PendingSettingsNotices,
    /// How fast the stopped agents of each account go on.
    pub usage_limit_paces: Arc<std::sync::Mutex<usage_limit_pace::AccountPaces>>,
    /// Which accounts were blocked at the last look, to see one come back.
    pub usage_reset_watch: Arc<std::sync::Mutex<usage_reset_runtime::UsageResetWatch>>,
    /// The agents whose claimed resume this kernel is still sending.
    pub usage_limit_sends: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// Told each time one of those sends ends.
    pub usage_limit_send_ended: Arc<tokio::sync::Notify>,
    /// The agents whose last resume failed, so the pane says why once.
    pub usage_limit_resume_failures: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pub pending_mcp_continuations: PendingMcpContinuationStore,
    pub background_holds: background_hold::BackgroundHolds,
    pub private_assessment_results: agent_assessment_result::AssessmentResults,
    pub private_work_results: agent_assessment_result::AssessmentResults,
    /// The turn each Claude native-bridge run was last seen on, to settle it once it ends.
    pub native_bridge_turns: std::sync::Arc<
        std::sync::Mutex<std::collections::BTreeMap<String, crate::session::PromptQueueItem>>,
    >,
    pub private_assessment_dispatch: agent_assessment_result::PrivateAssessmentDispatch,
    pub metaagent_events: crate::runtime::metaagent_event::MetaagentEventStore,
    pub metaagent_trace_subscriptions: crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
    pub connector_adapter_processes: crate::connector::ConnectorAdapterProcessPool,
    pub pending_provider_reloads: PendingProviderReloadStore,
    pub pending_interactions: PendingInteractionStore,
    pub provider_decisions_closed: tokio::sync::watch::Sender<bool>,
    /// Set when the kernel starts to stop (a restart or a hot reload): a card that ends from then on
    /// ended because of the stop, not because the owner or the clock decided.
    pub kernel_stopping: Arc<std::sync::atomic::AtomicBool>,
    pub cloud_account_sign_in: Arc<cloud_account_sign_in::CloudAccountSignInState>,
    pub browser_region_cards: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pub handoff_claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
    pub git_turn_snapshots: crate::git_observer::GitTurnSnapshotStore,
    pub completed_git_turn_snapshots: crate::git_observer::CompletedGitTurnSnapshotStore,
    pub workspace_live_sync_journal: crate::git_observer::WorkspaceLiveSyncJournal,
    pub remote_workspace_live_sync_invocations:
        Arc<Mutex<BTreeMap<String, RemoteWorkspaceLiveSyncInvocationState>>>,
    pub remote_extension_invocations: Arc<Mutex<BTreeMap<String, RemoteExtensionInvocationState>>>,
    pub remote_extension_cancellations: Arc<Mutex<std::collections::BTreeSet<String>>>,
    pub remote_home_extension_inflight:
        Arc<Mutex<BTreeMap<String, Vec<RemoteHomeExtensionInflightInvocation>>>>,
    pub remote_extension_manifest_retry_counts: Arc<Mutex<BTreeMap<String, u32>>>,
    pub agent_message_idempotency: Arc<Mutex<AgentMessageIdempotencyStore>>,
    pub agent_run_waiters: agent_run_waiters::AgentRunWaiters,
    pub runtime_tool_call_activity: RuntimeToolCallActivity,
    pub idle_compaction_attempts: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    pub next_provider_process_gc_at_ms: Arc<AtomicU64>,
    pub next_agent_lifecycle_sweep_ms: Arc<AtomicU64>,
    pub task_settlement_revisions: Arc<std::sync::Mutex<BTreeMap<String, u64>>>,
    pub agent_wakes: Arc<agent_wake_scheduler::AgentWakeMonitor>,
    pub vault_capture_claims: vault_command::CaptureClaims,
    pub relay_peer_client: Arc<dyn crate::transport::relay_ports::RelayPeerClientPort>,
    pub notification_inventory_projection: crate::runtime::projection::RemoteRelayInventoryProjectionStore,
    pub notification_source_probes: workflow_notification_source_probe::NotificationSourceProbes,
    /// Row 682: held while the kernel's presence source has a follower (`sync_kernel_presence_watch`).
    pub kernel_presence_watch:
        Arc<std::sync::Mutex<Option<crate::runtime::projection::RemoteInventoryWatch>>>,
    pub remote_prompt_projection_drains:
        remote_prompt_claim_runtime::RemotePromptProjectionDrainClaimStore,
    pub remote_prompt_projection_serial: Arc<remote_prompt_claim_runtime::RemotePromptProjectionSerialStore>,
    /// Rung on every Stop of a remote turn.
    pub remote_prompt_stopped: Arc<tokio::sync::Notify>,
    pub remote_prompt_recoveries: remote_prompt_claim_runtime::RemotePromptRecoveryClaimStore,
    pub remote_steer_receipt_reconciliations:
        Arc<std::sync::Mutex<BTreeSet<(String, String, String)>>>,
    /// The leased endings and stopped projection receipts being finished right now.
    pub remote_prompt_settlement_finishers: remote_prompt_ending_runtime::Finishers,
    #[cfg(any(test, feature = "test-support"))]
    pub projection_retry_probe: remote_prompt_ending_runtime::ProjectionRetryProbe,
    /// Committed leased endings whose end this kernel run already showed (git turn, completion
    /// message); each leaves when its record is finished.
    pub remote_prompt_endings_shown: Arc<std::sync::Mutex<BTreeSet<(String, String)>>>,
    pub agent_trigger_gateways: agent_trigger_gateway::AgentTriggerGatewayStore,
    pub workflow_publication_runtimes:
        crate::runtime::state::workflow_publication_runtime_lifecycle::WorkflowPublicationRuntimeProcessStore,
    pub project_environment_setups: Arc<crate::project_environment::SetupRuns>,
    pub environment_operations: Arc<crate::project_environment::EnvironmentOperations>,
    pub environment_operation_changes: crate::project_environment::OperationChanges,
}

#[derive(Debug, Clone)]
pub struct RemoteHomeExtensionInflightInvocation {
    pub context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
    pub metadata: crate::extension::RemoteExtensionInvocationMetadata,
}

#[derive(Debug, Clone)]
pub struct RemoteExtensionInvocationState {
    pub invocation_id: String,
    pub result: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct RemoteWorkspaceLiveSyncInvocationState {
    pub request_fingerprint: String,
    pub result: Option<RemoteWorkspaceLiveSyncInvocationResult>,
    pub completion_tx: tokio::sync::watch::Sender<Option<RemoteWorkspaceLiveSyncInvocationResult>>,
    pub finalized: bool,
}

#[derive(Debug, Default)]
pub struct AgentMessageIdempotencyStore {
    pub entries: BTreeMap<String, AgentMessageIdempotencyEntry>,
    pub order: VecDeque<String>,
}

#[derive(Debug, Clone)]
pub struct AgentMessageIdempotencyEntry {
    pub fingerprint: String,
    pub result: crate::transport::runtime_tools::RuntimeToolResult,
}

impl AgentMessageIdempotencyStore {
    pub const LIMIT: usize = 1_024;

    pub fn record(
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

pub type RemoteWorkspaceLiveSyncInvocationResult = (
    crate::transport::runtime_tools::RuntimeToolResult,
    Vec<crate::transport::relay_peer::RemoteWorkspaceLiveSyncArtifactState>,
);

pub mod agent_config_owned_state;
pub mod agent_config_runtime_state;
pub mod agent_hidden_runtime_state;
pub mod agent_instructions_runtime_state;
pub mod agent_lifecycle_owned_state;
pub mod agent_model_choice;
pub mod agent_model_resolution;
pub mod agent_notification_ancestry;
pub mod agent_notification_app;
pub mod agent_notification_expiry;
pub mod agent_profile_compaction;
pub mod agent_profile_owned_state;
pub mod agent_profile_turn_end;
pub mod agent_release_notes;
pub mod agent_settings_change;
pub use agent_settings_change::{
    can_relaunch_run_with_held_credential, run_eligible_for_mid_turn_settings_swap,
    run_profile_is_stale_for_agent,
};
pub mod agent_settings_swap_runtime;
pub mod agent_trigger_gateway;
pub mod agent_trigger_http;
pub mod agent_trigger_notification;
pub mod agent_trigger_notification_availability;
pub mod agent_trigger_runtime_state;
pub mod agent_trigger_visitor_agents;
pub mod agent_trigger_visitors;
pub mod agent_turn_actions_runtime_state;
pub mod agent_utility_runtime_state;
pub mod app_event_notifications;
pub mod attachment_owned_state;
pub mod browser_controller_action_cancellation_runtime_state;
pub mod browser_controller_action_execution_runtime_state;
pub mod browser_controller_compatibility_runtime_state;
pub mod kernel_presence_notifications;
pub mod notification_pane_status;
pub mod notification_subscriptions;
pub mod owner_action_notifications;
pub mod person_card_notifications;
pub mod run_finished_notifications;
pub mod usage_limit_interactions;
pub mod usage_limit_pace;
pub mod usage_limit_runtime;
pub mod usage_limit_stop_transitions;
pub mod usage_reset_runtime;
pub mod wake_driver;
pub mod watchers;
pub mod workflow_notification_source_probe;
pub use browser_controller_action_execution_runtime_state::BrowserControllerActionExecution;
pub mod browser_configuration_runtime_state;
pub mod browser_controller_runtime_state;
pub mod browser_download_cancellation_runtime_state;
pub mod browser_snapshot_observation_runtime_state;
pub mod browser_upload_runtime_state;
pub mod capability_owned_state;
pub mod decision_holder;
pub mod detached_provider_run_owned_state;
pub mod owned;
pub mod pending_runtime_state;
pub mod remote_agent_profile_runtime;
pub mod remote_profile_account_runtime;
pub mod room_browser_health;
pub use capability_grant_runtime::AppBindingApproval;
pub use decision_holder::ChildDecisionStatus;
use decision_holder::DecisionHolder;
pub use pending_runtime_state::PendingInteractionResolution;
use pending_runtime_state::*;
pub use tool_dispatch::agent_wakes::WithdrawCardStatus;
pub mod held_remote_steer;
pub mod idle_provider_exit;
pub mod local_prompt_dispatch_runtime;
pub mod local_prompt_submission_owned_state;
pub mod managed_activity_persistence;
pub mod steer_delivery_notes;
pub mod stored_agent_model_resolution;
pub mod structured_prompt_dispatch;
pub use managed_activity_persistence::ManagedActivityObservation;
pub mod metaagent_event_owned_state;
pub mod metaagent_task_runtime_state;
pub use metaagent_task_runtime_state::parse_meta_slash_command;
pub mod active_prompt_steering;
pub mod external_command_authority;
pub mod gateway_requester;
pub mod project_runtime_state;
pub use project_runtime_state::{ManagedContextRegistrationFailure, RetainedProjects};
pub mod assistants;
pub mod prompt;
pub mod prompt_abort_settlement_runtime;
pub mod prompt_activity_owned_state;
pub mod prompt_cancellation_owned_state;
pub mod prompt_dispatch;
#[cfg(unix)]
pub mod prompt_reload_hold;
pub mod resource_register;
#[cfg(any(test, feature = "test-support"))]
pub use assistants::arm_assistant_prewarm_prep_pause_for_test;
pub use assistants::DEFAULT_ASSISTANT;
pub mod room_pin;
pub mod session_activity_owned_state;
use external_command_authority::ExternalCommandAuthority;
pub mod claude_login_for_worker;
pub mod prompt_git_observer_runtime;
pub mod prompt_queue_owned_state;
pub mod prompt_transcript_owned_state;
pub mod provider;
pub mod provider_account_admission;
pub mod provider_account_authority;
pub mod provider_account_copy;
pub mod provider_account_copy_offer;
pub mod provider_account_copy_wait;
pub mod provider_focus_owned_state;
pub mod provider_launch_failure_runtime;
pub mod provider_launch_owned_state;
pub mod provider_launch_runtime;
pub mod provider_usage_owned_state;
pub mod vault_entry_copy;
pub use provider_launch_runtime::{PromptProviderStart, ProviderLaunchStartOutcome};
pub mod claude_setup_token_capture;
pub mod provider_liveness_runtime;
pub use claude_setup_token_capture::{
    SetupTokenScan, CLAUDE_SETUP_TOKEN_COLUMNS, CLAUDE_SETUP_TOKEN_ROWS,
};
pub mod claude_setup_token_vault;
pub use claude_setup_token_vault::ClaudeSetupTokenStoreOutcome;
pub mod provider_login_state;
pub use provider_login_state::{
    ClaudeSetupTokenLogin, ClaudeSetupTokenVaultPrompt, OpenCodeConsoleKeyFingerprints,
    ProviderAuthProcessOperation, ProviderLoginProcessBackend, ProviderLoginProcessRecord,
    ProviderLoginProcessStore, PROVIDER_LOGIN_TIMEOUT_MS,
};
pub mod provider_history_runtime;
pub mod provider_mcp_continuation_runtime;
pub use provider_mcp_continuation_runtime::arms_catalog_reload;
pub mod claude_trust_card;
pub mod provider_mcp_task_continuation_runtime;
pub mod provider_output_pump_runtime;
pub mod provider_output_runtime;
pub mod provider_process_runtime_state;
pub use provider_process_runtime_state::*;
pub mod forwarded_peer_authority;
pub mod leased_profile_transition_runtime;
pub mod provider_auth_recovery;
pub mod provider_prompt_failure_runtime;
pub mod provider_prompt_settlement_runtime;
pub mod provider_stall;
pub mod provider_substitute_runtime;
pub mod provider_turn_admission;
pub mod relay_peer_runtime_state;
#[cfg(any(test, feature = "test-support"))]
pub use relay_peer_runtime_state::admission_cut;
pub mod remote_binding_refresh;
pub mod remote_completion_harvest;
pub mod remote_native_provider_launch;
pub mod remote_prompt_claim_runtime;
pub mod remote_prompt_dispatch_execution_runtime;
pub mod remote_prompt_dispatch_runtime;
pub mod remote_prompt_dispatch_settlement_runtime;
pub mod remote_prompt_ending_runtime;
pub mod remote_prompt_lifecycle_runtime;
pub mod remote_prompt_owned_state;
pub mod remote_prompt_projection_drain_runtime;
pub mod remote_prompt_receipt_reconciliation_runtime;
pub mod remote_prompt_stop_runtime;
pub mod remote_prompt_worker_submission_runtime;
pub mod remote_provider_failure_runtime;
pub mod remote_worker_format;
pub mod restart_recovery_runtime;
pub mod worker_lease_trust;
pub use restart_recovery_runtime::is_internal_recovery_prompt_attachment;
pub mod agent_batch_runtime_state;
pub mod claude_token_checks;
pub mod claude_token_first_use;
pub mod provider_login_workflow;
pub mod runtime_interaction_owned_state;
#[cfg(any(test, feature = "test-support"))]
pub use runtime_interaction_owned_state::access_popup_copy_for_tests;
pub use runtime_interaction_owned_state::interaction_waits;
pub use runtime_interaction_owned_state::{
    antigravity_native_permission_card, antigravity_native_question_card, InteractionSurface,
    LiveRoomInteraction,
};
pub mod account_join_state;
pub mod browser_input_log;
pub mod browser_region_card;
pub mod cloud_account_sign_in;
pub mod disk_pressure;
pub mod disk_usage;
pub mod in_flight_reads;
pub mod kernel_restart_gate;
pub mod kernel_restart_tool;
pub use kernel_restart_tool::kernel_restart_spec;
pub mod owner_vault;
pub mod process_wait_notices;
pub mod process_waits;
pub mod runtime_interaction_state;
pub mod runtime_notice_owned_state;
pub mod runtime_state_views;
pub mod runtime_vault_unlock_state;
#[cfg(any(test, feature = "test-support"))]
pub use runtime_vault_unlock_state::VaultUnlockGuard;
pub mod session;
pub mod session_collaboration_state;
pub mod session_lifecycle_runtime_state;
pub mod session_lookup_state;
pub mod session_process_control;
pub mod slice_development_runtime_state;
pub mod slice_project_source;
pub mod slice_runtime_state;
pub use kernel_restart_gate::restart_refused;
pub mod vault_owner_gate;
pub mod vault_secret_request;
pub use vault_secret_request::{SecretRequest, VAULT_SECRET_OPERATION};
pub mod agent_install;
pub mod mcp_handover;
pub mod mcp_tool_content;
pub mod vault_carry_hold;
pub mod vault_creation;
pub mod vault_unlock_request;
pub mod vault_unlock_requests;
pub mod waiting_tool_call_handover;

pub fn notify_mcp_catalog_changed() {
    let _ = chariox_kernel_base::boundary_stores::mcp_catalog_changes().send(());
}
pub use slice_runtime_state::SliceAgentRelaunchManifest;
#[cfg(unix)]
pub use waiting_tool_call_handover::WaitingToolCallHandover;
pub use waiting_tool_call_handover::WaitingToolCallRegistration;
pub use waiting_tool_call_handover::{ActionCardRunner, WaitingToolCallKind};
pub mod kernel_browser_audience;
pub mod kernel_browser_command_error;
pub mod kernel_browser_downloads;
pub mod kernel_browser_exclusive;
pub mod kernel_browser_favicons;
pub mod kernel_browser_film;
pub mod kernel_browser_find;
pub mod kernel_browser_mirror;
pub mod kernel_browser_password_save;
pub mod kernel_browser_qr;
pub mod kernel_browser_receipts;
pub mod kernel_browser_reply;
pub mod kernel_browser_runtime;
pub mod kernel_browser_secret_runtime;
pub mod kernel_browser_state_wait;
pub mod kernel_browser_tool_ops;
pub mod kernel_browser_upload;
pub mod kernel_browser_vault_capture;
pub mod kernel_browser_wait;
pub mod owner_handoff_runtime;
pub use owner_handoff_runtime::{is_handoff_interaction_id, HANDOFF_OBLIGATION_KIND};
pub mod call_agent_failure;
pub mod call_agent_stall;
pub mod call_read;
pub mod call_room;
pub mod call_text_lock;
pub mod call_texts;
pub use call_texts::is_started_for_a_guest;
pub mod call_tools;
pub mod call_voice_notice;
pub mod calls_runtime;
pub mod declined_workspace_trust_runtime;
// Device events come only from the Linux device services.
#[cfg(any(
    all(target_os = "linux", not(chariox_device_unsupported)),
    test,
    feature = "test-support"
))]
pub mod device_events;
pub mod device_runtime;
pub mod dictation_runtime;
pub mod kernel_computer_runtime;
pub mod leased_computer_runtime;
pub mod notes_runtime;
pub mod press_to_talk;
pub mod provider_turn_adoption;
pub mod skills_catalog_runtime;
pub mod voice_runtime;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod wake_word;
pub use skills_catalog_runtime::control_capabilities;
pub use voice_runtime::PromptAnswer;
pub mod skills_dispatch;
pub mod skills_installed_inventory;
pub mod skills_native_inventory;
pub mod skills_receipt_outbox;
pub mod skills_remote;
pub mod skills_settled_worker_runs;
pub mod skills_subscription;
pub mod skills_turn_authority;
pub mod structured_provider_output_runtime;
pub mod terminal_runtime_state;
pub mod terminal_subscription_runtime;
pub mod tool_dispatch;
#[cfg(any(test, feature = "test-support"))]
pub use tool_dispatch::extra_runtime_tool_specs_for_test;
pub use tool_dispatch::ui_command;
pub mod transport_runtime_state;
pub mod user_domain_access_runtime;

pub mod capability_grant_runtime;
pub mod workflow;
pub mod workflow_access_owned_state;
pub mod workflow_admin;
pub mod workflow_agent_owned_state;
pub mod workflow_artifact_request_runtime_state;
pub mod workflow_blocked_claim_retry;
pub mod workflow_claim_release;
pub mod workflow_code_request_runtime_state;
pub mod workflow_code_request_support;
pub mod workflow_completion_owned_state;
pub mod workflow_completion_snapshot_owned_state;
pub mod workflow_console_tool;
pub mod workflow_definition_owned_state;
pub mod workflow_definition_settings_owned_state;
pub mod workflow_dispatch;
pub mod workflow_endpoint_owned_state;
pub mod workflow_history_admission;
pub mod workflow_launch_owned_state;
pub mod workflow_node_owned_state;
pub mod workflow_output_tool;
pub mod workflow_prompt_dispatches;
pub mod workflow_prompt_queue_owned_state;
pub mod workflow_queue_durable;
pub mod workflow_responsible_prompt;
pub mod workflow_responsible_state;
pub mod workflow_run_help;
pub mod workflow_source_request_runtime_state;
use workflow_prompt_dispatches::*;
pub mod outside_agent_notification;
pub mod room_workflow_control_runtime_state;
pub mod workflow_gate_inputs;
pub mod workflow_gate_runtime;
pub mod workflow_notification_grants;
pub mod workflow_notification_peers;
pub mod workflow_notification_remote;
pub mod workflow_notification_router;
pub mod workflow_prompt_failure_owned_state;
pub mod workflow_publication_endpoint_runtime;
pub mod workflow_publication_owned_state;
pub mod workflow_publication_runtime_lifecycle;
pub mod workflow_query_owned_state;
pub mod workflow_registry_request_runtime_state;
pub mod workflow_request_runtime_state;
pub mod workflow_resume_owned_state;
pub mod workflow_run_request_runtime_state;
pub mod workflow_scheduling_owned_state;
pub mod workflow_start_alert;
pub mod workflow_tool;
pub mod workflow_turn_admin_owned_state;
pub mod workflow_turn_prompt_owned_state;

impl KernelRuntimeState {
    pub fn event_connection_registry(&self) -> &crate::event_connection::EventConnectionRegistry {
        &self.owned.event_connection_registry
    }

    #[allow(dead_code)]
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing new_with_owned_state operation signature and explicit context arguments"
    )]
    pub fn new_with_owned_state(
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
    pub fn new_with_owned_state_and_lanes(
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
            relay_peer_client,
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
                        app.relay_peer_client_port(),
                        app.remote_relay_inventory_projection_store(),
                        app.legacy_workflow_history_store(),
                        app.agent_runtime_projection_store(),
                        app.app_control_service(),
                        app.managed_kernel_registration(),
                        app.managed_context_transfer_store(),
                        app.runtime_tool_call_activity.clone(),
                        app.kernel_browser_host(),
                        app.dictation.clone(),
                        app.device_services(),
                        app.calls(),
                        app.voice(),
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
                    let dispatch = if let Some(existing) = app.private_assessment_dispatch.as_ref()
                    {
                        existing
                            .as_any()
                            .downcast_ref::<PrivateAssessmentDispatch>()
                            .expect(
                                "app private assessment dispatch must be PrivateAssessmentDispatch",
                            )
                            .clone()
                    } else {
                        let created = PrivateAssessmentDispatch::new(
                            config_projection.clone(),
                            durable_state_store.clone(),
                            room_secret_observations.clone(),
                        );
                        app.private_assessment_dispatch = Some(Arc::new(created.clone()));
                        created
                    };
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
            forwarded_answering_assistant: None,
            relay_peer_authority: None,
            forwarded_peer_binding: None,
            gateway_requester: None,
            job_router: None,
            remote_spoken: Default::default(),
            talk_sessions: None,
            #[cfg(any(test, feature = "test-support"))]
            app_lock_wait_probe: None,
            #[cfg(any(test, feature = "test-support"))]
            prompt_abort_flush_probe: None,
            #[cfg(any(test, feature = "test-support"))]
            disk_volume_probe: None,
            #[cfg(any(test, feature = "test-support"))]
            queue_promotion_exit_probe: None,
            #[cfg(any(test, feature = "test-support"))]
            in_flight_inbox_deliveries: Arc::new(InboxDeliveryTracker::new()),
            inbox_delivery_flights: Arc::new(InboxDeliveryFlights::default()),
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
            pending_person_pages: Default::default(),
            app_agent_prompts: Default::default(),
            peer_file_watches: Default::default(),
            created_peer_release: Default::default(),
            phone_sign_in_notices_read: Default::default(),
            peer_directory: Default::default(),
            lifecycle_sweeps: Default::default(),
            slice_auth_inspections: Default::default(),
            sibling_windows: Default::default(),
            browser_input_log: Default::default(),
            peer_outcome_deliveries: Default::default(),
            peer_outcomes_owed_now: Default::default(),
            unpaired_peer_follow_settlements: Default::default(),
            task_work: Default::default(),
            prompt_abort_cleanup_notices: Default::default(),
            trigger_firings: Default::default(),
            claude_session_grants: claude_permission_rules::StandingGrants::default(),
            terminal_input_grants: agent_grants::AgentGrants::default(),
            watched_process_grants: agent_grants::AgentGrants::default(),
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            pending_app_startup: None,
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
                owner_time_zone: Default::default(),
                public_history_read_cache: Default::default(),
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
                        if chariox_kernel_base::is_test_harness() {
                            Arc::new(crate::messages::sms_backend::UnsupportedSmsBackend)
                        } else {
                            crate::messages::sms_backend::default_sms_backend()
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
                pending_uploads: Default::default(),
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
                #[cfg(any(test, feature = "test-support"))]
                managed_activity_before_record_pause: Arc::new(std::sync::Mutex::new(None)),
                #[cfg(any(test, feature = "test-support"))]
                managed_activity_next_lock_probe: Arc::new(std::sync::Mutex::new(None)),
                #[cfg(any(test, feature = "test-support"))]
                managed_activity_record_calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                #[cfg(any(test, feature = "test-support"))]
                transport_pump_iterations: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                legacy_workflow_history,
                provider_account_profiles,
                relay_registration,
                provider_login_processes: ProviderLoginProcessStore::default(),
                provider_auth_recovery_runs: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
                opencode_compaction_replayed_prompts: Arc::new(std::sync::Mutex::new(
                    std::collections::VecDeque::new(),
                )),
                claude_token_checks: Arc::default(),
                prompt_state_owner,
                active_turns,
                prompt_activity,
                provider_output_deadlines: ProviderOutputDeadlineStore::default(),
                provider_stalls: Arc::default(),
                silenced_still_commands: Arc::default(),
                queued_start_timeouts: Arc::default(),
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
                low_space_card: Arc::default(),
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
                cloud_account_sign_in: Arc::default(),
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
                idle_compaction_attempts: Default::default(),
                next_provider_process_gc_at_ms: Arc::new(AtomicU64::new(0)),
                next_agent_lifecycle_sweep_ms: Arc::new(AtomicU64::new(0)),
                task_settlement_revisions: Arc::default(),
                agent_wakes: Arc::new(agent_wake_scheduler::AgentWakeMonitor::new()),
                vault_capture_claims: Default::default(),
                relay_peer_client,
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
                #[cfg(any(test, feature = "test-support"))]
                projection_retry_probe: Default::default(),
                remote_prompt_endings_shown: Arc::default(),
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
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            // Clone before setting pending_app_startup so the pending state cannot own itself.
            let pending = Arc::new(std::sync::Mutex::new(Some(runtime.clone())));
            let startup = Arc::downgrade(&pending);
            runtime.pending_app_startup = Some(pending);
            handle.spawn(async move {
                let Some(pending) = startup.upgrade() else {
                    return;
                };
                let startup_runtime = pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                    .expect("one App startup task per kernel");
                let startup_config = startup_runtime.owned.config_projection.snapshot();
                let startup_owner = startup_runtime
                    .owned
                    .config_projection
                    .local_owner_user_id();
                if crate::runtime::builtin_apps::builtin_apps_dir().is_some() {
                    crate::runtime::builtin_apps::ensure_builtin_apps_installed(
                        startup_runtime.owned.durable_state_store.clone(),
                        startup_runtime.app_control().clone(),
                        startup_owner.clone(),
                        tokio::runtime::Handle::current(),
                    )
                    .await;
                }
                crate::runtime::store::auto_update_incompatible_apps(
                    &startup_config,
                    &startup_runtime,
                    &startup_owner,
                )
                .await;
            });
        }
        // Access grants are process-bound and never survive a kernel restart.
        runtime.retire_notification_grants_at_start();
        runtime
    }

    pub fn notify_external_history_poller(&self) {
        self.owned.external_history_wake.notify_one();
    }

    pub fn external_history_wake_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.owned.external_history_wake.notified()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_provider_reload_for_test(&self, agent_id: &str) -> bool {
        self.owned
            .pending_provider_reloads
            .write()
            .contains_key(agent_id)
    }

    /// The lanes this runtime itself takes before it writes to a provider.
    #[cfg(any(test, feature = "test-support"))]
    pub fn provider_runtime_lanes_for_test(&self) -> ProviderRunOperationLanes {
        self.provider_runtime_lanes.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_app_lock_wait_for_test(&mut self, probe: Arc<tokio::sync::Notify>) {
        self.app_lock_wait_probe = Some(probe);
    }

    pub async fn with_app_side_effect<R>(&self, operation: impl FnOnce(&mut DaemonApp) -> R) -> R {
        #[cfg(any(test, feature = "test-support"))]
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

    /// Bounded variant used by pre-start prompt preparation so a wedged app lock ends the start
    /// instead of leaving the prompt stuck Working. Dropping the wait before the lock is acquired
    /// guarantees `operation` never runs once the hold clears later.
    pub async fn with_app_side_effect_timeout<R>(
        &self,
        timeout: Duration,
        operation: impl FnOnce(&mut DaemonApp) -> R,
    ) -> Result<R, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.app_lock_wait_probe {
            probe.notify_one();
        }
        let holder = crate::runtime::app_lock::operation_name(&operation);
        let (result, dispatches) = {
            let mut app = tokio::time::timeout(
                timeout,
                crate::runtime::app_lock::lock_app_instrumented(&self.app, "kernel_runtime_state"),
            )
            .await
            .map_err(|_| DaemonError::LocalTransport {
                operation: prompt_dispatch::PRE_START_APP_LOCK_TIMEOUT_OP,
                message: prompt_dispatch::PRE_START_APP_LOCK_TIMEOUT_REASON.to_string(),
            })?;
            let held = crate::runtime::app_lock::mark_holder(holder);
            let result = operation(&mut app);
            drop(held);
            let dispatches = app.take_deferred_workflow_remote_prompt_dispatches();
            (result, dispatches)
        };
        self.spawn_deferred_workflow_remote_prompt_dispatches(dispatches);
        Ok(result)
    }

    pub async fn with_app_side_effect_blocking<R, F>(&self, operation: F) -> Result<R, DaemonError>
    where
        F: FnOnce(&mut DaemonApp) -> Result<R, DaemonError> + Send + 'static,
        R: Send + 'static,
    {
        let app = Arc::clone(&self.app);
        #[cfg(any(test, feature = "test-support"))]
        let probe = self.app_lock_wait_probe.clone();
        let (result, dispatches) = tokio::task::spawn_blocking(move || {
            #[cfg(any(test, feature = "test-support"))]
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

    pub fn provider_usage_refresher(
        &self,
    ) -> &Arc<crate::runtime::provider_usage_refresh::ProviderUsageRefresher> {
        &self.owned.provider_usage_refresher
    }

    pub fn provider_account_profile_registry(
        &self,
    ) -> &crate::account_profile::ProviderAccountProfileRegistry {
        &self.owned.provider_account_profiles
    }

    pub fn operational_history_store(&self) -> &crate::history::OperationalHistoryStore {
        &self.owned.operational_history_store
    }

    pub fn usage_agent_and_session_labels(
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

    pub fn provider_account_authority_owner_user_id(&self, runtime_owner_user_id: &str) -> String {
        crate::account_profile::provider_account_authority_owner_user_id(
            &self.owned.config_projection.snapshot(),
            runtime_owner_user_id,
        )
    }

    pub fn provider_login_kernel_id(&self) -> String {
        self.owned.config_projection.snapshot().daemon_id
    }

    pub fn config_projection_snapshot(&self) -> crate::config::DaemonConfig {
        self.owned.config_projection.snapshot()
    }

    pub fn current_cloud_enrollment(&self) -> Option<(String, String, String)> {
        let cloud = self.owned.config_projection.snapshot().cloud_relay?;
        let credential = cloud.kernel_credential.filter(|v| !v.trim().is_empty())?;
        if cloud.api_url.trim().is_empty() || cloud.account_id.trim().is_empty() {
            return None;
        }
        Some((cloud.api_url, cloud.account_id, credential))
    }

    pub fn provider_login_process_store(&self) -> &ProviderLoginProcessStore {
        &self.owned.provider_login_processes
    }

    pub fn try_with_app_side_effect<R>(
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

    pub fn spawn_deferred_workflow_remote_prompt_dispatches(
        &self,
        dispatches: Vec<crate::app::KernelRemotePromptDispatch>,
    ) {
        for dispatch in dispatches {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
    }

    pub async fn append_agent_durable_event(
        &self,
        kind: &'static str,
        agent: &crate::agent::AgentInstance,
        capability_name: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.record_agent_durable_event(kind, agent, capability_name)
    }

    pub fn record_agent_durable_event(
        &self,
        kind: &'static str,
        agent: &crate::agent::AgentInstance,
        capability_name: Option<&str>,
    ) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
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

    pub async fn append_session_durable_event(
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

    pub async fn capability_context(
        &self,
        session_id: &str,
        attachment_id: &str,
        capability: &'static str,
    ) -> Result<CapabilityRuntimeSnapshot, DaemonError> {
        self.owned
            .capability_context(session_id, attachment_id, capability)
    }
}

pub use chariox_kernel_base::boundary_stores::RuntimeChangeSignal;

pub struct CapabilityRuntimeSnapshot {
    pub workspace_id: String,
    pub worktree_root: std::path::PathBuf,
    pub workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    pub operational_history_store: crate::history::OperationalHistoryStore,
    pub operational_artifact_root: std::path::PathBuf,
    pub operational_artifact_index_path: std::path::PathBuf,
    pub history_archive_enabled: bool,
}

#[cfg(test)]
pub mod runtime_change_signal_tests {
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
pub mod workspace_live_sync_external_change_notice_tests;

// Exercise the actual post-lock worker submission seam from caller contract tests.
#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    pub async fn submit_remote_prompt_to_worker_for_test(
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

pub mod created_peers;
pub mod peer_agent_follow;
pub use peer_agent_follow::peer_source_stamp;
pub mod peer_agent_inbound;
pub use peer_agent_inbound::peer_message_stamp;
pub mod peer_agent_outbound;
pub mod peer_rooms;
pub mod room_cards;
use room_cards::AgentInteractionAnswer;
pub mod room_agent_admission;

pub mod agent_assessment_result;
pub mod agent_delegation_runtime;
pub use agent_assessment_result::PrivateAssessmentDispatch;
pub mod agent_deadline_notices;
pub mod agent_deadline_runtime;
pub mod agent_deadline_status;
pub mod leased_agent_deadline_rearm;
pub mod provider_terminal_pane;
pub mod spawned_agent_facts;
pub use spawned_agent_facts::SpawnedAgentFacts;
pub mod agent_delivery_settlement;
pub mod agent_finished_cleanup;
pub mod agent_goal_context;
pub mod agent_goal_migration;
pub mod agent_goal_native_approval;
pub mod agent_goal_runtime;
pub use agent_goal_runtime::GoalControlInput;
pub mod agent_inbox_delivery;
pub mod agent_inbox_inline;
pub mod agent_inbox_leased_steer;
pub mod agent_inbox_sender;
pub mod agent_inbox_wake_text;
pub mod agent_leased_process_home;
pub mod agent_leased_process_receipts;
pub mod agent_leased_process_worker;
pub mod agent_lifecycle_runtime;
pub use agent_lifecycle_runtime::earlier_turn_id_refusal;
pub mod agent_parent_runtime;
pub mod agent_queued_messages;
pub mod agent_run;
#[cfg(any(test, feature = "test-support"))]
pub mod agent_run_test_support;
pub mod agent_run_waiters;
pub mod agent_spawn_prompt;
pub mod agent_subtree_cascade;
pub use agent_run::WorkerCaller;
pub use agent_run_waiters::WorkerEnd;
pub mod agent_task_completion;
pub mod agent_tree_runtime;
pub mod background_answer_turn;
pub mod background_hold;
pub mod child_finish_window;
pub mod child_finished_event;
pub mod failed_turn_told;

pub mod adopted_process_wake;
pub mod agent_blocked_task;
pub mod agent_gone_announcement;
pub mod agent_issued_cancel;
pub mod agent_owner_cancellation;
pub mod agent_process_group;
pub mod agent_process_output;
pub mod agent_process_watch;
pub mod agent_task_cancellation;
pub mod agent_task_failure;
pub mod agent_task_human_control_wait;
pub mod agent_task_owner_interactions;
pub mod agent_task_owner_resolution;
pub mod agent_task_projection;
pub mod agent_task_settlement;
pub mod agent_trigger_firings;
pub mod agent_wait_rows;
pub mod agent_wake_cancellation;
pub mod agent_wake_scheduler;
pub mod agent_workflow_tasks;
pub mod agent_working_question;
pub mod agent_workspace_loss;
pub mod card_action_state;
pub mod interaction_wake;
pub mod leased_background_hold;
pub mod leased_task_connectivity;
pub mod leased_worker_stop_obligation;
pub mod lifecycle_sweep_flight;
pub mod room_dispatch_obligation;
pub mod slice_auth_inspection;
pub mod stranded_agent;
pub mod supervision_step;
pub mod task_work_flight;
pub mod terminal_wake;
pub mod terminal_wake_worker;
pub mod turn_start_waits;
// MD-3: typed internal seam for display integration; public protocol remains coordinator-owned.
pub use kernel_browser_runtime::{
    listed_once_loaded, KernelBrowserDisplayRequest, KernelBrowserPushCredit,
};

#[cfg(any(test, feature = "test-support"))]
pub type DiskVolumeProbe = fn(&std::path::Path) -> Option<(u64, u64, u64)>;

#[cfg(any(test, feature = "test-support"))]
pub use managed_activity_persistence::ManagedActivityCounts;

impl crate::managed_context::ManagedContextRuntimePort for KernelRuntimeState {
    fn list_room_list_projects(&self, owner_user_id: &str) -> Vec<crate::session::RuntimeProject> {
        KernelRuntimeState::list_room_list_projects(self, owner_user_id)
    }

    fn event_connection_registry(&self) -> crate::event_connection::EventConnectionRegistry {
        KernelRuntimeState::event_connection_registry(self).clone()
    }

    fn project_name_for_export(&self, project_id: &str) -> Option<String> {
        KernelRuntimeState::project_name_for_export(self, project_id)
    }

    fn review_credential_free_owner_context<'a>(
        &'a self,
        development: &'a crate::managed_context::package::ManagedContextDevelopmentSelection,
        context_id: &'a str,
        target_machine_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), DaemonError>> + Send + 'a>>
    {
        Box::pin(KernelRuntimeState::review_credential_free_owner_context(
            self,
            development,
            context_id,
            target_machine_id,
        ))
    }

    fn vault_for_login_export<'a>(
        &'a self,
        session_id: Option<&'a str>,
        launch_id: Option<&'a str>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Box<dyn std::any::Any + Send>, DaemonError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let guard =
                KernelRuntimeState::vault_for_login_export(self, session_id, launch_id).await?;
            Ok(Box::new(guard) as Box<dyn std::any::Any + Send>)
        })
    }
}
