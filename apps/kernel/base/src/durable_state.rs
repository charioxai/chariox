// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Durable state follows the kernel-wide `DaemonError` contract. Boxing that shared error is a
// cross-cutting API change, so keep these storage-boundary results explicit here.
#![allow(clippy::result_large_err)]

pub mod known_event_kinds;
pub mod replay_error;
pub use replay_error::ReplayFailure;
pub mod session_purge;
pub mod startup_set_aside;
pub use startup_set_aside::{
    ResilientReplayEvent, RoomSetAsideInfo, StartupSetAsideSnapshot, StartupSetAsideStore,
};

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

pub mod acquire_choices;
pub mod agent_deletion_provenance;
pub mod agent_instructions;
pub mod agent_lifecycle;
pub mod agent_subtree_deletion;
pub mod app_accounts;
pub mod app_activation;
pub mod app_active_release;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_agent_permissions;
pub mod app_agent_rules;
pub mod app_automations;
pub mod app_bindings;
pub mod app_connections;
pub mod app_event_delivery;
pub mod app_event_maintenance;
pub mod app_file_exports;
pub mod app_file_grants;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_files;
pub mod app_host_actions;
pub mod app_inbox;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_installation_operations;
pub mod app_installation_staging;
pub mod app_logs;
pub mod app_publisher_operations;
pub mod app_publishers;
pub mod app_requests;
pub mod app_snapshots;
pub mod app_state;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_tools;
pub mod app_validations;
pub mod app_view_assets;
pub mod app_wakes;
pub mod app_worker_lifecycle;
pub mod apps;
#[cfg(test)]
mod apps_tests;
pub mod assistant_default_clear;
pub mod browser_import;
pub mod created_resources;
pub mod decision_holders;
pub mod ended_room_runs;
pub mod joined_accounts;
pub mod local_ui_state;
pub mod owner_enrollment;
pub mod owner_view;
pub mod person_contacts;
pub mod person_doc;
pub mod person_inbox;
pub mod remote_prompt_settlements;
pub mod usage_alerts;
pub use decision_holders::StoredDecisionHolder;
pub use messages::{PendingOutboundSms, StoredSmsRecord};
pub use person_inbox::{
    sms_card_id, PersonInboxState, StoredNotice, APP_NOTICE_PREFIX, APP_NOTIFY_NOTICE_PREFIX,
    CALL_SUMMARY_NOTICE_PREFIX, CLOUD_MACHINE_NOTICE_PREFIX, DEVICE_NOTICE_PREFIX,
    KERNEL_PRESENCE_NOTICE_PREFIX, PHONE_NOTICE_PREFIX, PHONE_SIGN_IN_NOTICE_PREFIX, RETENTION_MS,
    SLICE_UPDATED_NOTICE_PREFIX, SMS_NOTICE_TEXT_ID, USAGE_ALERT_ACCOUNT_PREFIX,
    WORKFLOW_RELINK_ORIGIN, WORKFLOW_START_NOTICE_PREFIX,
};
pub use usage_alerts::StoredUsageAlertRule;
pub mod event_connection_imports;
pub use event_connection_imports::{
    EventConnectionImportChange, EventConnectionImportClaims, IMPORTED_BY_TRANSFER_ID,
};
pub mod event_reader;
pub mod owner;
pub mod owner_handoff;
pub mod retired_sessions;
pub use retired_sessions::PROJECT_ARCHIVE_END_REASON;
pub mod calls;
pub mod room_environment;
pub mod room_setup;
pub mod skill_reset;
pub mod skill_reset_startup;
pub mod storage_full;
pub mod storage_maintenance;
pub mod sync_timing;
pub mod worker_prompt_receipts;
pub mod worker_steer_receipts;
pub mod workflow_invocation_provenance;
pub mod writer_fence;
#[cfg(test)]
mod writer_latency_tests;
use writer_fence::fenced_writer_error;
pub mod acquired_machines;
pub mod answer_turns;
pub mod log_words;
pub mod message_lock;
pub mod text_lock;
pub use text_lock::locked_words;
pub mod messages;
pub mod notification_target;
pub mod steered_prompts;
pub mod trigger_firings;
pub mod trigger_resends;
pub mod trigger_visitors;
pub mod workflow_dispatch_intents;
pub mod workflow_gate;
pub mod workflow_notifications;
pub mod workflow_queue_start;
pub mod workflow_runtime;

pub const QUIESCENCE_STATE_SNAPSHOT_KIND: &str = "managed_kernel.quiescence.changed";

#[derive(Debug, Default)]
pub struct DurableEventWriteTracker {
    latest_sequence: AtomicU64,
    written: tokio::sync::Notify,
}

impl DurableEventWriteTracker {
    fn with_initial_sequence(sequence: u64) -> Self {
        Self {
            latest_sequence: AtomicU64::new(sequence),
            written: tokio::sync::Notify::new(),
        }
    }

    fn latest_sequence(&self) -> u64 {
        self.latest_sequence.load(Ordering::Acquire)
    }

    fn record(&self, sequence: u64) {
        if sequence > 0 {
            let previous = self.latest_sequence.fetch_max(sequence, Ordering::AcqRel);
            if sequence > previous {
                self.written.notify_waiters();
            }
        }
    }

    pub fn sync_from_connection(&self, connection: &Connection) {
        if let Ok(sequence) = connection.query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM durable_state_events",
            [],
            |row| row.get::<_, i64>(0),
        ) {
            self.record(sequence.max(0) as u64);
        }
    }
}

#[derive(Debug, Clone)]
pub struct DurableKernelStateStore {
    path: PathBuf,
    connection: Arc<Mutex<Connection>>,
    pub writer: Arc<DurableStateWriter>,
    workflow_runtime_transition_lock: Arc<Mutex<()>>,
    app_wake_changed: Arc<tokio::sync::Notify>,
    app_request_changed: Arc<tokio::sync::Notify>,
    #[cfg(any(test, feature = "test-support"))]
    app_wake_poll_count: Arc<AtomicU64>,
    agent_lifecycle_committed: Arc<tokio::sync::Notify>,
    event_writes: Arc<DurableEventWriteTracker>,
    deadline_clock: Arc<agent_lifecycle::DeadlineClockState>,
    wake_scheduler_notify: Arc<tokio::sync::Notify>,
    appended_events: tokio::sync::broadcast::Sender<DurableStateEvent>,
    _owner: Option<Arc<owner::OwnerLease>>,
    workflow_history_authority: workflow_invocation_provenance::WorkflowHistoryAuthority,
    outside_followed: Arc<agent_lifecycle::outside::Followed>,
    skill_catalog_owner: bool,
    agent_release_delivery: Option<Arc<crate::agent_release_notes::Delivery>>,
    workflow_instruction_root: Option<Arc<Path>>,
    deleted_agents: Arc<Mutex<agent_subtree_deletion::DeletedAgents>>,
    pub active_release_cache: Arc<app_active_release::ActiveReleaseMetadataCache>,
    text_lock: Arc<text_lock::TextLock>,
    startup_set_aside: Arc<StartupSetAsideStore>,
}

/// How long a finished record stays readable before the next write or the next start drops it.
pub const FINISHED_RETENTION_MS: u64 = 24 * 60 * 60 * 1000;
const DURABLE_WRITE_QUEUE_CAPACITY: usize = 4_096;
/// Appended events a live subscriber may fall behind before it loses some.
const APPENDED_EVENT_BACKLOG: usize = 1_024;
const DURABLE_WRITE_BATCH_LIMIT: usize = 256;
const DURABLE_SETTLEMENT_RETRY_BASE_MS: u64 = 100;
const DURABLE_SETTLEMENT_RETRY_MAX_MS: u64 = 5_000;

pub fn durable_settlement_retry_delay_ms(attempt: u32) -> u64 {
    let exponent = attempt.saturating_sub(1).min(6);
    DURABLE_SETTLEMENT_RETRY_BASE_MS
        .saturating_mul(1_u64 << exponent)
        .min(DURABLE_SETTLEMENT_RETRY_MAX_MS)
}

pub fn is_retryable_durable_write_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::StorageFull { .. }
            | DaemonError::LocalTransport {
                operation: "durable_state.lock_writer"
                    | "durable_state.enqueue_write"
                    | "durable_state.await_write"
                    | "durable_state.commit_write"
                    | "durable_state.commit_outcome",
                ..
            }
    )
}

/// Whether a failed write may have been kept all the same. Only then does what the
/// kernel holds in memory possibly differ from the store in a way only a start can
/// tell; every other failure kept nothing, and the kernel goes on saving.
pub fn durable_write_outcome_unknown(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "durable_state.await_write" | "durable_state.commit_outcome",
            ..
        }
    )
}

#[cfg(test)]
mod settlement_retry_tests {
    use super::durable_settlement_retry_delay_ms;

    #[test]
    fn durable_settlement_retry_delay_backs_off_and_caps() {
        assert_eq!(durable_settlement_retry_delay_ms(1), 100);
        assert_eq!(durable_settlement_retry_delay_ms(2), 200);
        assert_eq!(durable_settlement_retry_delay_ms(3), 400);
        assert_eq!(durable_settlement_retry_delay_ms(7), 5_000);
        assert_eq!(durable_settlement_retry_delay_ms(u32::MAX), 5_000);
    }
}

#[derive(Debug)]
pub struct DurableStateWriter {
    sender: Mutex<Option<SyncSender<DurableWriterRequest>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    health: Arc<DurableWriterHealth>,
}

#[derive(Debug, Default)]
pub struct DurableWriterHealth {
    fatal: AtomicBool,
    /// Set with `fatal` only when a commit's outcome is unknown, not at an
    /// ordinary writer shutdown.
    stopped_uncertain: AtomicBool,
    /// Nonzero while the disk is full: when the writer first saw it.
    storage_full_since_ms: AtomicU64,
    /// The condition last reported to the owner.
    announced: AtomicU8,
    committed_batches: AtomicU64,
    committed_records: AtomicU64,
    max_batch_records: AtomicU64,
    enqueued: AtomicU64,
    received: AtomicU64,
}

impl DurableWriterHealth {
    /// A request stands in the writer's queue.
    fn write_waits(&self) -> bool {
        self.enqueued.load(Ordering::Acquire) > self.received.load(Ordering::Acquire)
    }
}

/// The durable writer's queue depth and its commit counters since the kernel started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DurableWriterHealthSnapshot {
    /// Requests waiting for the writer.
    pub queued: u64,
    pub committed_batches: u64,
    pub committed_records: u64,
    pub max_batch_records: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurableEventTailStatistics {
    pub event_count: u64,
    pub encoded_bytes: u64,
    pub oldest_timestamp_ms: Option<u64>,
    pub latest_sequence: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurableCheckpointMarker {
    pub sequence: u64,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurableIncrementalReclaimOutcome {
    pub supported: bool,
    pub free_pages_before: u64,
    pub free_pages_after: u64,
}

#[derive(Debug, Clone)]
pub enum DurableWriteError {
    StorageFull {
        volume: Option<String>,
        detail: String,
    },
    /// The writer had stopped before this write: nothing of it was kept.
    Fenced,
    /// The commit itself failed: the write may or may not have been kept.
    OutcomeUnknown(String),
    /// Refused before the commit and rolled back: nothing of it was kept.
    Other(String),
}

impl DurableWriteError {
    fn from_sqlite(error: &rusqlite::Error) -> Self {
        if storage_full::observe(error) {
            Self::StorageFull {
                volume: storage_full::current_volume_label(),
                detail: error.to_string(),
            }
        } else {
            Self::Other(error.to_string())
        }
    }
}

#[derive(Debug)]
pub struct DurableWriteRequest {
    pub observation: Option<crate::runtime::request_metrics::RequestObservation>,
    pub operation: DurableWriteOperation,
    pub response: mpsc::Sender<Result<u64, DurableWriteError>>,
}

pub trait DurableWriterCustomOp: Send + std::fmt::Debug {
    /// Execute on the serialized writer connection. Return `true` to stop the writer loop.
    fn execute(self: Box<Self>, connection: &mut Connection, health: &DurableWriterHealth) -> bool;
}

#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing DurableWriterRequest typed actor payload layout"
)]
pub enum DurableWriterRequest {
    Observed {
        request: Box<DurableWriterRequest>,
        observation: crate::runtime::request_metrics::RequestObservation,
    },
    Ordinary(DurableWriteRequest),
    App(Box<apps::AppRegistryRequest>),
    #[allow(
        dead_code,
        reason = "Keep the existing typed writer operation or receipt payload for API and regression compatibility"
    )]
    AppPublisher(Box<app_publishers::AppPublisherRequest>),
    AppPublisherOperation(Box<app_publisher_operations::PublisherOperationRequest>),
    #[allow(
        dead_code,
        reason = "Keep the existing typed writer operation or receipt payload for API and regression compatibility"
    )]
    VerifiedApp(Box<app_installation_staging::AppVerifiedInstallationRequest>),
    AppState(Box<app_state::AppStateRequest>),
    AppWake(Box<app_wakes::AppWakeRequest>),
    AppInbox(Box<app_inbox::AppInboxRequest>),
    AppLog(Box<app_logs::AppLogRequest>),
    UsageAlert(Box<usage_alerts::UsageAlertRequest>),
    AgentInstructions(Box<agent_instructions::AgentInstructionsRequest>),
    AppKernelEntries(Box<app_logs::AppKernelEntriesRequest>),
    OwnerEnrollment(Box<owner_enrollment::OwnerEnrollmentRequest>),
    LocalUiState(Box<local_ui_state::LocalUiStateRequest>),
    PersonContacts(Box<person_contacts::PersonContactsRequest>),
    PersonDoc(Box<person_doc::PersonDocRequest>),
    AppValidation(Box<app_validations::ValidationRequest>),
    AppFileGrant(Box<app_file_grants::FileGrantRequest>),
    AppFileExport(Box<app_file_exports::FileExportRequest>),
    AppHostAction(Box<app_host_actions::HostActionRequest>),
    AppConnectionGrant(Box<app_connections::ConnectionGrantRequest>),
    AppAccount(Box<app_accounts::AccountRequest>),
    AppAgentRule(Box<app_agent_rules::AgentRuleRequest>),
    AppAgentPermission(Box<app_agent_permissions::AgentPermissionRequest>),
    AppBinding(Box<app_bindings::AppBindingRequest>),
    AppAutomation(Box<app_automations::AppAutomationRequest>),
    AgentLifecycle(Box<agent_lifecycle::Request>),
    StorageMaintenance(Box<storage_maintenance::StorageMaintenanceRequest>),
    WorkflowNotification(Box<workflow_notifications::NotificationRequest>),
    WorkflowGate(Box<workflow_gate::Request>),
    AppActivation(Box<app_activation::AppActivationRequest>),
    AppWorkerLifecycle(Box<app_worker_lifecycle::AppWorkerLifecycleRequest>),
    AppEventMaintenance(Box<app_event_maintenance::AppEventMaintenanceRequest>),
    AppEventQueue(Box<app_event_delivery::AppEventQueueRequest>),
    WorkflowQueueStart(Box<workflow_queue_start::WorkflowQueueStartRequest>),
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    AppTools(Box<app_tools::AppToolsRequest>),
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    AppFile(Box<app_files::AppFileRequest>),
    Custom(Box<dyn DurableWriterCustomOp>),
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    AppInstallationOperation(Box<app_installation_operations::AppInstallationOperationRequest>),
}

#[derive(Debug)]
pub enum DurableWriteOperation {
    AcquiredMachine(acquired_machines::AcquiredMachineWrite),
    AcquireChoice(acquire_choices::AcquireChoiceTransition),
    TriggerVisitor(trigger_visitors::TriggerVisitorWrite),
    RoomEnvironment(room_environment::RoomEnvironmentWrite),
    Call(calls::CallWrite),
    RoomSetup(room_setup::RoomSetupWrite),
    RoomSetupStorageFailure {
        owner_id: String,
        session_id: String,
    },
    BrowserImport(browser_import::ImportStateWrite),
    RetiredSessionBackfill {
        owner_id: String,
        records: Vec<(String, String, String)>,
        sequence: u64,
    },
    SettleEndedRooms {
        owner_id: String,
    },
    Event {
        event_id: String,
        kind: String,
        subject_id: Option<String>,
        timestamp_ms: u64,
        payload_json: String,
    },
    QuiescenceSnapshotEvent {
        event_id: String,
        subject_id: String,
        timestamp_ms: u64,
        payload_json: String,
    },
    Snapshot {
        sequence: u64,
        timestamp_ms: u64,
        payload_json: String,
    },
    EntityCheckpoint {
        owner_id: String,
        sequence: u64,
        timestamp_ms: u64,
        entities: Vec<DurableCheckpointEntity>,
    },
    WorkflowRuntimeTransition {
        event_id: String,
        event_kind: &'static str,
        timestamp_ms: u64,
        payload_json: String,
        owner_id: String,
        source_owner_id: String,
        session_id: String,
        hot_entities: Vec<DurableWorkflowHotEntityWrite>,
        workflow_runs: Vec<DurableWorkflowRunWrite>,
        delivery_receipts: Vec<DurableDeliveryReceiptWrite>,
        prompt_state_jsons: Vec<String>,
        invocation_creator: Option<workflow_invocation_provenance::WorkflowUserInvocation>,
        peer_workflow_start: Option<(
            String,
            workflow_invocation_provenance::PeerWorkflowStartRecord,
        )>,
    },
    WorkflowRuntimeMigration {
        owner_id: String,
        hot_entities: Vec<DurableWorkflowHotEntityWrite>,
        workflow_runs: Vec<DurableWorkflowRunWrite>,
        delivery_receipts: Vec<DurableDeliveryReceiptWrite>,
    },
    WorkflowHistoryMigrationChunk {
        owner_id: String,
        workflow_runs: Vec<DurableWorkflowRunWrite>,
        completed: bool,
    },
    SessionDelete {
        event_id: String,
        timestamp_ms: u64,
        payload_json: String,
        owner_id: String,
        session_id: String,
    },
    PurgeDeletedSession {
        owner_id: String,
        session_id: String,
        agent_ids: Vec<String>,
    },
    RemoveAgentFromDeletingMark {
        event_sequence: i64,
        agent_id: String,
    },
}

#[derive(Debug)]
pub struct DurableWorkflowRunWrite {
    session_id: String,
    run_id: String,
    workflow_id: String,
    status: String,
    created_at_ms: u64,
    completed_at_ms: Option<u64>,
    payload_json: String,
}

#[derive(Debug)]
pub struct DurableWorkflowHotEntityWrite {
    session_id: String,
    entity_kind: String,
    entity_id: String,
    payload_json: String,
}

#[derive(Debug)]
pub struct DurableDeliveryReceiptWrite {
    session_id: String,
    delivery_id: String,
    binding_id: String,
    expires_at_ms: u64,
    payload_json: String,
}

#[derive(Debug)]
pub struct DurableWorkflowSessionWrite {
    session_id: String,
    hot_entities: Vec<DurableWorkflowHotEntityWrite>,
    workflow_runs: Vec<DurableWorkflowRunWrite>,
    delivery_receipts: Vec<DurableDeliveryReceiptWrite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurableStateEvent {
    pub sequence: u64,
    pub event_id: String,
    pub kind: String,
    pub subject_id: Option<String>,
    pub timestamp_ms: u64,
    pub payload: serde_json::Value,
}

impl DurableStateEvent {
    /// The inbox owns queued messages. Ignore persisted copies of its Room
    /// projection before replay decodes any session.
    pub fn without_queued_message_projections(&self) -> std::borrow::Cow<'_, Self> {
        let carries = |session: &serde_json::Value| session.get("queued_agent_messages").is_some();
        let found = self.payload.get("session").is_some_and(carries)
            || self
                .payload
                .get("sessions")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|sessions| sessions.iter().any(carries));
        if !found {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut event = self.clone();
        event.discard_queued_message_projections();
        std::borrow::Cow::Owned(event)
    }

    pub fn discard_queued_message_projections(&mut self) {
        fn discard(session: &mut serde_json::Value) {
            if let Some(session) = session.as_object_mut() {
                session.remove("queued_agent_messages");
            }
        }
        if let Some(session) = self.payload.get_mut("session") {
            discard(session);
        }
        if let Some(sessions) = self
            .payload
            .get_mut("sessions")
            .and_then(serde_json::Value::as_array_mut)
        {
            sessions.iter_mut().for_each(discard);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurableStateSnapshot {
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct DurableCheckpointEntity {
    pub kind: String,
    pub id: String,
    pub payload_json: String,
}

impl DurableKernelStateStore {
    pub fn open_kernel_owned(config: &crate::config::DaemonConfig) -> Result<Self, DaemonError> {
        let mut store = Self::open_owned(config.durable_state_path())?;
        let mut connection =
            Connection::open(store.path()).map_err(|_| DaemonError::LocalTransport {
                operation: "skills.v2.reset",
                message: "cannot open the owned startup connection".into(),
            })?;
        store.skill_catalog_owner = skill_reset_startup::run(&mut connection, &store, config)?;
        if config.kernel_runtime_role != crate::config::KernelRuntimeRole::RemoteLeaseWorker {
            store.agent_release_delivery = Some(Arc::new(
                crate::agent_release_notes::Delivery::open(&store)?,
            ));
        }
        store.workflow_instruction_root = Some(Arc::from(config.workflow_instruction_root()));
        Ok(store)
    }
    pub fn agent_release_delivery(&self) -> Option<&crate::agent_release_notes::Delivery> {
        self.agent_release_delivery.as_deref()
    }

    pub fn owns_skill_catalog(&self) -> bool {
        self.skill_catalog_owner
    }

    pub fn open_owned(path: PathBuf) -> Result<Self, DaemonError> {
        let owner = owner::acquire(&path)?;
        messages::forget::clear_words_left_by_older_versions(&path);
        let mut store = Self::open(path)?;
        store._owner = Some(Arc::new(owner));
        // A deadline counts uptime: the time this kernel was stopped is given back before anything reads it.
        store.resume_agent_deadlines_after_kernel_start()?;
        // Only this store's owning kernel may settle its own crashed workers.
        store
            .reset_app_workers_after_kernel_start()
            .map_err(|_| DaemonError::LocalTransport {
                operation: "durable_state.app_worker_restart",
                message: "App worker lifecycle could not be reset after a kernel start".into(),
            })?;
        Ok(store)
    }

    pub fn open(path: PathBuf) -> Result<Self, DaemonError> {
        let initialize_incremental_vacuum = fs::metadata(&path)
            .map(|metadata| metadata.len() == 0)
            .unwrap_or(true);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.open",
                message: error.to_string(),
            })?;
        }
        let mut connection =
            Connection::open(&path).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.open",
                message: error.to_string(),
            })?;
        // Read through SQLite so an uncheckpointed WAL header takes precedence.
        // Check before changing journal mode or running any schema initialization.
        const STATE_FORMAT_VERSION: i32 = 1;
        let version_error = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.format_version",
            message: error.to_string(),
        };
        let version: i32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(version_error)?;
        if !(0..=STATE_FORMAT_VERSION).contains(&version) {
            return Err(DaemonError::LocalTransport {
                operation: "durable_state.format_version",
                message: format!(
                    "Unsupported kernel state format {version} at {}. This kernel supports format {STATE_FORMAT_VERSION}. State downgrades are unsupported. Use a kernel that supports this state or restore a compatible backup.",
                    path.display()
                ),
            });
        }
        if initialize_incremental_vacuum {
            connection
                .pragma_update(None, "auto_vacuum", "INCREMENTAL")
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.incremental_vacuum_mode",
                    message: error.to_string(),
                })?;
        }
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.wal",
                message: error.to_string(),
            })?;
        // Overwrite deleted cells and B-tree page-split slack with zeros so deleted
        // conversation words never linger in freed or split pages without running VACUUM.
        connection
            .execute_batch("PRAGMA secure_delete=ON;")
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.secure_delete",
                message: error.to_string(),
            })?;
        connection
            .execute_batch(DURABLE_STATE_SCHEMA)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.migrate",
                message: error.to_string(),
            })?;
        // The inbox owns queued messages. Strip the derived projection before
        // any checkpoint format can supply Rooms to startup restore.
        connection
            .transaction()
            .and_then(|transaction| {
                transaction.execute_batch(
                    "UPDATE durable_state_owner_checkpoint_entities
                     SET payload_json=json_remove(payload_json,'$.queued_agent_messages')
                     WHERE entity_kind='sessions'
                       AND json_valid(payload_json)
                       AND json_type(payload_json,'$.queued_agent_messages') IS NOT NULL;
                     UPDATE durable_state_checkpoint_entities
                     SET payload_json=json_remove(payload_json,'$.queued_agent_messages')
                     WHERE entity_kind='sessions'
                       AND json_valid(payload_json)
                       AND json_type(payload_json,'$.queued_agent_messages') IS NOT NULL;
                     UPDATE durable_state_snapshots AS snapshot
                     SET payload_json=json_set(payload_json,'$.sessions',json((
                         SELECT json_group_array(json(CASE room.type
                             WHEN 'object' THEN json_remove(room.value,'$.queued_agent_messages')
                             ELSE snapshot.payload_json -> room.fullkey END) ORDER BY room.key)
                         FROM json_each(snapshot.payload_json,'$.sessions') AS room
                     )))
                     WHERE json_valid(payload_json)
                       AND json_type(payload_json,'$.sessions')='array'
                       AND EXISTS (
                           SELECT 1 FROM json_each(snapshot.payload_json,'$.sessions') AS room
                           WHERE CASE WHEN room.type='object'
                             THEN json_type(room.value,'$.queued_agent_messages') IS NOT NULL
                             ELSE 0 END
                       );",
                )?;
                transaction.commit()
            })
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.migrate_room_checkpoint",
                message: error.to_string(),
            })?;
        worker_prompt_receipts::repair_unreasoned_rejections_once(&mut connection)?;
        storage_full::initialize(&connection)?;
        apps::initialize(&mut connection)?;
        app_publishers::initialize(&mut connection)?;
        app_publisher_operations::initialize(&connection)?;
        app_state::initialize(&mut connection)?;
        app_automations::initialize(&mut connection)?;
        workflow_notifications::initialize(&mut connection)?;
        workflow_gate::initialize(&connection)?;
        agent_lifecycle::initialize(&mut connection)?;
        created_resources::initialize(&connection).map_err(|_| DaemonError::LocalTransport {
            operation: "resource_register.initialize",
            message: "cannot initialize resource register".into(),
        })?;
        decision_holders::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.decision_holders",
            message: error.to_string(),
        })?;
        owner_view::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.owner_view",
            message: error.to_string(),
        })?;
        assistant_default_clear::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.assistant_default_clear",
                message: error.to_string(),
            }
        })?;
        person_inbox::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.person_inbox",
            message: error.to_string(),
        })?;
        messages::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.messages",
            message: error.to_string(),
        })?;
        log_words::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.log_words",
            message: error.to_string(),
        })?;
        local_ui_state::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.local_ui_state",
            message: error.to_string(),
        })?;
        person_contacts::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.person_contacts",
            message: error.to_string(),
        })?;
        joined_accounts::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.joined_accounts",
            message: error.to_string(),
        })?;
        person_doc::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.person_doc",
            message: error.to_string(),
        })?;
        usage_alerts::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.usage_alerts",
            message: error.to_string(),
        })?;
        agent_instructions::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.agent_instructions",
                message: error.to_string(),
            }
        })?;
        event_connection_imports::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.event_connection_imports",
                message: error.to_string(),
            }
        })?;
        retired_sessions::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.retired_sessions",
            message: error.to_string(),
        })?;
        app_inbox::initialize(&connection)?;
        app_worker_lifecycle::initialize(&connection)?;
        app_validations::initialize(&connection).map_err(|_| DaemonError::LocalTransport {
            operation: "durable_state.app_validations",
            message: "App validation schema could not be initialized".into(),
        })?;
        app_file_grants::initialize(&connection)
            .and_then(|()| app_file_exports::initialize(&connection))
            .and_then(|()| app_host_actions::initialize(&connection))
            .and_then(|()| app_connections::initialize(&connection))
            .and_then(|()| app_accounts::initialize(&connection))
            .and_then(|()| app_agent_rules::initialize(&connection))
            .and_then(|()| app_agent_permissions::initialize(&connection))
            .map_err(|_| DaemonError::LocalTransport {
                operation: "durable_state.app_file_grants",
                message: "App file grant schema could not be initialized".into(),
            })?;
        app_logs::initialize(&connection).map_err(|_| DaemonError::LocalTransport {
            operation: "durable_state.app_logs",
            message: "App log schema could not be initialized".into(),
        })?;
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        app_installation_operations::initialize(&connection)?;
        workflow_dispatch_intents::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.workflow_dispatch_intents",
                message: error.to_string(),
            }
        })?;
        trigger_resends::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.trigger_resends",
            message: error.to_string(),
        })?;
        steered_prompts::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.steered_prompts",
            message: error.to_string(),
        })?;
        remote_prompt_settlements::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.remote_prompt_settlements",
                message: error.to_string(),
            }
        })?;
        calls::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.calls",
            message: error.to_string(),
        })?;
        let text_lock =
            text_lock::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.text_lock",
                message: error.to_string(),
            })?;
        trigger_firings::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.trigger_firings",
            message: error.to_string(),
        })?;
        trigger_visitors::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.trigger_visitors",
            message: error.to_string(),
        })?;
        acquired_machines::initialize(&connection).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.acquired_machines",
                message: error.to_string(),
            }
        })?;
        acquire_choices::initialize(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.acquire_choices",
            message: error.to_string(),
        })?;
        // Zero is SQLite's default for both new and previously unstamped databases.
        if version == 0 {
            connection
                .pragma_update(None, "user_version", STATE_FORMAT_VERSION)
                .map_err(version_error)?;
        }
        let initial_event_sequence: i64 = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM durable_state_events",
                [],
                |row| row.get(0),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.initial_event_sequence",
                message: error.to_string(),
            })?;
        let event_writes = Arc::new(DurableEventWriteTracker::with_initial_sequence(
            initial_event_sequence.max(0) as u64,
        ));
        let deadline_clock = Arc::new(agent_lifecycle::DeadlineClockState::initialize(
            &connection,
        )?);
        let outside_followed = Arc::new(agent_lifecycle::outside::Followed::default());
        let startup_set_aside = Arc::new(StartupSetAsideStore::default());
        let writer = DurableStateWriter::start(
            &path,
            Arc::clone(&outside_followed),
            Arc::clone(&event_writes),
            Arc::clone(&deadline_clock),
            Arc::clone(&startup_set_aside),
        )?;
        connection
            .pragma_update(None, "query_only", true)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.read_only",
                message: error.to_string(),
            })?;
        // The maintenance passes repeat more statements than the default 16; an evicted one is compiled again each time.
        connection.set_prepared_statement_cache_capacity(64);
        Ok(Self {
            path,
            connection: Arc::new(Mutex::new(connection)),
            writer: Arc::new(writer),
            workflow_runtime_transition_lock: Arc::new(Mutex::new(())),
            app_wake_changed: Arc::new(tokio::sync::Notify::new()),
            app_request_changed: Arc::new(tokio::sync::Notify::new()),
            #[cfg(any(test, feature = "test-support"))]
            app_wake_poll_count: Arc::new(AtomicU64::new(0)),
            agent_lifecycle_committed: Arc::new(tokio::sync::Notify::new()),
            event_writes,
            deadline_clock,
            wake_scheduler_notify: Arc::new(tokio::sync::Notify::new()),
            appended_events: tokio::sync::broadcast::channel(APPENDED_EVENT_BACKLOG).0,
            _owner: None,
            workflow_history_authority: Default::default(),
            outside_followed,
            skill_catalog_owner: false,
            agent_release_delivery: None,
            workflow_instruction_root: None,
            deleted_agents: Default::default(),
            active_release_cache: Default::default(),
            text_lock: Arc::new(text_lock),
            startup_set_aside,
        })
    }

    pub fn startup_set_aside(&self) -> &StartupSetAsideStore {
        &self.startup_set_aside
    }

    pub fn has_startup_set_aside_records(&self) -> bool {
        self.startup_set_aside.has_any()
    }

    pub fn is_room_set_aside(&self, session_id: &str) -> bool {
        self.startup_set_aside.is_room_affected(session_id)
    }

    /// Logs startup set-aside counts together with event-log entry count and size when any
    /// damaged or unrecognized records were seen at startup.
    pub fn log_startup_set_aside_summary(&self) {
        if !self.startup_set_aside.has_any() && !self.startup_set_aside.has_unknown() {
            return;
        }
        let (event_log_entries, event_log_payload_bytes) = self
            .lock_connection("durable_state.event_log_size_for_set_aside")
            .ok()
            .and_then(|connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*), COALESCE(SUM(LENGTH(payload_json)), 0)
                         FROM durable_state_events",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?.max(0) as u64,
                                row.get::<_, i64>(1)?.max(0) as u64,
                            ))
                        },
                    )
                    .ok()
            })
            .unwrap_or((0, 0));
        let database_file_bytes = fs::metadata(&self.path).map(|meta| meta.len()).unwrap_or(0);
        self.startup_set_aside.log_summary_with_event_log_stats(
            event_log_entries,
            event_log_payload_bytes,
            database_file_bytes,
        );
    }

    pub fn committed_event_sequence(&self) -> u64 {
        self.event_writes.latest_sequence()
    }

    pub async fn wait_for_event_written_after(&self, seen_sequence: u64) {
        loop {
            let notified = self.event_writes.written.notified();
            tokio::pin!(notified);
            // Register interest before checking the atomic so a commit between
            // the check and await cannot be missed.
            notified.as_mut().enable();
            if self.committed_event_sequence() > seen_sequence {
                return;
            }
            notified.await;
        }
    }

    pub fn has_agent_deadlines(&self) -> bool {
        self.deadline_clock.has_deadlines()
    }

    pub fn last_deadline_clock_beat_ms(&self) -> u64 {
        self.deadline_clock.last_beat_ms()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn app_wake_poll_count(&self) -> u64 {
        self.app_wake_poll_count.load(Ordering::Acquire)
    }

    pub fn append_event(
        &self,
        kind: impl Into<String>,
        subject_id: Option<String>,
        payload: serde_json::Value,
    ) -> Result<DurableStateEvent, DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        let event_id = format!("state_evt_{timestamp_ms}_{}", rand_suffix());
        let kind = kind.into();
        let (payload_json, pending_preserved) = if self.startup_set_aside.has_preserved() {
            let mut disk_payload = payload.clone();
            let pending = self
                .startup_set_aside
                .prepare_preserved_fields_for_durable_event(&kind, &mut disk_payload);
            (serde_json::to_string(&disk_payload), pending)
        } else {
            (serde_json::to_string(&payload), Default::default())
        };
        let payload_json = payload_json.map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.encode_event",
            message: error.to_string(),
        })?;
        let sequence = self.writer.execute(DurableWriteOperation::Event {
            event_id: event_id.clone(),
            kind: kind.clone(),
            subject_id: subject_id.clone(),
            timestamp_ms,
            payload_json,
        })?;
        self.startup_set_aside
            .commit_preserved_mutations(pending_preserved);
        let event = DurableStateEvent {
            sequence,
            event_id,
            kind,
            subject_id,
            timestamp_ms,
            payload,
        };
        if self.appended_events.receiver_count() > 0 {
            let _ = self.appended_events.send(event.clone());
        }
        Ok(event)
    }

    /// Queues an event nobody waits for; it commits with the writer's next batch and is
    /// not announced to live subscribers.
    pub fn append_event_detached(
        &self,
        kind: impl Into<String>,
        subject_id: Option<String>,
        mut payload: serde_json::Value,
    ) -> Result<(), DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        let kind = kind.into();
        let pending_preserved = if self.startup_set_aside.has_preserved() {
            self.startup_set_aside
                .prepare_preserved_fields_for_durable_event(&kind, &mut payload)
        } else {
            Default::default()
        };
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_event",
                message: error.to_string(),
            })?;
        let (response, _) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::Ordinary(DurableWriteRequest {
                observation: None,
                operation: DurableWriteOperation::Event {
                    event_id: format!("state_evt_{timestamp_ms}_{}", rand_suffix()),
                    kind,
                    subject_id,
                    timestamp_ms,
                    payload_json,
                },
                response,
            }))?;
        self.startup_set_aside
            .commit_preserved_mutations(pending_preserved);
        Ok(())
    }

    /// Every event appended through `append_event` from now on, for live subscribers.
    pub fn subscribe_appended_events(&self) -> tokio::sync::broadcast::Receiver<DurableStateEvent> {
        self.appended_events.subscribe()
    }

    pub fn append_quiescence_snapshot(
        &self,
        kernel_id: &str,
        payload: serde_json::Value,
    ) -> Result<DurableStateEvent, DaemonError> {
        if self.has_startup_set_aside_records() {
            // Row 3248: never prune prior durable events while any startup record
            // is set aside; append without deleting earlier rows.
            return self.append_event(
                QUIESCENCE_STATE_SNAPSHOT_KIND,
                Some(kernel_id.to_string()),
                payload,
            );
        }
        let timestamp_ms = unix_epoch_ms();
        let event_id = format!("state_evt_{timestamp_ms}_{}", rand_suffix());
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_event",
                message: error.to_string(),
            })?;
        let sequence = self
            .writer
            .execute(DurableWriteOperation::QuiescenceSnapshotEvent {
                event_id: event_id.clone(),
                subject_id: kernel_id.to_string(),
                timestamp_ms,
                payload_json,
            })?;
        Ok(DurableStateEvent {
            sequence,
            event_id,
            kind: QUIESCENCE_STATE_SNAPSHOT_KIND.to_string(),
            subject_id: Some(kernel_id.to_string()),
            timestamp_ms,
            payload,
        })
    }

    pub fn load_events_after(&self, sequence: u64) -> Result<Vec<DurableStateEvent>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_events")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE sequence > ?1
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events",
                message: error.to_string(),
            })?;
        let mut rows = statement.query(params![sequence as i64]).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.load_events",
                message: error.to_string(),
            }
        })?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_events",
            message: error.to_string(),
        })? {
            let payload_json =
                row.get::<_, String>(5)
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "durable_state.load_events",
                        message: error.to_string(),
                    })?;
            events.push(DurableStateEvent {
                sequence: row.get::<_, i64>(0).unwrap_or_default().max(0) as u64,
                event_id: row.get::<_, String>(1).unwrap_or_default(),
                kind: row.get::<_, String>(2).unwrap_or_default(),
                subject_id: row.get::<_, Option<String>>(3).unwrap_or_default(),
                timestamp_ms: row.get::<_, i64>(4).unwrap_or_default().max(0) as u64,
                payload: serde_json::from_str(&payload_json).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: "durable_state.decode_event",
                        message: error.to_string(),
                    }
                })?,
            });
        }
        Ok(events)
    }

    pub fn load_events_after_batch(
        &self,
        sequence: u64,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        self.load_replay_events_after_batch(sequence, limit)
            .map_err(|failure| *failure.error)
    }

    fn load_replay_events_after_batch(
        &self,
        sequence: u64,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, ReplayFailure> {
        let limit = limit.clamp(1, 4_096);
        let connection = self.lock_connection("durable_state.load_events_after_batch")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE sequence > ?1
                 ORDER BY sequence ASC
                 LIMIT ?2",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_after_batch",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![sequence as i64, limit as i64])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_after_batch",
                message: error.to_string(),
            })?;
        let mut events = Vec::with_capacity(limit);
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_events_after_batch",
            message: error.to_string(),
        })? {
            events.push(decode_replay_event(
                row,
                "durable_state.decode_event_batch",
            )?);
        }
        Ok(events)
    }

    pub fn load_resilient_replay_events_after_batch(
        &self,
        sequence: u64,
        limit: usize,
    ) -> Result<Vec<ResilientReplayEvent>, DaemonError> {
        let limit = limit.clamp(1, 4_096);
        let connection = self.lock_connection("durable_state.load_events_after_batch")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE sequence > ?1
                 ORDER BY sequence ASC
                 LIMIT ?2",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_after_batch",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![sequence as i64, limit as i64])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_after_batch",
                message: error.to_string(),
            })?;
        let mut events = Vec::with_capacity(limit);
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_events_after_batch",
            message: error.to_string(),
        })? {
            events.push(decode_resilient_replay_event(row));
        }
        Ok(events)
    }

    pub fn load_restore_events_after_batch(
        &self,
        sequence: u64,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, ReplayFailure> {
        let limit = limit.clamp(1, 4_096);
        let connection = self.lock_connection("durable_state.load_restore_events_after_batch")?;
        let mut statement = connection
            .prepare(
                "SELECT event.sequence, event.event_id, event.kind, event.subject_id,
                        event.timestamp_ms, event.payload_json
                 FROM durable_state_events event
                 WHERE event.sequence > ?1
                   AND event.kind <> 'workflow.runtime.updated'
                   AND (
                     event.kind <> 'session.updated'
                     OR event.subject_id IS NULL
                     OR event.sequence = (
                       SELECT MAX(latest.sequence)
                       FROM durable_state_events latest
                       WHERE latest.sequence > ?1
                         AND latest.subject_id = event.subject_id
                         AND latest.kind = 'session.updated'
                     )
                     -- The first update after a close reopens the Room. Its agents
                     -- must see it before any later pin or schedule snapshot.
                     OR EXISTS (
                       SELECT 1 FROM durable_state_events closed
                       WHERE closed.kind = 'session.ended'
                         AND closed.subject_id = event.subject_id
                         AND closed.sequence < event.sequence
                         AND closed.sequence > COALESCE((
                           SELECT MAX(prior.sequence) FROM durable_state_events prior
                           WHERE prior.kind = 'session.updated'
                             AND prior.subject_id = event.subject_id
                             AND prior.sequence < event.sequence
                         ), 0)
                     )
                   )
                   AND (
                     event.kind <> 'agent.runtime_profile_updated'
                     OR event.subject_id IS NULL
                     OR event.sequence = (
                       SELECT MAX(latest.sequence)
                       FROM durable_state_events latest
                       WHERE latest.sequence > ?1
                         AND latest.subject_id = event.subject_id
                         AND latest.kind = 'agent.runtime_profile_updated'
                     )
                   )
                 ORDER BY event.sequence ASC
                 LIMIT ?2",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_restore_events_after_batch",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![sequence as i64, limit as i64])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_restore_events_after_batch",
                message: error.to_string(),
            })?;
        let mut events = Vec::with_capacity(limit);
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_restore_events_after_batch",
            message: error.to_string(),
        })? {
            events.push(decode_replay_event(
                row,
                "durable_state.decode_restore_event_batch",
            )?);
        }
        Ok(events)
    }

    pub fn load_resilient_restore_events_after_batch(
        &self,
        sequence: u64,
        limit: usize,
    ) -> Result<Vec<ResilientReplayEvent>, DaemonError> {
        let limit = limit.clamp(1, 4_096);
        let connection = self.lock_connection("durable_state.load_restore_events_after_batch")?;
        let mut statement = connection
            .prepare_cached(
                "SELECT event.sequence, event.event_id, event.kind, event.subject_id,
                        event.timestamp_ms, event.payload_json
                 FROM durable_state_events event
                 WHERE event.sequence > ?1
                   AND event.kind <> 'workflow.runtime.updated'
                   AND (
                     event.kind <> 'session.updated'
                     OR event.subject_id IS NULL
                     OR event.sequence = (
                       SELECT MAX(latest.sequence)
                       FROM durable_state_events latest
                       WHERE latest.sequence > ?1
                         AND latest.subject_id = event.subject_id
                         AND latest.kind = 'session.updated'
                     )
                     OR EXISTS (
                       SELECT 1 FROM durable_state_events closed
                       WHERE closed.kind = 'session.ended'
                         AND closed.subject_id = event.subject_id
                         AND closed.sequence < event.sequence
                         AND closed.sequence > COALESCE((
                           SELECT MAX(prior.sequence) FROM durable_state_events prior
                           WHERE prior.kind = 'session.updated'
                             AND prior.subject_id = event.subject_id
                             AND prior.sequence < event.sequence
                         ), 0)
                     )
                   )
                   AND (
                     event.kind <> 'agent.runtime_profile_updated'
                     OR event.subject_id IS NULL
                     OR event.sequence = (
                       SELECT MAX(latest.sequence)
                       FROM durable_state_events latest
                       WHERE latest.sequence > ?1
                         AND latest.subject_id = event.subject_id
                         AND latest.kind = 'agent.runtime_profile_updated'
                     )
                   )
                 ORDER BY event.sequence ASC
                 LIMIT ?2",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_restore_events_after_batch",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![sequence as i64, limit as i64])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_restore_events_after_batch",
                message: error.to_string(),
            })?;
        let mut events = Vec::with_capacity(limit);
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_restore_events_after_batch",
            message: error.to_string(),
        })? {
            events.push(decode_resilient_replay_event(row));
        }
        Ok(events)
    }

    /// Returns only the newest coalesced `session.updated` and `agent.runtime_profile_updated`
    /// row per `(kind, subject_id)` strictly after `after_sequence`, so resilient startup can
    /// detect an unreadable newest coalesced row before replay and schedule its latest readable
    /// predecessor at its original sequence position.
    pub fn load_latest_coalesced_subject_events(
        &self,
        after_sequence: u64,
    ) -> Result<Vec<ResilientReplayEvent>, DaemonError> {
        let connection =
            self.lock_connection("durable_state.load_latest_coalesced_subject_events")?;
        let mut statement = connection
            .prepare_cached(
                "SELECT event.sequence, event.event_id, event.kind, event.subject_id,
                        event.timestamp_ms, event.payload_json
                 FROM durable_state_events event
                 JOIN (
                   SELECT kind, subject_id, MAX(sequence) AS max_sequence
                   FROM durable_state_events
                   WHERE sequence > ?1
                     AND kind IN ('session.updated', 'agent.runtime_profile_updated')
                     AND subject_id IS NOT NULL
                   GROUP BY kind, subject_id
                 ) latest
                   ON event.sequence = latest.max_sequence
                 ORDER BY event.sequence ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_latest_coalesced_subject_events",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![after_sequence as i64])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_latest_coalesced_subject_events",
                message: error.to_string(),
            })?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_latest_coalesced_subject_events",
            message: error.to_string(),
        })? {
            events.push(decode_resilient_replay_event(row));
        }
        Ok(events)
    }

    /// Walks backwards through prior events for one `(kind, subject_id)` strictly between
    /// `after_sequence` and `before_sequence`, skipping rows with corrupt JSON. Called only
    /// when a coalesced newest `session.updated` or `agent.runtime_profile_updated` row fails
    /// to decode or apply, so healthy startups pay zero cost.
    pub fn load_prior_subject_events_desc(
        &self,
        kind: &str,
        subject_id: &str,
        after_sequence: u64,
        before_sequence: u64,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_prior_subject_events_desc")?;
        // Never walk back past a terminal event for this subject (e.g. `session.ended` /
        // `session.deleted` / `agent.deleted`), so recovering a prior update can never reopen
        // an ended Room or resurrect a deleted Room or agent.
        let latest_terminal_sequence: Option<u64> = match kind {
            "session.updated" => connection
                .query_row(
                    "SELECT MAX(sequence)
                     FROM durable_state_events
                     WHERE kind IN ('session.ended', 'session.deleted')
                       AND subject_id = ?1
                       AND sequence > ?2
                       AND sequence < ?3",
                    params![subject_id, after_sequence as i64, before_sequence as i64],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.load_prior_subject_events_desc",
                    message: error.to_string(),
                })?
                .map(|seq| seq.max(0) as u64),
            "agent.runtime_profile_updated" => connection
                .query_row(
                    "SELECT MAX(sequence)
                     FROM durable_state_events
                     WHERE kind = 'agent.deleted'
                       AND subject_id = ?1
                       AND sequence > ?2
                       AND sequence < ?3",
                    params![subject_id, after_sequence as i64, before_sequence as i64],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.load_prior_subject_events_desc",
                    message: error.to_string(),
                })?
                .map(|seq| seq.max(0) as u64),
            _ => None,
        };
        let effective_after = after_sequence.max(latest_terminal_sequence.unwrap_or(0));
        let mut statement = connection
            .prepare_cached(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE kind = ?1
                   AND subject_id = ?2
                   AND sequence > ?3
                   AND sequence < ?4
                 ORDER BY sequence DESC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_prior_subject_events_desc",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![
                kind,
                subject_id,
                effective_after as i64,
                before_sequence as i64
            ])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_prior_subject_events_desc",
                message: error.to_string(),
            })?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_prior_subject_events_desc",
            message: error.to_string(),
        })? {
            if let ResilientReplayEvent::Valid(event) = decode_resilient_replay_event(row) {
                events.push(event);
            }
        }
        Ok(events)
    }

    pub fn load_events_by_kind(&self, kind: &str) -> Result<Vec<DurableStateEvent>, DaemonError> {
        self.load_restore_events_by_kind(kind)
            .map_err(|failure| *failure.error)
    }

    /// Like `load_events_by_kind`, but a row that does not decode names its record.
    pub fn load_restore_events_by_kind(
        &self,
        kind: &str,
    ) -> Result<Vec<DurableStateEvent>, ReplayFailure> {
        let connection = self.lock_connection("durable_state.load_events_by_kind")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE kind = ?1
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_by_kind",
                message: error.to_string(),
            })?;
        let mut rows =
            statement
                .query(params![kind])
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.load_events_by_kind",
                    message: error.to_string(),
                })?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_events_by_kind",
            message: error.to_string(),
        })? {
            events.push(decode_replay_event(row, "durable_state.decode_event")?);
        }
        Ok(events)
    }

    pub fn load_resilient_events_by_kind(
        &self,
        kind: &str,
    ) -> Result<Vec<ResilientReplayEvent>, DaemonError> {
        let connection = self.lock_connection("durable_state.load_events_by_kind")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 WHERE kind = ?1
                 ORDER BY sequence ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.load_events_by_kind",
                message: error.to_string(),
            })?;
        let mut rows =
            statement
                .query(params![kind])
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.load_events_by_kind",
                    message: error.to_string(),
                })?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.load_events_by_kind",
            message: error.to_string(),
        })? {
            events.push(decode_resilient_replay_event(row));
        }
        Ok(events)
    }

    pub fn load_subject_events(
        &self,
        subject_id: &str,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        self.query_subject_events(
            "durable_state.load_subject_events",
            "WHERE subject_id = ?1",
            vec![SqlValue::from(subject_id.to_string())],
            limit,
        )
    }

    pub fn load_subject_events_by_kind(
        &self,
        subject_id: &str,
        kind: &str,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        self.query_subject_events(
            "durable_state.load_subject_events_by_kind",
            "WHERE subject_id = ?1 AND kind = ?2",
            vec![
                SqlValue::from(subject_id.to_string()),
                SqlValue::from(kind.to_string()),
            ],
            limit,
        )
    }

    /// The newest `limit` events of a subject whose kind starts with one of `prefixes`, oldest
    /// first. The kinds are chosen before the limit, so other events never push them out.
    pub fn load_subject_events_by_kind_prefixes(
        &self,
        subject_id: &str,
        prefixes: &[&str],
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        if prefixes.is_empty() {
            return Ok(Vec::new());
        }
        let mut parameters = vec![SqlValue::from(subject_id.to_string())];
        let mut matches = Vec::new();
        for (index, prefix) in prefixes.iter().enumerate() {
            let number = index + 2;
            matches.push(format!("substr(kind, 1, length(?{number})) = ?{number}"));
            parameters.push(SqlValue::from((*prefix).to_string()));
        }
        self.query_subject_events(
            "durable_state.load_subject_events_by_kind_prefixes",
            &format!("WHERE subject_id = ?1 AND ({})", matches.join(" OR ")),
            parameters,
            limit,
        )
    }

    /// Runs `WHERE ...` over one subject's events, newest first up to `limit` (1 to 200), and
    /// returns them oldest first. `parameters` fill `?1`, `?2`, ... of the clause.
    fn query_subject_events(
        &self,
        operation: &'static str,
        filter: &str,
        parameters: Vec<SqlValue>,
        limit: usize,
    ) -> Result<Vec<DurableStateEvent>, DaemonError> {
        let transport = |message: String| DaemonError::LocalTransport { operation, message };
        let limit = limit.clamp(1, 200);
        let connection = self.lock_connection(operation)?;
        let mut statement = connection
            .prepare(&format!(
                "SELECT sequence, event_id, kind, subject_id, timestamp_ms, payload_json
                 FROM durable_state_events
                 {filter}
                 ORDER BY sequence DESC
                 LIMIT {limit}"
            ))
            .map_err(|error| transport(error.to_string()))?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(parameters))
            .map_err(|error| transport(error.to_string()))?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(|error| transport(error.to_string()))? {
            let payload_json = row
                .get::<_, String>(5)
                .map_err(|error| transport(error.to_string()))?;
            events.push(DurableStateEvent {
                sequence: row.get::<_, i64>(0).unwrap_or_default().max(0) as u64,
                event_id: row.get::<_, String>(1).unwrap_or_default(),
                kind: row.get::<_, String>(2).unwrap_or_default(),
                subject_id: row.get::<_, Option<String>>(3).unwrap_or_default(),
                timestamp_ms: row.get::<_, i64>(4).unwrap_or_default().max(0) as u64,
                payload: serde_json::from_str(&payload_json).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: "durable_state.decode_event",
                        message: error.to_string(),
                    }
                })?,
            });
        }
        events.reverse();
        Ok(events)
    }

    pub fn latest_event_sequence(&self) -> Result<u64, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_event_sequence")?;
        let sequence = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM durable_state_events",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.latest_event_sequence",
                message: error.to_string(),
            })?;
        Ok(sequence.max(0) as u64)
    }

    pub fn event_tail_statistics(
        &self,
        after_sequence: u64,
    ) -> Result<DurableEventTailStatistics, DaemonError> {
        let connection = self.lock_connection("durable_state.event_tail_statistics")?;
        let (event_count, encoded_bytes, oldest_timestamp_ms, latest_sequence) = connection
            .query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(
                            length(CAST(event_id AS BLOB))
                          + length(CAST(kind AS BLOB))
                          + COALESCE(length(CAST(subject_id AS BLOB)), 0)
                          + length(CAST(payload_json AS BLOB))
                          + 24
                        ), 0),
                        MIN(timestamp_ms),
                        COALESCE(MAX(sequence), ?1)
                 FROM durable_state_events
                 WHERE sequence > ?1",
                params![after_sequence as i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.event_tail_statistics",
                message: error.to_string(),
            })?;
        Ok(DurableEventTailStatistics {
            event_count: event_count.max(0) as u64,
            encoded_bytes: encoded_bytes.max(0) as u64,
            oldest_timestamp_ms: oldest_timestamp_ms.map(|value| value.max(0) as u64),
            latest_sequence: latest_sequence.max(0) as u64,
        })
    }

    pub fn latest_checkpoint_marker_for_owner(
        &self,
        owner_id: &str,
    ) -> Result<DurableCheckpointMarker, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_checkpoint_marker")?;
        let marker = connection
            .query_row(
                "SELECT sequence, timestamp_ms
                 FROM durable_state_owner_checkpoint_manifest
                 WHERE owner_id = ?1",
                params![owner_id],
                |row| {
                    Ok(DurableCheckpointMarker {
                        sequence: row.get::<_, i64>(0)?.max(0) as u64,
                        timestamp_ms: row.get::<_, i64>(1)?.max(0) as u64,
                    })
                },
            )
            .optional()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.latest_checkpoint_marker",
                message: error.to_string(),
            })?;
        drop(connection);
        if let Some(marker) = marker {
            return Ok(marker);
        }
        Ok(self
            .latest_snapshot_for_owner(owner_id)?
            .map(|snapshot| DurableCheckpointMarker {
                sequence: snapshot.sequence,
                timestamp_ms: snapshot.timestamp_ms,
            })
            .unwrap_or_default())
    }

    pub fn latest_snapshot_sequence(&self) -> Result<u64, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_snapshot_sequence")?;
        let sequence = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM (
                    SELECT sequence FROM durable_state_snapshots
                    UNION ALL
                    SELECT sequence FROM durable_state_checkpoint_manifest
                    UNION ALL
                    SELECT sequence FROM durable_state_owner_checkpoint_manifest
                 )",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.latest_snapshot_sequence",
                message: error.to_string(),
            })?;
        Ok(sequence.max(0) as u64)
    }

    pub fn latest_snapshot_sequence_for_owner(&self, owner_id: &str) -> Result<u64, DaemonError> {
        Ok(self
            .latest_snapshot_for_owner(owner_id)?
            .map(|snapshot| snapshot.sequence)
            .unwrap_or_default())
    }

    pub fn save_snapshot(
        &self,
        sequence: u64,
        payload: serde_json::Value,
    ) -> Result<DurableStateSnapshot, DaemonError> {
        let timestamp_ms = unix_epoch_ms();
        if self.has_startup_set_aside_records() {
            // Row 3248: never write a whole-state snapshot over stored records when
            // startup set aside any damaged or unrecognized record.
            return Ok(DurableStateSnapshot {
                sequence,
                timestamp_ms,
                payload,
            });
        }
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_snapshot",
                message: error.to_string(),
            })?;
        self.writer.execute(DurableWriteOperation::Snapshot {
            sequence,
            timestamp_ms,
            payload_json,
        })?;
        Ok(DurableStateSnapshot {
            sequence,
            timestamp_ms,
            payload,
        })
    }

    pub fn latest_snapshot(&self) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        Ok([
            self.latest_entity_checkpoint(None)?,
            self.latest_unscoped_entity_checkpoint()?,
            self.latest_legacy_snapshot()?,
        ]
        .into_iter()
        .flatten()
        .max_by_key(|snapshot| (snapshot.sequence, snapshot.timestamp_ms)))
    }

    fn latest_legacy_snapshot(&self) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_snapshot")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, timestamp_ms, payload_json
                 FROM durable_state_snapshots
                 ORDER BY sequence DESC, snapshot_id DESC
                 LIMIT 1",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.latest_snapshot",
                message: error.to_string(),
            })?;
        let result = statement.query_row([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        });
        let (sequence, timestamp_ms, payload_json) = match result {
            Ok(value) => value,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(error) => {
                return Err(DaemonError::LocalTransport {
                    operation: "durable_state.latest_snapshot",
                    message: error.to_string(),
                });
            }
        };
        let legacy = DurableStateSnapshot {
            sequence: sequence.max(0) as u64,
            timestamp_ms: timestamp_ms.max(0) as u64,
            payload: serde_json::from_str(&payload_json).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "durable_state.decode_snapshot",
                    message: error.to_string(),
                }
            })?,
        };
        Ok(Some(legacy))
    }

    pub fn save_entity_checkpoint(
        &self,
        owner_id: &str,
        sequence: u64,
        entities: Vec<DurableCheckpointEntity>,
    ) -> Result<DurableStateSnapshot, DaemonError> {
        if self.has_startup_set_aside_records() {
            // Row 3248: never overwrite checkpoints or prune older events while any stored
            // record was set aside at startup.
            return Ok(self
                .latest_entity_checkpoint_with_mode(Some(owner_id), true)?
                .unwrap_or_else(|| DurableStateSnapshot {
                    sequence: 0,
                    timestamp_ms: unix_epoch_ms(),
                    payload: serde_json::Value::Object(empty_checkpoint_payload()),
                }));
        }
        let timestamp_ms = unix_epoch_ms();
        self.writer
            .execute(DurableWriteOperation::EntityCheckpoint {
                owner_id: owner_id.to_string(),
                sequence,
                timestamp_ms,
                entities,
            })?;
        self.latest_entity_checkpoint(Some(owner_id))?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "durable_state.load_saved_entity_checkpoint",
                message: "entity checkpoint manifest was not visible after commit".to_string(),
            })
    }

    pub fn latest_snapshot_for_owner(
        &self,
        owner_id: &str,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        self.latest_snapshot_for_owner_with_mode(owner_id, false)
    }

    pub fn latest_snapshot_for_owner_resilient(
        &self,
        owner_id: &str,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        self.latest_snapshot_for_owner_with_mode(owner_id, true)
    }

    fn latest_snapshot_for_owner_with_mode(
        &self,
        owner_id: &str,
        resilient: bool,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        let legacy_checkpoint = self
            .latest_unscoped_entity_checkpoint_with_mode(resilient)?
            .filter(|snapshot| snapshot_payload_has_owner(&snapshot.payload, owner_id));
        Ok([
            self.latest_entity_checkpoint_with_mode(Some(owner_id), resilient)?,
            legacy_checkpoint,
            self.latest_legacy_snapshot_for_owner_with_mode(owner_id, resilient)?,
        ]
        .into_iter()
        .flatten()
        .max_by_key(|snapshot| (snapshot.sequence, snapshot.timestamp_ms)))
    }

    fn latest_unscoped_entity_checkpoint(
        &self,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        self.latest_unscoped_entity_checkpoint_with_mode(false)
    }

    fn latest_unscoped_entity_checkpoint_with_mode(
        &self,
        resilient: bool,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_legacy_entity_checkpoint")?;
        let manifest = connection.query_row(
            "SELECT sequence, timestamp_ms FROM durable_state_checkpoint_manifest
             ORDER BY sequence DESC LIMIT 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        );
        let (sequence, timestamp_ms) = match manifest {
            Ok(manifest) => manifest,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(error) => {
                return Err(DaemonError::LocalTransport {
                    operation: "durable_state.latest_legacy_entity_checkpoint",
                    message: error.to_string(),
                });
            }
        };
        let mut statement = connection
            .prepare(
                "SELECT entity_kind, payload_json, entity_id
                 FROM durable_state_checkpoint_entities
                 ORDER BY entity_kind ASC, entity_id ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.prepare_legacy_entity_checkpoint",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query([])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.query_legacy_entity_checkpoint",
                message: error.to_string(),
            })?;
        let mut payload = empty_checkpoint_payload();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_legacy_entity_checkpoint",
            message: error.to_string(),
        })? {
            if resilient {
                push_checkpoint_entity_resilient(
                    &mut payload,
                    row,
                    "legacy_checkpoint_entities",
                    &self.startup_set_aside,
                );
            } else {
                push_checkpoint_entity(&mut payload, row, "legacy")?;
            }
        }
        Ok(Some(DurableStateSnapshot {
            sequence: sequence.max(0) as u64,
            timestamp_ms: timestamp_ms.max(0) as u64,
            payload: serde_json::Value::Object(payload),
        }))
    }

    fn latest_entity_checkpoint(
        &self,
        owner_id: Option<&str>,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        self.latest_entity_checkpoint_with_mode(owner_id, false)
    }

    fn latest_entity_checkpoint_with_mode(
        &self,
        owner_id: Option<&str>,
        resilient: bool,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        let connection = self.lock_connection("durable_state.latest_entity_checkpoint")?;
        let manifest = match owner_id {
            Some(owner_id) => connection.query_row(
                "SELECT owner_id, sequence, timestamp_ms
                 FROM durable_state_owner_checkpoint_manifest
                 WHERE owner_id = ?1",
                params![owner_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            ),
            None => connection.query_row(
                "SELECT owner_id, sequence, timestamp_ms
                 FROM durable_state_owner_checkpoint_manifest
                 ORDER BY sequence DESC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            ),
        };
        let (checkpoint_owner_id, sequence, timestamp_ms) = match manifest {
            Ok(manifest) => manifest,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(error) => {
                return Err(DaemonError::LocalTransport {
                    operation: "durable_state.latest_entity_checkpoint",
                    message: error.to_string(),
                });
            }
        };
        let mut statement = connection
            .prepare(
                "SELECT entity_kind, payload_json, entity_id
                 FROM durable_state_owner_checkpoint_entities
                 WHERE owner_id = ?1
                 ORDER BY entity_kind ASC, entity_id ASC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.prepare_entity_checkpoint",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query(params![checkpoint_owner_id])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.query_entity_checkpoint",
                message: error.to_string(),
            })?;
        let mut payload = [
            "sessions",
            "prompt_private_states",
            "agents",
            "slices",
            "slice_saved_states",
            "slice_backups",
            "metaagent_event_records",
            "metaagent_event_subscriptions",
        ]
        .into_iter()
        .map(|kind| (kind.to_string(), serde_json::Value::Array(Vec::new())))
        .collect::<serde_json::Map<_, _>>();
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_entity_checkpoint",
            message: error.to_string(),
        })? {
            if resilient {
                push_checkpoint_entity_resilient(
                    &mut payload,
                    row,
                    "checkpoint_entities",
                    &self.startup_set_aside,
                );
            } else {
                let kind =
                    row.get::<_, String>(0)
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "durable_state.decode_entity_checkpoint_kind",
                            message: error.to_string(),
                        })?;
                let encoded =
                    row.get::<_, String>(1)
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "durable_state.decode_entity_checkpoint_payload",
                            message: error.to_string(),
                        })?;
                let value = serde_json::from_str(&encoded).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: "durable_state.decode_entity_checkpoint_json",
                        message: error.to_string(),
                    }
                })?;
                payload
                    .entry(kind)
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()))
                    .as_array_mut()
                    .expect("checkpoint entity group should be an array")
                    .push(value);
            }
        }
        Ok(Some(DurableStateSnapshot {
            sequence: sequence.max(0) as u64,
            timestamp_ms: timestamp_ms.max(0) as u64,
            payload: serde_json::Value::Object(payload),
        }))
    }

    fn latest_legacy_snapshot_for_owner_with_mode(
        &self,
        owner_id: &str,
        resilient: bool,
    ) -> Result<Option<DurableStateSnapshot>, DaemonError> {
        let connection = self.lock_connection("durable_state.legacy_snapshots")?;
        let mut statement = connection
            .prepare(
                "SELECT sequence, timestamp_ms, payload_json
                 FROM durable_state_snapshots
                 ORDER BY sequence DESC, snapshot_id DESC",
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.legacy_snapshots",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query([])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.legacy_snapshots",
                message: error.to_string(),
            })?;
        while let Some(row) = rows.next().map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.legacy_snapshots",
            message: error.to_string(),
        })? {
            let payload_json = match row.get::<_, String>(2) {
                Ok(json) => json,
                Err(_) if resilient => {
                    self.startup_set_aside.record(
                        "legacy_snapshots",
                        "snapshot",
                        None,
                        false,
                        false,
                        false,
                    );
                    continue;
                }
                Err(error) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "durable_state.legacy_snapshots",
                        message: error.to_string(),
                    });
                }
            };
            let payload = match serde_json::from_str(&payload_json) {
                Ok(value) => value,
                Err(_) if resilient => {
                    self.startup_set_aside.record(
                        "legacy_snapshots",
                        "snapshot",
                        None,
                        false,
                        false,
                        false,
                    );
                    continue;
                }
                Err(error) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "durable_state.decode_snapshot",
                        message: error.to_string(),
                    });
                }
            };
            let snapshot = DurableStateSnapshot {
                sequence: row.get::<_, i64>(0).unwrap_or_default().max(0) as u64,
                timestamp_ms: row.get::<_, i64>(1).unwrap_or_default().max(0) as u64,
                payload,
            };
            if snapshot_payload_has_owner(&snapshot.payload, owner_id) {
                return Ok(Some(snapshot));
            }
        }
        Ok(None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_connection_locked_for_test<T>(
        &self,
        hold: impl FnOnce() -> T,
    ) -> Result<T, DaemonError> {
        let _connection = self.lock_connection("test held durable connection")?;
        Ok(hold())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reclaim_unused_pages_incrementally(
        &self,
        max_pages: u32,
    ) -> Result<DurableIncrementalReclaimOutcome, DaemonError> {
        let connection =
            Connection::open(&self.path).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.open_incremental_reclaim",
                message: error.to_string(),
            })?;
        connection
            .busy_timeout(Duration::from_millis(250))
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.configure_incremental_reclaim",
                message: error.to_string(),
            })?;
        reclaim_unused_pages_on_connection(&connection, max_pages)
    }

    pub fn writer_health_snapshot(&self) -> DurableWriterHealthSnapshot {
        self.writer.health_snapshot()
    }

    /// Requests the writer has taken since the kernel started.
    #[cfg(any(test, feature = "test-support"))]
    pub fn writer_requests_received(&self) -> u64 {
        self.writer.health.received.load(Ordering::Acquire)
    }

    pub fn writer_queued_count(&self) -> u64 {
        self.writer.health_snapshot().queued
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_writer_fatal_for_test(&self, fatal: bool) {
        self.writer.health.fatal.store(fatal, Ordering::Release);
    }

    pub fn lock_connection(
        &self,
        operation: &'static str,
    ) -> Result<std::sync::MutexGuard<'_, Connection>, DaemonError> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| DaemonError::LocalTransport {
                operation,
                message: error.to_string(),
            })?;
        LAST_LOCK_ORDER.set(crate::session::next_read_order());
        #[cfg(any(test, feature = "test-support"))]
        DB_LOCK_READS.with(|count| count.set(count.get() + 1));
        Ok(connection)
    }

    /// Where this thread's last locked read stands among all reads of live state: ask right after
    /// the read. Numbered under the lock the reads take turns on, so the numbers follow them.
    pub fn last_read_order(&self) -> u64 {
        LAST_LOCK_ORDER.get()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lock_read_count() -> u64 {
        DB_LOCK_READS.with(|count| count.get())
    }

    pub fn enqueue_custom_write(
        &self,
        op: Box<dyn DurableWriterCustomOp>,
    ) -> Result<(), DurableWriterClosed> {
        self.writer
            .enqueue(DurableWriterRequest::Custom(op))
            .map_err(|_| DurableWriterClosed)
    }

    pub fn app_wake_changed_signal(&self) -> Arc<tokio::sync::Notify> {
        self.app_wake_changed.clone()
    }
}

std::thread_local! {
    static LAST_LOCK_ORDER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    #[cfg(any(test, feature = "test-support"))]
    static DB_LOCK_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableWriterClosed;

fn reclaim_unused_pages_on_connection(
    connection: &Connection,
    max_pages: u32,
) -> Result<DurableIncrementalReclaimOutcome, DaemonError> {
    let auto_vacuum = connection
        .query_row("PRAGMA auto_vacuum", [], |row| row.get::<_, i64>(0))
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_incremental_reclaim_mode",
            message: error.to_string(),
        })?;
    let free_pages_before = connection
        .query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_free_pages",
            message: error.to_string(),
        })?
        .max(0) as u64;
    if auto_vacuum != 2 || free_pages_before == 0 || max_pages == 0 {
        return Ok(DurableIncrementalReclaimOutcome {
            supported: auto_vacuum == 2,
            free_pages_before,
            free_pages_after: free_pages_before,
        });
    }
    // PRAGMA incremental_vacuum(N) yields one row per reclaimed page; stepping
    // once via execute_batch would reclaim at most a single page.
    {
        let mut statement = connection
            .prepare(&format!("PRAGMA incremental_vacuum({max_pages})"))
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.incremental_reclaim",
                message: error.to_string(),
            })?;
        let mut rows = statement
            .query([])
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.incremental_reclaim",
                message: error.to_string(),
            })?;
        while rows
            .next()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.incremental_reclaim",
                message: error.to_string(),
            })?
            .is_some()
        {}
    }
    let free_pages_after = connection
        .query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.read_reclaimed_free_pages",
            message: error.to_string(),
        })?
        .max(0) as u64;
    Ok(DurableIncrementalReclaimOutcome {
        supported: true,
        free_pages_before,
        free_pages_after,
    })
}

impl DurableStateWriter {
    fn require_healthy(&self) -> Result<(), DaemonError> {
        if self.health.fatal.load(Ordering::Acquire) {
            Err(fenced_writer_error())
        } else {
            Ok(())
        }
    }
    fn start(
        path: &Path,
        outside_followed: Arc<agent_lifecycle::outside::Followed>,
        event_writes: Arc<DurableEventWriteTracker>,
        deadline_clock: Arc<agent_lifecycle::DeadlineClockState>,
        startup_set_aside: Arc<StartupSetAsideStore>,
    ) -> Result<Self, DaemonError> {
        let connection = sync_timing::open(path).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.open_writer",
            message: error.to_string(),
        })?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.writer_wal",
                message: error.to_string(),
            })?;
        configure_durable_write_sync(&connection)?;
        connection
            .execute_batch("PRAGMA secure_delete=ON;")
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.writer_secure_delete",
                message: error.to_string(),
            })?;
        let (sender, receiver) = mpsc::sync_channel(DURABLE_WRITE_QUEUE_CAPACITY);
        let health = Arc::new(DurableWriterHealth::default());
        let worker_health = Arc::clone(&health);
        let agent_faults = agent_lifecycle::faults::AgentFaults::from_env();
        let worker = std::thread::Builder::new()
            .name("chariox-durable-writer".to_string())
            // Agent lifecycle operations nest their transition, wake and supervision steps here.
            .stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(move || {
                run_durable_writer_with(
                    connection,
                    receiver,
                    worker_health,
                    agent_faults,
                    outside_followed,
                    event_writes,
                    deadline_clock,
                    startup_set_aside,
                )
            })
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.spawn_writer",
                message: error.to_string(),
            })?;
        Ok(Self {
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
            health,
        })
    }

    pub fn execute(&self, operation: DurableWriteOperation) -> Result<u64, DaemonError> {
        let (response_tx, response_rx) = mpsc::channel();
        let observation = crate::runtime::request_metrics::RequestObservation::current();
        self.enqueue(DurableWriterRequest::Ordinary(DurableWriteRequest {
            observation: observation.clone(),
            operation,
            response: response_tx,
        }))?;
        // The commit includes an fsync. Hand this Tokio worker's queue to another
        // thread while waiting so a slow disk cannot stall unrelated tasks.
        let reply = await_writer_response(response_rx);
        reply
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.await_write",
                message: error.to_string(),
            })?
            .map_err(|error| match error {
                DurableWriteError::StorageFull { volume, detail } => {
                    storage_full::storage_full_error("durable_state.commit_write", &detail, volume)
                }
                DurableWriteError::Fenced => writer_fence::fenced_writer_error(),
                DurableWriteError::OutcomeUnknown(message) => DaemonError::LocalTransport {
                    operation: "durable_state.commit_outcome",
                    message,
                },
                DurableWriteError::Other(message) => DaemonError::LocalTransport {
                    operation: "durable_state.commit_write",
                    message,
                },
            })
    }

    pub fn enqueue(&self, request: DurableWriterRequest) -> Result<(), DaemonError> {
        self.require_healthy()?;
        let request = match (
            request,
            crate::runtime::request_metrics::RequestObservation::current(),
        ) {
            (request @ DurableWriterRequest::Ordinary(_), _) | (request, None) => request,
            (request, Some(observation)) => DurableWriterRequest::Observed {
                request: Box::new(request),
                observation,
            },
        };
        let sender = self
            .sender
            .lock()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.lock_writer",
                message: error.to_string(),
            })?
            .as_ref()
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "durable_state.enqueue_write",
                message: "durable writer is shutting down".to_string(),
            })?;
        self.health.enqueued.fetch_add(1, Ordering::AcqRel);
        sender.try_send(request).map_err(|error| {
            self.health.enqueued.fetch_sub(1, Ordering::AcqRel);
            DaemonError::LocalTransport {
                operation: "durable_state.enqueue_write",
                message: error.to_string(),
            }
        })
    }

    fn health_snapshot(&self) -> DurableWriterHealthSnapshot {
        DurableWriterHealthSnapshot {
            queued: self
                .health
                .enqueued
                .load(Ordering::Acquire)
                .saturating_sub(self.health.received.load(Ordering::Acquire)),
            committed_batches: self.health.committed_batches.load(Ordering::Acquire),
            committed_records: self.health.committed_records.load(Ordering::Acquire),
            max_batch_records: self.health.max_batch_records.load(Ordering::Acquire),
        }
    }
}

fn decode_resilient_replay_event(row: &rusqlite::Row<'_>) -> ResilientReplayEvent {
    let sequence = row.get::<_, i64>(0).unwrap_or_default().max(0) as u64;
    let event_id = row.get::<_, String>(1).unwrap_or_default();
    let kind = row.get::<_, String>(2).unwrap_or_default();
    let subject_id = row.get::<_, Option<String>>(3).unwrap_or_default();
    let timestamp_ms = row.get::<_, i64>(4).unwrap_or_default().max(0) as u64;
    let payload = match row.get_ref(5) {
        Ok(rusqlite::types::ValueRef::Text(bytes)) => serde_json::from_slice(bytes).ok(),
        _ => None,
    };
    match payload {
        Some(payload) => ResilientReplayEvent::Valid(DurableStateEvent {
            sequence,
            event_id,
            kind,
            subject_id,
            timestamp_ms,
            payload,
        }),
        None => ResilientReplayEvent::CorruptJson {
            sequence,
            event_id,
            kind,
            subject_id,
        },
    }
}

fn decode_replay_event(
    row: &rusqlite::Row<'_>,
    operation: &'static str,
) -> Result<DurableStateEvent, ReplayFailure> {
    let sequence = row.get::<_, i64>(0).unwrap_or_default().max(0) as u64;
    let event_id = row.get::<_, String>(1).unwrap_or_default();
    let kind = row.get::<_, String>(2).unwrap_or_default();
    let payload = row
        .get::<_, String>(5)
        .map_err(|error| error.to_string())
        .and_then(|json| serde_json::from_str(&json).map_err(|error| error.to_string()));
    let payload = match payload {
        Ok(payload) => payload,
        Err(message) => {
            return Err(ReplayFailure::at_event(
                kind,
                event_id,
                sequence,
                DaemonError::LocalTransport { operation, message },
            ));
        }
    };
    Ok(DurableStateEvent {
        sequence,
        event_id,
        kind,
        subject_id: row.get::<_, Option<String>>(3).unwrap_or_default(),
        timestamp_ms: row.get::<_, i64>(4).unwrap_or_default().max(0) as u64,
        payload,
    })
}

fn configure_durable_write_sync(connection: &Connection) -> Result<(), DaemonError> {
    // Acknowledgement may release recovery state, so do not inherit a weaker
    // SQLite build default. This applies to the writer connection, not readers.
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.writer_sync",
            message: error.to_string(),
        })
}

impl Drop for DurableStateWriter {
    fn drop(&mut self) {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn run_durable_writer(
    connection: Connection,
    receiver: Receiver<DurableWriterRequest>,
    health: Arc<DurableWriterHealth>,
) {
    run_durable_writer_with(
        connection,
        receiver,
        health,
        agent_lifecycle::faults::AgentFaults::default(),
        Default::default(),
        Default::default(),
        Default::default(),
        Default::default(),
    )
}

fn run_durable_writer_with(
    mut connection: Connection,
    receiver: Receiver<DurableWriterRequest>,
    health: Arc<DurableWriterHealth>,
    agent_faults: agent_lifecycle::faults::AgentFaults,
    outside_followed: Arc<agent_lifecycle::outside::Followed>,
    event_writes: Arc<DurableEventWriteTracker>,
    deadline_clock: Arc<agent_lifecycle::DeadlineClockState>,
    startup_set_aside: Arc<StartupSetAsideStore>,
) {
    let _stopped = writer_fence::MarkStopped(health.clone());
    let _set_aside_scope = startup_set_aside::bind_writer_store(startup_set_aside);
    let mut storage = storage_full::StorageProbe::new(&connection);
    let mut pending = None;
    loop {
        storage.after_request(&health);
        let Some(first) = pending.take().or_else(|| {
            let request = storage.next_request(&receiver, &mut connection, &health);
            health
                .received
                .fetch_add(u64::from(request.is_some()), Ordering::AcqRel);
            request
        }) else {
            break;
        };
        if health.fatal.load(Ordering::Acquire) {
            break;
        }
        let _cpu = crate::runtime::cpu_attribution::CpuScope::enter(
            crate::runtime::cpu_attribution::CpuSubsystem::Durable,
        );
        let (first, _timing) = match first {
            DurableWriterRequest::Observed {
                request,
                observation,
            } => (*request, Some(DurableRequestTiming::new(observation))),
            request => (request, None),
        };
        let first = match first {
            DurableWriterRequest::Observed { .. } => {
                unreachable!("writer observation is attached once")
            }
            DurableWriterRequest::Ordinary(request) => request,
            DurableWriterRequest::App(request) => {
                apps::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppPublisher(request) => {
                app_publishers::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppPublisherOperation(request) => {
                if matches!(
                    app_publisher_operations::execute(&mut connection, *request, &health.fatal),
                    app_event_delivery::WriterDisposition::Stop
                ) {
                    health.stop_uncertain("app_publisher_operation");
                    break;
                }
                continue;
            }
            DurableWriterRequest::VerifiedApp(request) => {
                app_installation_staging::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppState(request) => {
                app_state::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppWake(request) => {
                app_wakes::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppInbox(request) => {
                app_inbox::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppLog(request) => {
                app_logs::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::UsageAlert(request) => {
                usage_alerts::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AgentInstructions(request) => {
                agent_instructions::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppKernelEntries(request) => {
                app_logs::execute_kernel_entries(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::OwnerEnrollment(request) => {
                if matches!(
                    owner_enrollment::execute(&mut connection, *request, &event_writes),
                    app_event_delivery::WriterDisposition::Stop
                ) {
                    health.stop_uncertain("owner_enrollment");
                    break;
                }
                continue;
            }
            DurableWriterRequest::LocalUiState(request) => {
                local_ui_state::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::PersonContacts(request) => {
                person_contacts::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::PersonDoc(request) => {
                person_doc::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppValidation(request) => {
                app_validations::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppFileGrant(request) => {
                app_file_grants::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppHostAction(request) => {
                app_host_actions::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppFileExport(request) => {
                app_file_exports::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppAccount(request) => {
                app_accounts::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppAgentRule(request) => {
                app_agent_rules::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppAgentPermission(request) => {
                app_agent_permissions::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppConnectionGrant(request) => {
                app_connections::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppBinding(request) => {
                app_bindings::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AgentLifecycle(request) => {
                if agent_lifecycle::execute(
                    &mut connection,
                    *request,
                    &agent_faults,
                    &outside_followed,
                    &deadline_clock,
                    &event_writes,
                ) {
                    health.fatal.store(true, Ordering::Release);
                    health.stopped_uncertain.store(true, Ordering::Release);
                    break;
                }
                continue;
            }
            DurableWriterRequest::StorageMaintenance(request) => {
                storage_maintenance::execute(&mut connection, *request, &health);
                continue;
            }
            DurableWriterRequest::WorkflowNotification(request) => {
                if workflow_notifications::execute(&mut connection, *request) {
                    health.fatal.store(true, Ordering::Release);
                    health.stopped_uncertain.store(true, Ordering::Release);
                    break;
                }
                continue;
            }
            DurableWriterRequest::AppAutomation(request) => {
                app_automations::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppActivation(request) => {
                app_activation::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::AppWorkerLifecycle(request) => {
                app_worker_lifecycle::execute(&mut connection, *request);
                continue;
            }
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            DurableWriterRequest::AppInstallationOperation(request) => {
                if matches!(
                    app_installation_operations::execute(&mut connection, *request),
                    app_event_delivery::WriterDisposition::Stop
                ) {
                    health.stop_uncertain("app_installation_operation");
                    break;
                }
                continue;
            }
            DurableWriterRequest::AppEventMaintenance(request) => {
                app_event_maintenance::execute(&mut connection, *request);
                continue;
            }
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            DurableWriterRequest::AppTools(request) => {
                app_tools::execute(&mut connection, *request);
                continue;
            }
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            DurableWriterRequest::AppFile(request) => {
                app_files::execute(&mut connection, *request);
                continue;
            }
            DurableWriterRequest::Custom(op) => {
                if op.execute(&mut connection, &health) {
                    break;
                }
                continue;
            }
            DurableWriterRequest::WorkflowGate(request) => {
                if workflow_gate::execute(&mut connection, *request, &event_writes) {
                    health.stop_uncertain("workflow_gate");
                    break;
                }
                continue;
            }
            DurableWriterRequest::AppEventQueue(request) => {
                if matches!(
                    app_event_delivery::execute(&mut connection, *request, &event_writes),
                    app_event_delivery::WriterDisposition::Stop
                ) {
                    health.stop_uncertain("app_event_queue");
                    // Drop queued replies and the receiver so stale sessions
                    // cannot overwrite an uncertain commit. Restart reloads
                    // authoritative state before the kernel accepts writes.
                    break;
                }
                continue;
            }
            DurableWriterRequest::WorkflowQueueStart(request) => {
                if matches!(
                    workflow_queue_start::execute(&mut connection, *request, &event_writes),
                    app_event_delivery::WriterDisposition::Stop
                ) {
                    health.stop_uncertain("workflow_queue_start");
                    break;
                }
                continue;
            }
        };
        // Commit at once; only writes already queued behind this one (for
        // example while the previous commit synced) share its transaction.
        let received_at = Instant::now();
        let batch = collect_ready_durable_batch(first, || {
            if health.fatal.load(Ordering::Acquire) {
                return None;
            }
            let received = receiver.try_recv();
            health
                .received
                .fetch_add(u64::from(received.is_ok()), Ordering::AcqRel);
            match received {
                Ok(DurableWriterRequest::Ordinary(request)) => Some(request),
                Ok(request) => {
                    pending = Some(request);
                    None
                }
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => None,
            }
        });
        let records = batch.len();
        let commit_started_at = Instant::now();
        commit_durable_write_batch(&mut connection, batch, &health, &event_writes);
        crate::runtime::perf_timing::record_durable_commit(
            records,
            commit_started_at.duration_since(received_at).as_micros(),
            commit_started_at.elapsed().as_micros(),
        );
    }
}

/// Batch only the writes ready now. The queue seam is nonblocking and an
/// empty read ends collection; no timer or commit/disk timing enters this policy.
fn collect_ready_durable_batch(
    first: DurableWriteRequest,
    mut try_next: impl FnMut() -> Option<DurableWriteRequest>,
) -> Vec<DurableWriteRequest> {
    let mut batch = vec![first];
    while batch.len() < DURABLE_WRITE_BATCH_LIMIT {
        let Some(next) = try_next() else { break };
        batch.push(next);
    }
    batch
}

/// What rusqlite gives every connection.
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs `write` with `PRAGMA secure_delete=ON` so SQLite overwrites deleted cells and freed
/// pages with zeros instead of leaving deleted words in free space or page-split slack.
fn overwriting_deleted<T>(
    connection: &Connection,
    write: impl FnOnce() -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    connection.execute_batch("PRAGMA secure_delete=ON;")?;
    write()
}

/// The write-ahead log still holds the pages as they were before a deletion. A reader in the way is not waited for:
/// the log then empties with a later checkpoint. Returns `Err` with the checkpoint status when the WAL could not be
/// truncated so conversation deletion can report the unfinished cleanup instead of silently succeeding.
fn empty_write_ahead_log(connection: &Connection) -> Result<(), String> {
    let _ = connection.busy_timeout(Duration::from_millis(250));
    let emptied = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
        row.get::<_, i64>(0)
    });
    let _ = connection.busy_timeout(SQLITE_BUSY_TIMEOUT);
    if emptied == Ok(0) {
        return Ok(());
    }
    let detail = format!("{emptied:?}");
    crate::logging::warn_with_fields(
        "durable_state.deleted",
        "a deleted conversation, call, or message could not empty the write-ahead log while a reader held it",
        serde_json::json!({ "result": &detail }),
    );
    Err(detail)
}

/// After a commit that took words away for good: the state file and its log keep no earlier version of them. The
/// answer to the writes comes after this, so "deleted" is true when it is said.
fn clean_after_commit(
    connection: &Connection,
    batch: &[DurableWriteRequest],
) -> Result<(), String> {
    let deletes_for_good = batch.iter().any(|request| match &request.operation {
        DurableWriteOperation::Call(
            calls::CallWrite::Delete { .. } | calls::CallWrite::Lock { .. },
        )
        | DurableWriteOperation::SessionDelete { .. }
        | DurableWriteOperation::PurgeDeletedSession { .. } => true,
        DurableWriteOperation::Event {
            kind, subject_id, ..
        } => {
            messages::takes_words_away(kind)
                || person_inbox::changes_sms_notice(kind, subject_id.as_deref())
        }
        _ => false,
    });
    let rewrites = batch.iter().any(|request| {
        matches!(
            request.operation,
            DurableWriteOperation::Call(calls::CallWrite::Rewrite)
        )
    });
    if rewrites {
        text_lock::rewrite_file(connection);
    }
    if deletes_for_good || rewrites {
        return empty_write_ahead_log(connection);
    }
    Ok(())
}

fn commit_durable_write_batch(
    connection: &mut Connection,
    batch: Vec<DurableWriteRequest>,
    health: &DurableWriterHealth,
    event_writes: &DurableEventWriteTracker,
) {
    if health.fatal.load(Ordering::Acquire) {
        send_durable_batch_error(batch, DurableWriteError::Fenced);
        return;
    }
    let sync_started = sync_timing::sync_us();
    let transaction = match connection.transaction() {
        Ok(transaction) => transaction,
        Err(error) => {
            send_durable_batch_error(batch, DurableWriteError::from_sqlite(&error));
            return;
        }
    };
    let mut results = Vec::with_capacity(batch.len());
    let mut failure = None;
    for request in &batch {
        if health.fatal.load(Ordering::Acquire) {
            failure = Some(DurableWriteError::Fenced);
            break;
        }
        let result = match &request.operation {
            DurableWriteOperation::RetiredSessionBackfill {
                owner_id,
                records,
                sequence,
            } => retired_sessions::commit_backfill(&transaction, owner_id, records, *sequence),
            DurableWriteOperation::SettleEndedRooms { owner_id } => {
                ended_room_runs::settle_all_in(&transaction, owner_id)
            }
            DurableWriteOperation::AcquiredMachine(write) => {
                acquired_machines::apply(&transaction, write)
            }
            DurableWriteOperation::AcquireChoice(transition) => {
                acquire_choices::apply(&transaction, transition)
            }
            DurableWriteOperation::TriggerVisitor(write) => {
                trigger_visitors::apply(&transaction, write)
            }
            DurableWriteOperation::RoomSetup(write) => room_setup::apply(&transaction, write),
            DurableWriteOperation::RoomSetupStorageFailure {
                owner_id,
                session_id,
            } => room_setup::mark_storage_failure(&transaction, owner_id, session_id),
            DurableWriteOperation::RoomEnvironment(write) => {
                room_environment::apply(&transaction, write)
            }
            DurableWriteOperation::Call(write) => calls::apply(&transaction, write),
            DurableWriteOperation::BrowserImport(write) => {
                browser_import::apply(&transaction, write)
            }
            DurableWriteOperation::Event {
                event_id,
                kind,
                subject_id,
                timestamp_ms,
                payload_json,
            } => insert_event_in(
                &transaction,
                event_id,
                kind,
                subject_id.as_deref(),
                *timestamp_ms,
                payload_json,
            ),
            DurableWriteOperation::QuiescenceSnapshotEvent {
                event_id,
                subject_id,
                timestamp_ms,
                payload_json,
            } => transaction
                .execute(
                    "INSERT INTO durable_state_events (
                        event_id, kind, subject_id, timestamp_ms, payload_json
                    ) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        event_id,
                        QUIESCENCE_STATE_SNAPSHOT_KIND,
                        subject_id,
                        *timestamp_ms as i64,
                        payload_json
                    ],
                )
                .and_then(|_| {
                    let sequence = transaction.last_insert_rowid().max(0) as u64;
                    transaction.execute(
                        "DELETE FROM durable_state_events
                         WHERE kind = ?1 AND subject_id = ?2 AND sequence < ?3",
                        params![QUIESCENCE_STATE_SNAPSHOT_KIND, subject_id, sequence as i64],
                    )?;
                    Ok(sequence)
                }),
            DurableWriteOperation::Snapshot {
                sequence,
                timestamp_ms,
                payload_json,
            } => transaction
                .execute(
                    "INSERT INTO durable_state_snapshots (sequence, timestamp_ms, payload_json)
                     VALUES (?1, ?2, ?3)",
                    params![*sequence as i64, *timestamp_ms as i64, payload_json],
                )
                .map(|_| *sequence),
            DurableWriteOperation::EntityCheckpoint {
                owner_id,
                sequence,
                timestamp_ms,
                entities,
            } => {
                write_entity_checkpoint(&transaction, owner_id, *sequence, *timestamp_ms, entities)
                    .map(|_| *sequence)
            }
            DurableWriteOperation::WorkflowRuntimeTransition {
                event_id,
                event_kind,
                timestamp_ms,
                payload_json,
                owner_id,
                source_owner_id,
                session_id,
                hot_entities,
                workflow_runs,
                delivery_receipts,
                prompt_state_jsons,
                invocation_creator,
                peer_workflow_start,
            } => workflow_runtime::write_workflow_runtime_transition(
                &transaction,
                workflow_runtime::WorkflowRuntimeTransitionWrite {
                    event_id,
                    event_kind,
                    timestamp_ms: *timestamp_ms,
                    payload_json,
                    owner_id,
                    source_owner_id,
                    session_id,
                    hot_entities,
                    workflow_runs,
                    delivery_receipts,
                    prompt_state_jsons,
                    invocation_creator: invocation_creator.as_ref(),
                    peer_workflow_start: peer_workflow_start.as_ref(),
                },
            ),
            DurableWriteOperation::WorkflowRuntimeMigration {
                owner_id,
                hot_entities,
                workflow_runs,
                delivery_receipts,
            } => workflow_runtime::write_workflow_runtime_migration(
                &transaction,
                owner_id,
                hot_entities,
                workflow_runs,
                delivery_receipts,
            ),
            DurableWriteOperation::WorkflowHistoryMigrationChunk {
                owner_id,
                workflow_runs,
                completed,
            } => workflow_runtime::write_workflow_history_migration_chunk(
                &transaction,
                owner_id,
                workflow_runs,
                *completed,
            ),
            DurableWriteOperation::SessionDelete {
                event_id,
                timestamp_ms,
                payload_json,
                owner_id,
                session_id,
            } => workflow_runtime::write_session_delete(
                &transaction,
                event_id,
                *timestamp_ms,
                payload_json,
                owner_id,
                session_id,
            ),
            DurableWriteOperation::PurgeDeletedSession {
                owner_id,
                session_id,
                agent_ids,
            } => session_purge::write_purge_deleted_session(
                &transaction,
                owner_id,
                session_id,
                agent_ids,
            ),
            DurableWriteOperation::RemoveAgentFromDeletingMark {
                event_sequence,
                agent_id,
            } => agent_subtree_deletion::write_remove_agent_from_deleting_mark(
                &transaction,
                *event_sequence,
                agent_id,
            ),
        };
        match result {
            Ok(sequence) => results.push(sequence),
            Err(error) => {
                failure = Some(DurableWriteError::from_sqlite(&error));
                break;
            }
        }
    }
    if health.fatal.load(Ordering::Acquire) {
        failure = Some(DurableWriteError::Fenced);
    }
    if let Some(error) = failure {
        drop(transaction);
        send_durable_batch_error(batch, error);
        return;
    }
    let commit_started = Instant::now();
    if let Err(error) = transaction.commit() {
        let error = match DurableWriteError::from_sqlite(&error) {
            DurableWriteError::Other(message) => DurableWriteError::OutcomeUnknown(message),
            known => known,
        };
        send_durable_batch_error(batch, error);
        return;
    }
    let committed_in = commit_started.elapsed();
    let synced_for = sync_timing::sync_us().saturating_sub(sync_started);
    let wal_clean = clean_after_commit(connection, &batch);
    let batch_len = batch.len() as u64;
    let max_event_sequence = batch
        .iter()
        .zip(&results)
        .filter_map(|(request, &sequence)| match request.operation {
            DurableWriteOperation::Event { .. }
            | DurableWriteOperation::QuiescenceSnapshotEvent { .. }
            | DurableWriteOperation::WorkflowRuntimeTransition { .. }
            | DurableWriteOperation::SessionDelete { .. } => Some(sequence),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    event_writes.record(max_event_sequence);
    health.committed_batches.fetch_add(1, Ordering::AcqRel);
    health
        .committed_records
        .fetch_add(batch_len, Ordering::AcqRel);
    health
        .max_batch_records
        .fetch_max(batch_len, Ordering::AcqRel);
    for (request, sequence) in batch.into_iter().zip(results) {
        if let Some(observation) = &request.observation {
            observation.record_durable_commit(committed_in);
            observation.record_fsync(synced_for);
        }
        let outcome = if matches!(
            request.operation,
            DurableWriteOperation::PurgeDeletedSession { .. }
        ) {
            match &wal_clean {
                Ok(()) => Ok(sequence),
                Err(reason) => Err(DurableWriteError::Other(format!(
                    "state.db-wal could not be truncated ({reason})"
                ))),
            }
        } else {
            Ok(sequence)
        };
        let _ = request.response.send(outcome);
    }
}

/// Stores one event and everything the kernel keeps from it.
fn insert_event_in(
    transaction: &rusqlite::Transaction<'_>,
    event_id: &str,
    kind: &str,
    subject_id: Option<&str>,
    timestamp_ms: u64,
    payload_json: &str,
) -> Result<u64, rusqlite::Error> {
    transaction.execute(
        "INSERT INTO durable_state_events (
            event_id, kind, subject_id, timestamp_ms, payload_json
        ) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            event_id,
            kind,
            subject_id,
            timestamp_ms as i64,
            log_words::without_words(kind, payload_json)
        ],
    )?;
    let sequence = transaction.last_insert_rowid().max(0) as u64;
    retired_sessions::apply_event(transaction, kind, payload_json)?;
    created_resources::apply_event(transaction, kind, payload_json)?;
    event_connection_imports::apply_event(transaction, kind, payload_json)?;
    decision_holders::apply_event(transaction, kind, payload_json)?;
    owner_view::apply_event(transaction, kind, payload_json)?;
    assistant_default_clear::apply_event(transaction, kind, payload_json)?;
    if kind.starts_with("person_inbox.") || kind.starts_with("messages.") {
        overwriting_deleted(transaction, || {
            person_inbox::apply_event(transaction, kind, payload_json)?;
            messages::apply_event(transaction, kind, payload_json)
        })?;
    } else {
        person_inbox::apply_event(transaction, kind, payload_json)?;
        messages::apply_event(transaction, kind, payload_json)?;
    }
    if kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND {
        let prompt_state =
            crate::durable_prompt_state::DurablePromptStateEventPayload::decode(payload_json)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
        agent_lifecycle::record_prompt_state_in(transaction, &prompt_state)?;
        workflow_notifications::agent_lineage::record_prompt_state_in(transaction, &prompt_state)?;
        workflow_notifications::agent_steer::record_prompt_state_in(transaction, &prompt_state)?;
        workflow_dispatch_intents::record_prompt_state_in(transaction, &prompt_state)?;
        trigger_resends::record_prompt_state_in(transaction, &prompt_state)?;
        remote_prompt_settlements::record_prompt_state_in(transaction, &prompt_state)?;
        app_event_maintenance::agent::record_prompt_state_in(transaction, &prompt_state)?;
    }
    if kind == remote_prompt_settlements::FINISHED_EVENT_KIND {
        remote_prompt_settlements::finish_in(transaction, subject_id, payload_json)?;
    }
    if kind == steered_prompts::EVENT_KIND {
        steered_prompts::record_in(transaction, subject_id, payload_json)?;
    }
    if kind == "session.updated" && payload_json.contains("\"settled_trigger_prompt_id\"") {
        trigger_firings::record_settlement_in(transaction, subject_id, payload_json)?;
    }
    Ok(sequence)
}

fn send_durable_batch_error(batch: Vec<DurableWriteRequest>, error: DurableWriteError) {
    for request in batch {
        let _ = request.response.send(Err(error.clone()));
    }
}

fn write_entity_checkpoint(
    transaction: &rusqlite::Transaction<'_>,
    owner_id: &str,
    sequence: u64,
    timestamp_ms: u64,
    entities: &[DurableCheckpointEntity],
) -> Result<(), rusqlite::Error> {
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS durable_checkpoint_current_keys (
            entity_kind TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            PRIMARY KEY(entity_kind, entity_id)
         );
         DELETE FROM durable_checkpoint_current_keys;",
    )?;
    {
        let mut key_statement = transaction.prepare(
            "INSERT INTO durable_checkpoint_current_keys (entity_kind, entity_id) VALUES (?1, ?2)",
        )?;
        let mut entity_statement = transaction.prepare(
            "INSERT INTO durable_state_owner_checkpoint_entities (
                owner_id, entity_kind, entity_id, checkpoint_sequence, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(owner_id, entity_kind, entity_id) DO UPDATE SET
                checkpoint_sequence = excluded.checkpoint_sequence,
                payload_json = excluded.payload_json
             WHERE durable_state_owner_checkpoint_entities.payload_json <> excluded.payload_json",
        )?;
        for entity in entities {
            key_statement.execute(params![entity.kind, entity.id])?;
            entity_statement.execute(params![
                owner_id,
                entity.kind,
                entity.id,
                sequence as i64,
                entity.payload_json,
            ])?;
        }
    }
    transaction.execute(
        "DELETE FROM durable_state_owner_checkpoint_entities
         WHERE owner_id = ?1
           AND entity_kind IN (
             'projects',
             'sessions',
             'prompt_private_states',
             'ended_turns',
             'agents',
             'slices',
             'metaagent_event_subscriptions'
           )
           AND NOT EXISTS (
            SELECT 1 FROM durable_checkpoint_current_keys current
            WHERE current.entity_kind = durable_state_owner_checkpoint_entities.entity_kind
              AND current.entity_id = durable_state_owner_checkpoint_entities.entity_id
         )",
        params![owner_id],
    )?;
    transaction.execute(
        "INSERT INTO durable_state_owner_checkpoint_manifest (owner_id, sequence, timestamp_ms)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(owner_id) DO UPDATE SET
            sequence = excluded.sequence,
            timestamp_ms = excluded.timestamp_ms",
        params![owner_id, sequence as i64, timestamp_ms as i64],
    )?;
    transaction.execute(
        "DELETE FROM durable_state_events
         WHERE sequence <= ?1
           AND kind IN (
               'session.updated',
               'workflow.runtime.updated',
               'session.prompt_state.updated',
               'session.activity.updated'
           )
           AND (
               (
                   kind = 'workflow.runtime.updated'
                   AND json_extract(payload_json, '$.owner_id') = ?2
               )
               OR EXISTS (
                   SELECT 1 FROM durable_checkpoint_current_keys current
                   WHERE current.entity_kind = 'sessions'
                     AND current.entity_id = durable_state_events.subject_id
               )
           )
           AND EXISTS (
               SELECT 1 FROM durable_state_metadata migration
               WHERE migration.owner_id = ?2
                 AND migration.metadata_key = 'workflow_history_migration_status'
                 AND migration.metadata_value = 'verified'
           )",
        params![sequence as i64, owner_id],
    )?;
    transaction.execute(
        "DELETE FROM durable_state_snapshots
         WHERE sequence <= ?1
           AND (
               EXISTS (
                   SELECT 1 FROM json_each(payload_json, '$.sessions') session
                   WHERE json_extract(session.value, '$.host_daemon_id') = ?2
               )
               OR EXISTS (
                   SELECT 1 FROM json_each(payload_json, '$.slices') slice
                   WHERE json_extract(slice.value, '$.owner_kernel_id') = ?2
               )
           )
           AND EXISTS (
               SELECT 1 FROM durable_state_metadata migration
               WHERE migration.owner_id = ?2
                 AND migration.metadata_key = 'workflow_history_migration_status'
                 AND migration.metadata_value = 'verified'
           )",
        params![sequence as i64, owner_id],
    )?;
    Ok(())
}

const DURABLE_STATE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_restore_receipts (
    owner_id TEXT NOT NULL,
    installation_id TEXT PRIMARY KEY,
    restore_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS durable_room_setups (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    state_json TEXT NOT NULL,
    PRIMARY KEY (owner_id, session_id)
);
CREATE TABLE IF NOT EXISTS durable_room_setup_storage_failures (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    PRIMARY KEY (owner_id, session_id)
);
CREATE TABLE IF NOT EXISTS durable_room_environments (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY (owner_id, session_id)
);

CREATE TABLE IF NOT EXISTS durable_browser_import (
    environment_id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    room_id TEXT NOT NULL,
    recovery_required INTEGER NOT NULL CHECK (recovery_required IN (0, 1))
);
CREATE INDEX IF NOT EXISTS durable_browser_import_room ON durable_browser_import(room_id);

CREATE TABLE IF NOT EXISTS durable_state_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    subject_id TEXT,
    timestamp_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_durable_state_events_kind_subject
    ON durable_state_events(kind, subject_id);
CREATE INDEX IF NOT EXISTS idx_durable_state_events_kind_sequence
    ON durable_state_events(kind, sequence);

CREATE TABLE IF NOT EXISTS durable_state_snapshots (
    snapshot_id INTEGER PRIMARY KEY AUTOINCREMENT,
    sequence INTEGER NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_durable_state_snapshots_sequence
    ON durable_state_snapshots(sequence);

CREATE TABLE IF NOT EXISTS durable_state_checkpoint_manifest (
    sequence INTEGER PRIMARY KEY,
    timestamp_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS durable_state_checkpoint_entities (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    checkpoint_sequence INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(entity_kind, entity_id)
);

CREATE INDEX IF NOT EXISTS idx_durable_checkpoint_entities_sequence
    ON durable_state_checkpoint_entities(checkpoint_sequence, entity_kind);

CREATE TABLE IF NOT EXISTS durable_state_owner_checkpoint_manifest (
    owner_id TEXT PRIMARY KEY,
    sequence INTEGER NOT NULL,
    timestamp_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS durable_state_owner_checkpoint_entities (
    owner_id TEXT NOT NULL,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    checkpoint_sequence INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(owner_id, entity_kind, entity_id)
);

CREATE INDEX IF NOT EXISTS idx_durable_owner_checkpoint_entities_sequence
    ON durable_state_owner_checkpoint_entities(owner_id, checkpoint_sequence, entity_kind);

CREATE TABLE IF NOT EXISTS durable_workflow_hot_entities (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(owner_id, session_id, entity_kind, entity_id)
);

CREATE INDEX IF NOT EXISTS idx_durable_workflow_hot_entities_session
    ON durable_workflow_hot_entities(owner_id, session_id, entity_kind, entity_id);

CREATE TABLE IF NOT EXISTS durable_workflow_runs (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    completed_at_ms INTEGER,
    updated_at_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(owner_id, session_id, run_id)
);

CREATE INDEX IF NOT EXISTS idx_durable_workflow_runs_session_created
    ON durable_workflow_runs(owner_id, session_id, created_at_ms DESC, run_id DESC);

CREATE INDEX IF NOT EXISTS idx_durable_workflow_runs_workflow_created
    ON durable_workflow_runs(owner_id, session_id, workflow_id, created_at_ms DESC, run_id DESC);

CREATE INDEX IF NOT EXISTS idx_durable_workflow_runs_status
    ON durable_workflow_runs(owner_id, status, session_id);
CREATE INDEX IF NOT EXISTS idx_durable_workflow_runs_queue_item
    ON durable_workflow_runs(owner_id, session_id, json_extract(payload_json, '$.queue_item_id'));

CREATE INDEX IF NOT EXISTS idx_durable_workflow_runs_active
    ON durable_workflow_runs(owner_id, session_id, created_at_ms, run_id)
    WHERE status NOT IN ('Completed', 'Failed', 'Stopped');

CREATE TABLE IF NOT EXISTS durable_event_delivery_receipts (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    delivery_id TEXT NOT NULL,
    binding_id TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(owner_id, session_id, delivery_id)
);

CREATE INDEX IF NOT EXISTS idx_durable_delivery_receipts_expiry
    ON durable_event_delivery_receipts(owner_id, expires_at_ms);

CREATE TABLE IF NOT EXISTS durable_state_metadata (
    owner_id TEXT NOT NULL,
    metadata_key TEXT NOT NULL,
    metadata_value TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY(owner_id, metadata_key)
);
"#;

fn snapshot_payload_has_owner(payload: &serde_json::Value, owner_id: &str) -> bool {
    [
        ("sessions", "host_daemon_id"),
        ("slices", "owner_kernel_id"),
    ]
    .into_iter()
    .any(|(collection, field)| {
        payload
            .get(collection)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .any(|entity| entity.get(field).and_then(serde_json::Value::as_str) == Some(owner_id))
    })
}

fn empty_checkpoint_payload() -> serde_json::Map<String, serde_json::Value> {
    [
        "sessions",
        "prompt_private_states",
        "agents",
        "slices",
        "slice_saved_states",
        "slice_backups",
        "metaagent_event_records",
        "metaagent_event_subscriptions",
    ]
    .into_iter()
    .map(|kind| (kind.to_string(), serde_json::Value::Array(Vec::new())))
    .collect()
}

fn push_checkpoint_entity_resilient(
    payload: &mut serde_json::Map<String, serde_json::Value>,
    row: &rusqlite::Row<'_>,
    store_label: &str,
    set_aside: &StartupSetAsideStore,
) {
    let Ok(kind) = row.get::<_, String>(0) else {
        set_aside.record(store_label, "unknown", None, false, false, false);
        return;
    };
    let entity_id = row.get::<_, String>(2).ok();
    if !startup_set_aside::is_known_checkpoint_entity_kind(&kind) {
        let room_id =
            startup_set_aside::extract_checkpoint_entity_room_id(&kind, entity_id.as_deref(), None);
        set_aside.record(store_label, &kind, room_id.as_deref(), true, false, false);
        return;
    }
    let parsed = row
        .get::<_, String>(1)
        .ok()
        .and_then(|encoded| serde_json::from_str::<serde_json::Value>(&encoded).ok());
    let Some(value) = parsed else {
        let room_id =
            startup_set_aside::extract_checkpoint_entity_room_id(&kind, entity_id.as_deref(), None);
        let (missed_closure, missed_access_change) =
            startup_set_aside::classify_checkpoint_entity_failure(&kind);
        set_aside.record(
            store_label,
            &kind,
            room_id.as_deref(),
            false,
            missed_closure,
            missed_access_change,
        );
        return;
    };
    payload
        .entry(kind)
        .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        .as_array_mut()
        .expect("checkpoint entity group should be an array")
        .push(value);
}

fn push_checkpoint_entity(
    payload: &mut serde_json::Map<String, serde_json::Value>,
    row: &rusqlite::Row<'_>,
    _source: &'static str,
) -> Result<(), DaemonError> {
    let kind = row
        .get::<_, String>(0)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.decode_entity_checkpoint_kind",
            message: error.to_string(),
        })?;
    let encoded = row
        .get::<_, String>(1)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.decode_entity_checkpoint_payload",
            message: error.to_string(),
        })?;
    let value = serde_json::from_str(&encoded).map_err(|error| DaemonError::LocalTransport {
        operation: "durable_state.decode_entity_checkpoint_json",
        message: error.to_string(),
    })?;
    payload
        .entry(kind)
        .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        .as_array_mut()
        .expect("checkpoint entity group should be an array")
        .push(value);
    Ok(())
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn rand_suffix() -> u64 {
    use rand::RngCore;
    let mut rng = rand::thread_rng();
    rng.next_u64()
}

#[cfg(test)]
#[path = "durable_state/quiescence_snapshot_retention_tests.rs"]
mod quiescence_snapshot_retention_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A sub-agent removal nests the lifecycle transitions, wake and supervision steps on the
    /// writer, and a debug build overflowed a 512 KiB writer stack there and aborted the kernel.
    #[cfg(target_os = "linux")]
    #[test]
    fn durable_writer_runs_on_the_kernel_runtime_stack() {
        if !crate::test_support::rerun_without_min_stack(
            "durable_state::tests::durable_writer_runs_on_the_kernel_runtime_stack",
        ) {
            return;
        }
        let directory =
            std::env::temp_dir().join(format!("chariox-durable-writer-stack-{}", rand_suffix()));
        std::fs::create_dir(&directory).unwrap();
        let store = DurableKernelStateStore::open(directory.join("kernel.db")).unwrap();
        let size = {
            let worker = store.writer.worker.lock().unwrap();
            crate::test_support::spawned_thread_stack_size(worker.as_ref().unwrap())
        };
        drop(store);
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(
            size >= crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "durable writer stack is {size} bytes"
        );
    }

    #[test]
    fn durable_write_sync_overrides_weaker_connection_setting() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "synchronous", "OFF")
            .unwrap();
        configure_durable_write_sync(&connection).unwrap();
        let mode: i64 = connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, 2);
    }

    #[test]
    fn import_recovery_survives_verified_checkpoint_pruning() {
        let directory =
            std::env::temp_dir().join(format!("chariox-import-checkpoint-{}", rand_suffix()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("kernel.db");
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store
                .begin_browser_import_recovery("environment", "request", "user", "room")
                .unwrap();
            let event = store
                .append_event(
                    "session.updated",
                    Some("room".into()),
                    serde_json::json!({"id":"room"}),
                )
                .unwrap();
            store
                .migrate_legacy_workflow_history_chunk("owner", &[], true)
                .unwrap();
            store
                .save_entity_checkpoint(
                    "owner",
                    event.sequence,
                    vec![DurableCheckpointEntity {
                        kind: "sessions".into(),
                        id: "room".into(),
                        payload_json: serde_json::json!({"id":"room"}).to_string(),
                    }],
                )
                .unwrap();
            assert!(store
                .load_events_by_kind("session.updated")
                .unwrap()
                .is_empty());
            assert!(store.browser_import_pending("environment").unwrap());
        }
        {
            let store = DurableKernelStateStore::open(path).unwrap();
            assert!(store.browser_import_pending("environment").unwrap());
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn durable_writer_groups_concurrent_acknowledged_events() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-batch-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let barrier = Arc::new(std::sync::Barrier::new(33));
        let handles = (0..32)
            .map(|index| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    store
                        .append_event(
                            "agent.updated",
                            Some(format!("agent-{index}")),
                            serde_json::json!({"index": index}),
                        )
                        .expect("batched event should commit")
                })
            })
            .collect::<Vec<_>>();
        barrier.wait();
        let mut sequences = handles
            .into_iter()
            .map(|handle| handle.join().expect("append thread should join").sequence)
            .collect::<Vec<_>>();
        sequences.sort_unstable();
        sequences.dedup();
        assert_eq!(sequences.len(), 32);
        let health = store.writer_health_snapshot();
        assert_eq!(health.committed_records, 32);
        assert!(health.committed_batches < health.committed_records);
        assert!(health.max_batch_records > 1);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn durable_writer_does_not_wait_for_read_connection_mutex() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-read-isolation-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let read_guard = store
            .connection
            .lock()
            .expect("read connection should lock");
        store
            .append_event("session.updated", None, serde_json::json!({"ok": true}))
            .expect("writer should commit while reader mutex is held");
        drop(read_guard);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn new_store_enables_bounded_incremental_reclamation() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-incremental-reclaim-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let outcome = store
            .reclaim_unused_pages_incrementally(32)
            .expect("incremental reclaim should be safe");
        assert!(outcome.supported);
        assert_eq!(outcome.free_pages_before, outcome.free_pages_after);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn entity_checkpoints_are_incremental_atomic_and_supersede_legacy_snapshots() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-entity-checkpoint-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        store
            .save_snapshot(
                1,
                serde_json::json!({
                    "sessions": [{"id": "legacy", "host_daemon_id": "owner-1"}]
                }),
            )
            .expect("legacy snapshot should save");
        store
            .migrate_legacy_workflow_history_chunk("owner-1", &[], true)
            .expect("history migration should be verified before legacy compaction");
        let session = DurableCheckpointEntity {
            kind: "sessions".to_string(),
            id: "session-1".to_string(),
            payload_json: serde_json::json!({"id": "session-1"}).to_string(),
        };
        store
            .save_entity_checkpoint("owner-1", 2, vec![session.clone()])
            .expect("entity checkpoint should save");
        store
            .save_entity_checkpoint(
                "owner-1",
                3,
                vec![
                    session,
                    DurableCheckpointEntity {
                        kind: "agents".to_string(),
                        id: "agent-1".to_string(),
                        payload_json: serde_json::json!({"id": "agent-1"}).to_string(),
                    },
                ],
            )
            .expect("incremental entity checkpoint should save");
        let snapshot = store
            .latest_snapshot()
            .expect("checkpoint should load")
            .expect("checkpoint should exist");
        assert_eq!(snapshot.sequence, 3);
        assert_eq!(snapshot.payload["sessions"][0]["id"], "session-1");
        assert_eq!(snapshot.payload["agents"][0]["id"], "agent-1");
        assert_eq!(
            store
                .latest_snapshot_sequence()
                .expect("sequence should load"),
            3
        );
        let connection = store
            .connection
            .lock()
            .expect("read connection should lock");
        let session_changed_at = connection
            .query_row(
                "SELECT checkpoint_sequence FROM durable_state_owner_checkpoint_entities
                 WHERE owner_id = 'owner-1'
                   AND entity_kind = 'sessions' AND entity_id = 'session-1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("session checkpoint sequence should load");
        let legacy_snapshot_count = connection
            .query_row("SELECT COUNT(*) FROM durable_state_snapshots", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("legacy snapshot count should load");
        assert_eq!(
            session_changed_at, 2,
            "unchanged entities must not be rewritten"
        );
        assert_eq!(
            legacy_snapshot_count, 0,
            "writer-thread compaction should remove superseded snapshots"
        );
        drop(connection);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn checkpoint_preserves_legacy_replay_until_history_migration_is_verified() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-migration-gate-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let sequence = store
            .append_event(
                "session.updated",
                Some("session-1".to_string()),
                serde_json::json!({"id": "session-1", "host_daemon_id": "owner-1"}),
            )
            .expect("legacy session event should append")
            .sequence;
        let entities = vec![DurableCheckpointEntity {
            kind: "sessions".to_string(),
            id: "session-1".to_string(),
            payload_json: serde_json::json!({"id": "session-1"}).to_string(),
        }];

        store
            .save_entity_checkpoint("owner-1", sequence, entities.clone())
            .expect("checkpoint should save");
        assert_eq!(
            store
                .load_events_by_kind("session.updated")
                .expect("legacy event should load")
                .len(),
            1,
            "rollback source must remain before migration verification",
        );

        store
            .migrate_legacy_workflow_history_chunk("owner-1", &[], true)
            .expect("empty history migration should verify");
        store
            .save_entity_checkpoint("owner-1", sequence, entities)
            .expect("verified checkpoint should save");
        assert!(store
            .load_events_by_kind("session.updated")
            .expect("compacted events should load")
            .is_empty());

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn entity_checkpoints_are_isolated_by_kernel_owner() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-owner-checkpoint-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let owner_checkpoint = |owner_id: &str, session_id: &str| DurableCheckpointEntity {
            kind: "sessions".to_string(),
            id: session_id.to_string(),
            payload_json: serde_json::json!({
                "id": session_id,
                "host_daemon_id": owner_id,
            })
            .to_string(),
        };

        store
            .append_event(
                "session.updated",
                Some("session-a".to_string()),
                serde_json::json!({"session": {"id": "session-a"}}),
            )
            .expect("first owner update should append");
        store
            .append_event(
                "session.updated",
                Some("session-b".to_string()),
                serde_json::json!({"session": {"id": "session-b"}}),
            )
            .expect("second owner update should append");
        store
            .migrate_legacy_workflow_history_chunk("kernel-a", &[], true)
            .expect("first owner history migration should verify");
        store
            .migrate_legacy_workflow_history_chunk("kernel-b", &[], true)
            .expect("second owner history migration should verify");

        store
            .save_entity_checkpoint(
                "kernel-a",
                10,
                vec![owner_checkpoint("kernel-a", "session-a")],
            )
            .expect("first owner checkpoint should save");
        assert_eq!(
            store
                .load_subject_events_by_kind("session-b", "session.updated", 10)
                .expect("other owner update should remain")
                .len(),
            1
        );
        store
            .save_entity_checkpoint(
                "kernel-b",
                20,
                vec![owner_checkpoint("kernel-b", "session-b")],
            )
            .expect("second owner checkpoint should save");

        let first = store
            .latest_snapshot_for_owner("kernel-a")
            .expect("first owner checkpoint should load")
            .expect("first owner checkpoint should exist");
        let second = store
            .latest_snapshot_for_owner("kernel-b")
            .expect("second owner checkpoint should load")
            .expect("second owner checkpoint should exist");
        assert_eq!(first.sequence, 10);
        assert_eq!(first.payload["sessions"][0]["id"], "session-a");
        assert_eq!(second.sequence, 20);
        assert_eq!(second.payload["sessions"][0]["id"], "session-b");
        assert!(store
            .load_subject_events_by_kind("session-a", "session.updated", 10)
            .expect("first owner updates should load")
            .is_empty());
        assert!(store
            .load_subject_events_by_kind("session-b", "session.updated", 10)
            .expect("second owner updates should load")
            .is_empty());

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn owner_restore_reuses_compatible_unscoped_checkpoint_during_migration() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-legacy-checkpoint-migration-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        {
            let connection = Connection::open(&path).expect("migration fixture should open");
            connection
                .execute(
                    "INSERT INTO durable_state_checkpoint_manifest (sequence, timestamp_ms)
                     VALUES (42, 1000)",
                    [],
                )
                .expect("legacy manifest should insert");
            connection
                .execute(
                    "INSERT INTO durable_state_checkpoint_entities (
                        entity_kind, entity_id, checkpoint_sequence, payload_json
                     ) VALUES ('sessions', 'session-1', 42, ?1)",
                    params![serde_json::json!({
                        "id": "session-1",
                        "host_daemon_id": "kernel-a",
                    })
                    .to_string()],
                )
                .expect("legacy entity should insert");
        }

        let compatible = store
            .latest_snapshot_for_owner("kernel-a")
            .expect("compatible checkpoint should load")
            .expect("compatible checkpoint should exist");
        assert_eq!(compatible.sequence, 42);
        assert_eq!(compatible.payload["sessions"][0]["id"], "session-1");
        assert!(store
            .latest_snapshot_for_owner("kernel-b")
            .expect("foreign lookup should succeed")
            .is_none());

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn owner_restore_uses_compatible_snapshot_when_foreign_checkpoint_is_newer() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-compatible-snapshot-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        store
            .save_snapshot(
                10,
                serde_json::json!({
                    "sessions": [{"id": "session-a", "host_daemon_id": "kernel-a"}],
                    "agents": [],
                }),
            )
            .expect("compatible legacy snapshot should save");
        store
            .save_entity_checkpoint(
                "kernel-b",
                20,
                vec![DurableCheckpointEntity {
                    kind: "sessions".to_string(),
                    id: "session-b".to_string(),
                    payload_json: serde_json::json!({
                        "id": "session-b",
                        "host_daemon_id": "kernel-b",
                    })
                    .to_string(),
                }],
            )
            .expect("foreign checkpoint should save");

        let snapshot = store
            .latest_snapshot_for_owner("kernel-a")
            .expect("compatible snapshot lookup should succeed")
            .expect("compatible snapshot should exist");
        assert_eq!(snapshot.sequence, 10);
        assert_eq!(snapshot.payload["sessions"][0]["id"], "session-a");

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn newer_legacy_snapshot_supersedes_older_entity_checkpoint() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-newer-legacy-snapshot-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        store
            .save_entity_checkpoint(
                "owner-1",
                1,
                vec![DurableCheckpointEntity {
                    kind: "sessions".to_string(),
                    id: "foreign-session".to_string(),
                    payload_json: serde_json::json!({"id": "foreign-session"}).to_string(),
                }],
            )
            .expect("older checkpoint should save");
        store
            .save_snapshot(
                2,
                serde_json::json!({"sessions": [{"id": "current-session"}]}),
            )
            .expect("newer snapshot should save");

        let latest = store
            .latest_snapshot()
            .expect("latest snapshot should load")
            .expect("snapshot should exist");
        assert_eq!(latest.sequence, 2);
        assert_eq!(latest.payload["sessions"][0]["id"], "current-session");

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn entity_checkpoint_recovers_before_during_and_after_transaction_commit() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-checkpoint-crash-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let before = DurableCheckpointEntity {
            kind: "sessions".to_string(),
            id: "session-1".to_string(),
            payload_json: serde_json::json!({"id": "session-1", "revision": 1}).to_string(),
        };
        store
            .save_entity_checkpoint("owner-1", 1, vec![before])
            .expect("checkpoint before crash should commit");

        {
            let mut connection =
                rusqlite::Connection::open(&path).expect("crash-simulation connection should open");
            let transaction = connection.transaction().expect("transaction should begin");
            transaction
                .execute(
                    "UPDATE durable_state_owner_checkpoint_entities
                     SET checkpoint_sequence = 2, payload_json = ?1
                     WHERE owner_id = 'owner-1'
                       AND entity_kind = 'sessions' AND entity_id = 'session-1'",
                    [serde_json::json!({"id": "session-1", "revision": 2}).to_string()],
                )
                .expect("in-flight entity update should apply");
            transaction
                .execute(
                    "UPDATE durable_state_owner_checkpoint_manifest
                     SET sequence = 2, timestamp_ms = ?1 WHERE owner_id = 'owner-1'",
                    [unix_epoch_ms() as i64],
                )
                .expect("in-flight manifest should apply");
            // Dropping an uncommitted transaction models process loss during the batch.
        }
        let recovered = store
            .latest_snapshot()
            .expect("checkpoint should load after rollback")
            .expect("checkpoint should exist");
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.payload["sessions"][0]["revision"], 1);

        store
            .save_entity_checkpoint(
                "owner-1",
                2,
                vec![DurableCheckpointEntity {
                    kind: "sessions".to_string(),
                    id: "session-1".to_string(),
                    payload_json: serde_json::json!({"id": "session-1", "revision": 2}).to_string(),
                }],
            )
            .expect("checkpoint after restart should commit");
        drop(store);

        let reopened = DurableKernelStateStore::open(path.clone()).expect("store should reopen");
        let after = reopened
            .latest_snapshot()
            .expect("committed checkpoint should load")
            .expect("committed checkpoint should exist");
        assert_eq!(after.sequence, 2);
        assert_eq!(after.payload["sessions"][0]["revision"], 2);
        drop(reopened);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn durable_state_checkpoint_strips_message_projections_only_from_objects() {
        let root = crate::test_support::TestTempDir::new("durable-checkpoint-mixed-rooms");
        let path = root.path().join("state.db");
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        store
            .save_snapshot(
                1,
                serde_json::json!({
                    "sessions": ["opaque", {"id": "room", "queued_agent_messages": [{}]}, true]
                }),
            )
            .unwrap();
        drop(store);
        let store = DurableKernelStateStore::open(path).unwrap();
        let checkpoint = store.latest_snapshot().unwrap().unwrap();
        assert_eq!(
            checkpoint.payload["sessions"],
            serde_json::json!(["opaque", {"id": "room"}, true])
        );
    }

    #[test]
    fn durable_state_store_appends_events_and_loads_latest_snapshot() {
        let temp = crate::test_support::TestTempDir::new("durable-state-round-trip");
        let path = temp.path().join("kernel.db");
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        let room = crate::session::RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );

        let first = store
            .append_event(
                "session.created",
                Some(room.id().to_string()),
                serde_json::json!({"session_id": room.id()}),
            )
            .expect("first event should append");
        let second = store
            .append_event(
                "agent.created",
                Some("agent-1".to_string()),
                serde_json::json!({"agent_id": "agent-1"}),
            )
            .expect("second event should append");

        assert!(second.sequence > first.sequence);
        assert_eq!(
            store
                .load_events_after(first.sequence)
                .expect("events should load")
                .len(),
            1
        );
        let payload = serde_json::json!({"sessions": [room]});
        store
            .save_snapshot(second.sequence, payload.clone())
            .expect("snapshot should save");

        drop(store);
        let store = DurableKernelStateStore::open(path).expect("store should reopen");
        let latest = store
            .latest_snapshot()
            .expect("latest snapshot should load")
            .expect("snapshot should exist");
        assert_eq!(latest.sequence, second.sequence);
        assert_eq!(latest.payload, payload);
        assert_eq!(
            store
                .latest_event_sequence()
                .expect("latest event sequence should load"),
            second.sequence
        );
        assert_eq!(
            store
                .latest_snapshot_sequence()
                .expect("latest snapshot sequence should load"),
            second.sequence
        );
    }

    #[test]
    fn durable_state_store_loads_event_replay_in_bounded_batches() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-batched-replay-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        for index in 0..3 {
            store
                .append_event(
                    "session.updated",
                    Some(format!("session-{index}")),
                    serde_json::json!({"index": index}),
                )
                .expect("event should append");
        }

        let first_batch = store
            .load_events_after_batch(0, 2)
            .expect("first replay batch should load");
        assert_eq!(first_batch.len(), 2);
        let second_batch = store
            .load_events_after_batch(first_batch[1].sequence, 2)
            .expect("second replay batch should load");
        assert_eq!(second_batch.len(), 1);
        assert!(second_batch[0].sequence > first_batch[1].sequence);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn durable_state_store_loads_only_events_of_requested_kind() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-event-kind-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");

        let first = store
            .append_event(
                "workspace_live_sync.change_recorded",
                Some("session-1".to_string()),
                serde_json::json!({"value": 1}),
            )
            .expect("first matching event should append");
        store
            .append_event(
                "session.updated",
                Some("session-1".to_string()),
                serde_json::json!({"large_unrelated_value": "x".repeat(1_000_000)}),
            )
            .expect("unrelated event should append");
        let second = store
            .append_event(
                "workspace_live_sync.change_recorded",
                Some("session-2".to_string()),
                serde_json::json!({"value": 2}),
            )
            .expect("second matching event should append");

        assert_eq!(
            store
                .load_events_by_kind("workspace_live_sync.change_recorded")
                .expect("matching events should load"),
            vec![first, second]
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn durable_state_store_loads_subject_events_by_kind() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-kind-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");

        store
            .append_event(
                "slice.updated",
                Some("slice-1".to_string()),
                serde_json::json!({"status": "starting"}),
            )
            .expect("state event should append");
        let audit = store
            .append_event(
                "slice.audit",
                Some("slice-1".to_string()),
                serde_json::json!({"action": "start"}),
            )
            .expect("audit event should append");
        store
            .append_event(
                "slice.audit",
                Some("slice-2".to_string()),
                serde_json::json!({"action": "other"}),
            )
            .expect("other subject audit event should append");

        let events = store
            .load_subject_events_by_kind("slice-1", "slice.audit", 10)
            .expect("audit events should load");

        assert_eq!(events, vec![audit]);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn restore_event_loading_skips_superseded_full_state_snapshots() {
        let path = std::env::temp_dir().join(format!(
            "chariox-durable-state-restore-compaction-{}-{}.db",
            std::process::id(),
            unix_epoch_ms()
        ));
        let store = DurableKernelStateStore::open(path.clone()).expect("store should open");
        store
            .append_event(
                "session.updated",
                Some("session-1".to_string()),
                serde_json::json!({"revision": 1, "payload": "x".repeat(1_000_000)}),
            )
            .expect("first session snapshot should append");
        let unrelated = store
            .append_event(
                "agent.updated",
                Some("agent-1".to_string()),
                serde_json::json!({"revision": 1}),
            )
            .expect("unrelated event should append");
        store
            .append_event(
                "workflow.runtime.updated",
                Some("session-1".to_string()),
                serde_json::json!({"revision": 2}),
            )
            .expect("latest session snapshot should append");
        store
            .append_event(
                "agent.runtime_profile_updated",
                Some("agent-1".to_string()),
                serde_json::json!({"revision": 1, "payload": "x".repeat(1_000_000)}),
            )
            .expect("first agent runtime profile should append");
        let latest_agent_profile = store
            .append_event(
                "agent.runtime_profile_updated",
                Some("agent-1".to_string()),
                serde_json::json!({"revision": 2}),
            )
            .expect("latest agent runtime profile should append");

        let restored = store
            .load_restore_events_after_batch(0, 10)
            .expect("restore events should load");
        assert_eq!(restored.len(), 3);
        assert_eq!(restored[0].kind, "session.updated");
        assert_eq!(restored[1], unrelated);
        assert_eq!(restored[2], latest_agent_profile);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn durable_state_open_stamps_format_version_and_preserves_incremental_vacuum() {
        let dir = crate::test_support::TestTempDir::new("durable-state-format-stamp");
        let path = dir.path().join("kernel.db");
        let store = DurableKernelStateStore::open(path.clone()).expect("fresh store should open");
        drop(store);

        let connection = Connection::open(&path).expect("sqlite should reopen");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("user_version should read");
        let auto_vacuum: i64 = connection
            .pragma_query_value(None, "auto_vacuum", |row| row.get(0))
            .expect("auto_vacuum should read");
        assert_eq!(
            version, 1,
            "fresh durable state should stamp format version 1"
        );
        assert_eq!(
            auto_vacuum, 2,
            "fresh durable state must preserve INCREMENTAL auto_vacuum"
        );
    }

    #[test]
    fn durable_state_open_rejects_newer_format_version_without_mutating_database() {
        let dir = crate::test_support::TestTempDir::new("durable-state-newer-version");
        let path = dir.path().join("kernel.db");
        let store = DurableKernelStateStore::open(path.clone()).expect("initial store should open");
        drop(store);

        // Keep the last handle open so SQLite cannot checkpoint the WAL on close.
        let writer = Connection::open(&path).unwrap();
        writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        writer.pragma_update(None, "user_version", 99).unwrap();

        let error = DurableKernelStateStore::open(path.clone())
            .expect_err("older kernel must refuse state written by a newer format version");
        let message = error.to_string();
        assert!(
            message.contains("state format 99"),
            "error should name the database state format version: {message}"
        );
        assert!(
            message.contains("supports format 1"),
            "error should name this kernel's supported format version: {message}"
        );
        assert!(
            message.to_ascii_lowercase().contains("downgrad"),
            "error should explain that downgrading kernel state is not supported: {message}"
        );

        let connection = Connection::open(&path).expect("sqlite should still open");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("user_version should remain intact");
        assert_eq!(version, 99, "refused open must not overwrite user_version");
    }

    #[test]
    fn durable_state_open_rejects_negative_format_version() {
        let dir = crate::test_support::TestTempDir::new("durable-state-negative-version");
        let path = dir.path().join("kernel.db");
        {
            let connection = Connection::open(&path).expect("sqlite should create db");
            connection
                .execute("CREATE TABLE probe (id INTEGER PRIMARY KEY)", [])
                .expect("probe table should create");
            connection
                .pragma_update(None, "user_version", -1_i32)
                .expect("simulate corrupt negative format version");
        }

        let error = DurableKernelStateStore::open(path)
            .expect_err("negative format version must be refused");
        let message = error.to_string();
        assert!(
            message.contains("-1"),
            "error should name the invalid format version: {message}"
        );
    }

    #[test]
    fn durable_state_open_upgrades_unversioned_preexisting_database() {
        let dir = crate::test_support::TestTempDir::new("durable-state-unversioned");
        let path = dir.path().join("kernel.db");
        let store = DurableKernelStateStore::open(path.clone()).expect("initial store should open");
        let event = store
            .append_event(
                "session.updated",
                Some("room-1".into()),
                serde_json::json!({"id": "room-1"}),
            )
            .expect("event should append");
        drop(store);

        {
            let connection = Connection::open(&path).expect("sqlite should open");
            connection
                .pragma_update(None, "user_version", 0_u32)
                .expect("simulate pre-versioning database");
        }

        let reopened =
            DurableKernelStateStore::open(path.clone()).expect("unversioned DB should open");
        let loaded = reopened
            .load_restore_events_after_batch(0, 10)
            .expect("events should still load");
        assert!(loaded.iter().any(|e| e.event_id == event.event_id));
        drop(reopened);

        let connection = Connection::open(&path).expect("sqlite should reopen");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("user_version should read");
        assert_eq!(
            version, 1,
            "unversioned DB should be stamped with version 1"
        );
    }
}

/// Synchronous storage APIs can be called by an actor on Tokio. Yield its worker
/// for the whole durable wait rather than occupying the async executor.
pub fn await_writer_response<T>(receiver: Receiver<T>) -> Result<T, mpsc::RecvError> {
    let observation = crate::runtime::request_metrics::RequestObservation::current();
    let started = Instant::now();
    let receive = || receiver.recv();
    let result = if tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(receive)
    } else {
        receive()
    };
    if let Some(observation) = observation {
        observation.record_durable_wait(started.elapsed());
    }
    result
}

/// Bounded durable wait for callers that must return a finite hold reason when
/// the writer is congested rather than waiting indefinitely.
pub fn await_writer_response_timeout<T>(
    receiver: Receiver<T>,
    timeout: Duration,
) -> Result<T, mpsc::RecvTimeoutError> {
    let observation = crate::runtime::request_metrics::RequestObservation::current();
    let started = Instant::now();
    let receive = || receiver.recv_timeout(timeout);
    let result = if tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(receive)
    } else {
        receive()
    };
    if let Some(observation) = observation {
        observation.record_durable_wait(started.elapsed());
    }
    result
}

struct DurableRequestTiming {
    observation: crate::runtime::request_metrics::RequestObservation,
    started: Instant,
    sync_started: u64,
}
impl DurableRequestTiming {
    fn new(observation: crate::runtime::request_metrics::RequestObservation) -> Self {
        Self {
            observation,
            started: Instant::now(),
            sync_started: sync_timing::sync_us(),
        }
    }
}
impl Drop for DurableRequestTiming {
    fn drop(&mut self) {
        self.observation
            .record_durable_commit(self.started.elapsed());
        self.observation
            .record_fsync(sync_timing::sync_us().saturating_sub(self.sync_started));
    }
}
