//! Pre-quiescence ClientAppView update handoff coordinator (Stage 1 Plan Section 4.3.2).
//!
//! Coordinates the strict three-phase barrier before installer quiescence and migration
//! snapshot:
//! 1. Enter `PreparingUpdate`: immediately close both new old-generation `ClientAppView::Open`
//!    admission (holding callers on a completion-retaining `OpenWaiter`) and unseen ordinary
//!    mutations (dedupe-lookup-first transaction serialized against barrier transitions,
//!    returning existing receipts verbatim and persisting durable
//!    `NotAdmitted { reason: "APP_UPDATE_PREPARING" }` receipts retained >= 24h across
//!    both commit and abort).
//! 2. Collect bounded `beforeUpdate` `prepareReady` acknowledgements from snapshotted open
//!    views (enforcing the 5 s deadline on acceptance), allowing tracked prepare-save writes
//!    with revision preconditions or validated pinned migration-exempt draft refs, then close
//!    prepare-save admission.
//! 3. Drain all already-admitted operations to zero before quiescence/snapshot (validating
//!    `handoff_id` and drain readiness inside the commit critical section), or restore both
//!    `Open` and ordinary mutation admission immediately on abort/hold/timeout.

pub mod checkpoint;
pub mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_HANDOFF_OWNER_TOKEN: AtomicU64 = AtomicU64::new(1);

fn next_handoff_owner_token() -> u64 {
    NEXT_HANDOFF_OWNER_TOKEN.fetch_add(1, Ordering::Relaxed)
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::watch;

pub use checkpoint::{
    deterministic_handoff_operation_id, CheckpointDraft, HandoffCheckpoint, HeadClassification,
    PossiblySent, SettledStep, TerminalOutcome,
};
pub use store::{
    sha256_hex, HandoffMaintenanceReport, HandoffStore, ReceiptAdmission, StoredDraft,
    MAX_DISPOSABLE_READ_BYTES, MAX_DISPOSABLE_READ_ROWS, UNPINNED_DRAFT_RETENTION_MS,
    UPLOAD_TTL_MS,
};

/// Typed refusal reason persisted in durable operation receipts when an unseen ordinary
/// mutation arrives after `PreparingUpdate` has closed ordinary admission.
pub const REASON_APP_UPDATE_PREPARING: &str = "APP_UPDATE_PREPARING";
/// Typed refusal reason when a call targets a permanently fenced old generation.
pub const REASON_APP_VIEW_STALE: &str = "APP_VIEW_STALE";
/// Maximum per-chunk draft upload size (192 KiB, fitting inside the 256 KiB bridge cap).
pub const MAX_DRAFT_CHUNK_BYTES: usize = 192 * 1024;
/// Maximum host draft cap (2 MiB, covering Univer's 512 KiB workbook limit).
pub const MAX_HOST_DRAFT_BYTES: usize = 2 * 1024 * 1024;
/// Minimum durable receipt retention window across both commit and abort (24 hours).
pub const RECEIPT_RETENTION_MS: u64 = 24 * 60 * 60 * 1000;
/// Hard deadline for `chariox.view.beforeUpdate` preparation (5 seconds).
pub const PREPARE_DEADLINE_MS: u64 = 5_000;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HandoffError {
    #[error("invalid handoff request: {0}")]
    InvalidRequest(String),
    #[error("handoff resource not found: {0}")]
    NotFound(String),
    #[error("handoff conflict: {0}")]
    Conflict(String),
    #[error("handoff limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("handoff integrity mismatch: {0}")]
    IntegrityMismatch(String),
    #[error("handoff storage unavailable: {0}")]
    Storage(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OperationKey {
    pub owner_id: String,
    pub scope_id: String,
    pub installation_id: String,
    pub generation: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOutcomeStatus {
    UserCanceled,
    ApprovalDenied,
    ConfirmationDeclined,
    ConfirmationExpired,
    DomainRefusal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OperationState {
    Pending,
    Committed {
        result: Value,
    },
    TerminalOutcome {
        status: TerminalOutcomeStatus,
        reason: String,
    },
    NotAdmitted {
        reason: String,
    },
    UpdatePreempted {
        reason: String,
        effect_none: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationReceipt {
    pub key: OperationKey,
    pub method: String,
    pub input_digest: String,
    pub prepare_save: bool,
    pub state: OperationState,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub retain_until_ms: u64,
}

/// Pinned, content-addressed, migration-exempt draft reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRef {
    pub ref_id: String,
    pub total_bytes: usize,
    pub sha256: String,
    pub entity_id: String,
    pub base_revision: String,
}

/// Request payload for mutation admission through the pre-quiescence barrier.
#[derive(Debug, Clone)]
pub struct MutationAdmissionRequest {
    pub key: OperationKey,
    pub view_id: String,
    pub method: String,
    pub input_digest: String,
    pub prepare_save: bool,
    /// Required for `prepare_save` calls targeting shared state (prevents blind overwrite).
    pub expected_state_revision: Option<String>,
    /// Alternative to `expected_state_revision`: persisting into a validated pinned draft slot.
    pub draft_ref: Option<DraftRef>,
}

/// Outcome of `admit_mutation` under the serialized dedupe-lookup-first transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    /// New operation admitted as `Pending` for execution.
    Admitted(OperationReceipt),
    /// Existing receipt returned directly (never overwritten by `PreparingUpdate`).
    Deduplicated(OperationReceipt),
    /// Unseen operation refused before admission with a persisted durable `NotAdmitted` receipt.
    RefusedNotAdmitted {
        reason: String,
        receipt: OperationReceipt,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenWaitState {
    Pending,
    Released,
    FencedStorage,
}

/// Completion-retaining wait handle for held `ClientAppView::Open` callers.
/// Unlike bare `Notify::notified()`, calling `.wait().await` after commit/abort/fence has already
/// occurred returns immediately without stranding the caller.
#[derive(Clone, Debug)]
pub struct OpenWaiter(watch::Receiver<OpenWaitState>);

impl OpenWaiter {
    pub async fn wait(mut self) -> Result<(), HandoffError> {
        let state = *self.0.borrow();
        let final_state = match state {
            OpenWaitState::Pending => match self
                .0
                .wait_for(|current| *current != OpenWaitState::Pending)
                .await
            {
                Ok(guard) => *guard,
                Err(_) => OpenWaitState::Released,
            },
            other => other,
        };
        match final_state {
            OpenWaitState::Released | OpenWaitState::Pending => Ok(()),
            OpenWaitState::FencedStorage => Err(HandoffError::Storage(
                "durable writer fenced after indeterminate install commit; recovery required"
                    .into(),
            )),
        }
    }
}

/// Result of checking `ClientAppView::Open` admission against the coordinator.
#[derive(Clone, Debug)]
pub enum OpenGate {
    /// Admission is open for the current active generation.
    Allowed { generation: u64 },
    /// Admission is held while `PreparingUpdate` is active; await `waiter.wait()`
    /// to wake reliably even if commit/abort completed before the wait started.
    Held {
        handoff_id: String,
        waiter: OpenWaiter,
    },
}

/// Outcome of atomically verifying pre-quiescence and claiming sole lifecycle ownership
/// of an update handoff barrier under the coordinator's lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleHandoffClaim {
    /// Ownership transferred (or freshly armed with zero open views) under `owner_token`.
    Claimed(u64),
    /// The target generation is already active in the coordinator with no barrier active.
    AlreadyCommitted,
    /// Barrier is missing while views are open, belongs to another request/generation,
    /// still has unready views, or still has unsettled `Pending` receipts.
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareUpdateNotice {
    pub handoff_id: String,
    pub from_generation: u64,
    pub next_generation: u64,
    pub deadline_ms: u64,
    pub participants: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareTimeoutOutcome {
    pub handoff_id: String,
    pub restored_generation: u64,
    pub timed_out_views: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbortOutcome {
    pub handoff_id: String,
    pub restored_generation: u64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutcome {
    pub handoff_id: String,
    pub from_generation: u64,
    pub active_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareReadyResult {
    pub handoff_id: String,
    pub remaining_views: usize,
    pub prepare_saves_closed: bool,
}

#[derive(Debug)]
struct PreparingState {
    handoff_id: String,
    owner_request_id: Option<String>,
    owner_token: u64,
    lifecycle_owned: bool,
    from_generation: u64,
    next_generation: u64,
    deadline_ms: u64,
    participants: BTreeSet<String>,
    ready_views: BTreeMap<String, Option<DraftRef>>,
    prepare_saves_open: bool,
    open_done_tx: watch::Sender<OpenWaitState>,
    open_done_rx: watch::Receiver<OpenWaitState>,
    progress_tx: watch::Sender<u64>,
    #[cfg(any(test, feature = "test-support"))]
    held_waiters_tx: watch::Sender<usize>,
}

#[derive(Debug)]
struct InstallationBarrier {
    active_generation: u64,
    fenced_generations: BTreeSet<u64>,
    fenced_storage_error: Option<String>,
    open_views: BTreeSet<String>,
    in_flight_unkeyed: usize,
    preparing: Option<PreparingState>,
    latest_notice: Option<crate::local::AppViewHandoffNotice>,
}

/// RAII drain guard for an admitted non-meta `CallUserAppView` without an `operation_id`.
/// Decrements `in_flight_unkeyed` and wakes any quiescence waiter on drop.
pub struct UnkeyedCallGuard {
    installations: Arc<Mutex<BTreeMap<(String, String), InstallationBarrier>>>,
    owner_id: String,
    installation_id: String,
}

impl Drop for UnkeyedCallGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.installations.lock() {
            if let Some(state) = map.get_mut(&(self.owner_id.clone(), self.installation_id.clone()))
            {
                state.in_flight_unkeyed = state.in_flight_unkeyed.saturating_sub(1);
                if let Some(prep) = &state.preparing {
                    let next = prep.progress_tx.borrow().wrapping_add(1);
                    let _ = prep.progress_tx.send(next);
                }
            }
        }
    }
}

type ChangeNotifier = Arc<dyn Fn(&str) + Send + Sync>;

/// Coordinates ClientAppView pre-quiescence update barriers, open-view admission
/// gating, and durable operation receipt / draft-ref persistence.
#[derive(Clone)]
pub struct ClientAppViewHandoffCoordinator {
    store: HandoffStore,
    installations: Arc<Mutex<BTreeMap<(String, String), InstallationBarrier>>>,
    on_change: Option<ChangeNotifier>,
}

impl ClientAppViewHandoffCoordinator {
    pub fn new(store: HandoffStore) -> Self {
        Self {
            store,
            installations: Arc::new(Mutex::new(BTreeMap::new())),
            on_change: None,
        }
    }

    pub fn with_change_notifier(mut self, notifier: ChangeNotifier) -> Self {
        self.on_change = Some(notifier);
        self
    }

    fn notify_change(&self, owner_id: &str) {
        if let Some(notifier) = &self.on_change {
            notifier(owner_id);
        }
    }

    /// Returns the latest handoff notice per installation for `owner_id` so
    /// `SubscribeUserAppViews` can drive native clients through `PrepareUpdate`,
    /// `GenerationChanged`, and `UpdateAborted` transitions.
    pub fn active_notices_for_owner(
        &self,
        owner_id: &str,
    ) -> Vec<crate::local::AppViewHandoffNotice> {
        let Ok(map) = self.installations.lock() else {
            return Vec::new();
        };
        map.iter()
            .filter(|((owner, _), _)| owner == owner_id)
            .filter_map(|(_, state)| state.latest_notice.clone())
            .collect()
    }

    pub fn store(&self) -> &HandoffStore {
        &self.store
    }

    /// Registers an installation's active generation (advancing `active_generation` if
    /// no update barrier is active and a newer generation is observed from durable state).
    pub fn register_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        active_generation: u64,
    ) -> Result<(), HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let entry = map
            .entry((owner_id.to_owned(), installation_id.to_owned()))
            .or_insert_with(|| InstallationBarrier {
                active_generation,
                fenced_generations: BTreeSet::new(),
                fenced_storage_error: None,
                open_views: BTreeSet::new(),
                in_flight_unkeyed: 0,
                preparing: None,
                latest_notice: None,
            });
        if entry.preparing.is_none()
            && entry.fenced_storage_error.is_none()
            && active_generation > entry.active_generation
        {
            entry.active_generation = active_generation;
        }
        Ok(())
    }

    /// Checks whether a new `ClientAppView::Open` may proceed or must hold until
    /// `PreparingUpdate` commits or aborts.
    pub fn check_open_admission(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<OpenGate, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }
        if let Some(prep) = &state.preparing {
            #[cfg(any(test, feature = "test-support"))]
            prep.held_waiters_tx.send_modify(|count| *count += 1);
            return Ok(OpenGate::Held {
                handoff_id: prep.handoff_id.clone(),
                waiter: OpenWaiter(prep.open_done_rx.clone()),
            });
        }
        Ok(OpenGate::Allowed {
            generation: state.active_generation,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn subscribe_held_open_waiters(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> watch::Receiver<usize> {
        self.installations
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&(owner_id.to_owned(), installation_id.to_owned()))
                    .and_then(|state| state.preparing.as_ref())
                    .map(|prep| prep.held_waiters_tx.subscribe())
            })
            .expect("active PreparingUpdate barrier for held-open waiter subscription")
    }

    /// Returns `true` ONLY when `(owner_id, installation_id)` has an active
    /// `PreparingUpdate` barrier owned by `request_id` for `expected_generation`
    /// whose snapshotted participants are all ready and whose pending receipts
    /// have drained to zero.
    pub fn is_request_quiescent(
        &self,
        owner_id: &str,
        installation_id: &str,
        request_id: &str,
        expected_generation: u64,
    ) -> Result<bool, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Ok(false);
        };
        let Some(prep) = &state.preparing else {
            return Ok(false);
        };
        if prep.owner_request_id.as_deref() != Some(request_id)
            || prep.next_generation != expected_generation
        {
            return Ok(false);
        }
        let all_ready = prep
            .participants
            .iter()
            .all(|view_id| prep.ready_views.contains_key(view_id));
        if !all_ready || state.in_flight_unkeyed > 0 {
            return Ok(false);
        }
        Ok(self
            .store
            .pending_count(owner_id, installation_id, prep.from_generation)?
            == 0)
    }

    /// Returns `true` when starting a replacement for `(owner_id, installation_id)`
    /// would violate an active pre-quiescence barrier or bypass mounted open views
    /// that have not completed a matching `PreparingUpdate` handoff.
    pub fn is_direct_update_blocked(
        &self,
        owner_id: &str,
        installation_id: &str,
        request_id: &str,
        expected_generation: u64,
    ) -> Result<bool, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Ok(false);
        };
        if let Some(prep) = &state.preparing {
            if prep.owner_request_id.as_deref() != Some(request_id)
                || prep.next_generation != expected_generation
            {
                return Ok(true);
            }
            let all_ready = prep
                .participants
                .iter()
                .all(|view_id| prep.ready_views.contains_key(view_id));
            if !all_ready || state.in_flight_unkeyed > 0 {
                return Ok(true);
            }
            return Ok(self.store.pending_count(
                owner_id,
                installation_id,
                prep.from_generation,
            )? > 0);
        }
        Ok(!state.open_views.is_empty() || state.in_flight_unkeyed > 0)
    }

    /// Atomically gates a non-meta `CallUserAppView` without an `operation_id` against
    /// `PreparingUpdate` and fenced generations, tracking it in `in_flight_unkeyed` until
    /// the returned RAII guard drops so quiescence drains every in-flight call.
    pub fn admit_unkeyed_call(
        &self,
        owner_id: &str,
        installation_id: &str,
        generation: u64,
    ) -> Result<Result<UnkeyedCallGuard, &'static str>, HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }
        if state.fenced_generations.contains(&generation) || generation != state.active_generation {
            return Ok(Err(REASON_APP_VIEW_STALE));
        }
        if state.preparing.is_some() {
            return Ok(Err(REASON_APP_UPDATE_PREPARING));
        }
        state.in_flight_unkeyed += 1;
        Ok(Ok(UnkeyedCallGuard {
            installations: Arc::clone(&self.installations),
            owner_id: owner_id.to_owned(),
            installation_id: installation_id.to_owned(),
        }))
    }

    /// Records an admitted open view so it is included in the next `PreparingUpdate`
    /// participant snapshot. Refuses if `PreparingUpdate` is already active.
    pub fn register_open_view(
        &self,
        owner_id: &str,
        installation_id: &str,
        view_id: &str,
    ) -> Result<u64, HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }
        if state.preparing.is_some() {
            return Err(HandoffError::Conflict(REASON_APP_UPDATE_PREPARING.into()));
        }
        state.open_views.insert(view_id.to_owned());
        Ok(state.active_generation)
    }

    /// Removes a closed or expired view from the active view set. If `PreparingUpdate`
    /// is active and the view was a snapshotted participant, removes it from the pending
    /// participant set and closes prepare-save admission if no unready participants remain.
    pub fn unregister_open_view(
        &self,
        owner_id: &str,
        installation_id: &str,
        view_id: &str,
    ) -> Result<(), HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        if let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) {
            state.open_views.remove(view_id);
            if let Some(prep) = state.preparing.as_mut() {
                if prep.participants.remove(view_id) {
                    prep.ready_views.remove(view_id);
                    if prep.participants.len() <= prep.ready_views.len() {
                        prep.prepare_saves_open = false;
                    }
                    let next = prep.progress_tx.borrow().wrapping_add(1);
                    let _ = prep.progress_tx.send(next);
                }
            }
        }
        Ok(())
    }

    /// Phase 1: enters `PreparingUpdate`, immediately closing both new `ClientAppView::Open`
    /// admission and unseen ordinary mutation admission while snapshotting all open views.
    pub fn begin_prepare_update(
        &self,
        owner_id: &str,
        installation_id: &str,
        next_generation: u64,
        now_ms: u64,
        deadline_duration_ms: Option<u64>,
    ) -> Result<PrepareUpdateNotice, HandoffError> {
        self.begin_prepare_update_for_request(
            owner_id,
            installation_id,
            next_generation,
            None,
            now_ms,
            deadline_duration_ms,
        )
        .map(|(notice, _)| notice)
    }

    /// Arms a `PreparingUpdate` barrier associated with an install/update `owner_request_id`.
    ///
    /// If the installation already has an active barrier owned by the *same* `owner_request_id`
    /// targeting the same `next_generation` (for example when recovery or status polling
    /// requeues an already-starting request), returns that existing notice with
    /// `joined_existing = true` instead of failing with conflict.
    pub fn begin_prepare_update_for_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        next_generation: u64,
        owner_request_id: Option<&str>,
        now_ms: u64,
        deadline_duration_ms: Option<u64>,
    ) -> Result<(PrepareUpdateNotice, bool), HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }
        if let Some(existing) = &state.preparing {
            if owner_request_id.is_some()
                && existing.owner_request_id.as_deref() == owner_request_id
                && existing.next_generation == next_generation
            {
                return Ok((
                    PrepareUpdateNotice {
                        handoff_id: existing.handoff_id.clone(),
                        from_generation: existing.from_generation,
                        next_generation: existing.next_generation,
                        deadline_ms: existing.deadline_ms,
                        participants: existing.participants.iter().cloned().collect(),
                    },
                    true,
                ));
            }
            return Err(HandoffError::Conflict(
                "an update preparation barrier is already active".into(),
            ));
        }
        if next_generation <= state.active_generation {
            return Err(HandoffError::InvalidRequest(
                "next_generation must exceed active_generation".into(),
            ));
        }
        let handoff_id = format!("handoff-{:032x}", rand::random::<u128>());
        let deadline_ms = now_ms.saturating_add(
            deadline_duration_ms
                .unwrap_or(PREPARE_DEADLINE_MS)
                .clamp(1, PREPARE_DEADLINE_MS),
        );
        let participants = state.open_views.clone();
        let prepare_saves_open = !participants.is_empty();
        let from_generation = state.active_generation;
        let (open_done_tx, open_done_rx) = watch::channel(OpenWaitState::Pending);
        let (progress_tx, _) = watch::channel(0u64);
        #[cfg(any(test, feature = "test-support"))]
        let (held_waiters_tx, _) = watch::channel(0usize);
        let participant_list: Vec<String> = participants.iter().cloned().collect();
        state.latest_notice = Some(crate::local::AppViewHandoffNotice {
            kind: crate::local::AppViewHandoffNoticeKind::PrepareUpdate,
            installation_id: installation_id.to_owned(),
            handoff_id: handoff_id.clone(),
            from_generation: from_generation.to_string(),
            next_generation: Some(next_generation.to_string()),
            deadline_ms: Some(deadline_ms),
            participants: participant_list.clone(),
            reason: None,
        });
        state.preparing = Some(PreparingState {
            handoff_id: handoff_id.clone(),
            owner_request_id: owner_request_id.map(str::to_owned),
            owner_token: next_handoff_owner_token(),
            lifecycle_owned: false,
            from_generation,
            next_generation,
            deadline_ms,
            participants,
            ready_views: BTreeMap::new(),
            prepare_saves_open,
            open_done_tx,
            open_done_rx,
            progress_tx,
            #[cfg(any(test, feature = "test-support"))]
            held_waiters_tx,
        });
        drop(map);
        self.notify_change(owner_id);
        Ok((
            PrepareUpdateNotice {
                handoff_id,
                from_generation,
                next_generation,
                deadline_ms,
                participants: participant_list,
            },
            false,
        ))
    }

    /// Dedupe-lookup-first mutation admission transaction serialized against barrier transitions.
    ///
    /// Holds the coordinator lock across gate evaluation AND SQLite receipt admission so no
    /// mutation can observe an open gate and insert `Pending` after `PreparingUpdate` observes
    /// zero pending writes. Existing receipts are ALWAYS returned verbatim before applying
    /// `PreparingUpdate`, `APP_VIEW_STALE`, or unseen `prepare_save` draft validation.
    pub fn admit_mutation(
        &self,
        request: &MutationAdmissionRequest,
        now_ms: u64,
    ) -> Result<AdmissionDecision, HandoffError> {
        self.admit_mutation_with_disposable_read(request, false, now_ms)
    }

    /// Dedupe-lookup-first admission that marks verified read-only (non-idempotent) calls
    /// with `disposable_read = true` so they are bounded separately without ever evicting
    /// unexpired mutation or handoff replay receipts.
    pub fn admit_mutation_with_disposable_read(
        &self,
        request: &MutationAdmissionRequest,
        disposable_read: bool,
        now_ms: u64,
    ) -> Result<AdmissionDecision, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(
            request.key.owner_id.clone(),
            request.key.installation_id.clone(),
        )) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }

        let mut active_prepare_handoff: Option<&str> = None;
        let refuse_reason = if state.fenced_generations.contains(&request.key.generation)
            || request.key.generation != state.active_generation
        {
            Some(REASON_APP_VIEW_STALE)
        } else if let Some(prep) = &state.preparing {
            if !request.prepare_save
                || !prep.prepare_saves_open
                || !prep.participants.contains(&request.view_id)
            {
                Some(REASON_APP_UPDATE_PREPARING)
            } else {
                active_prepare_handoff = Some(prep.handoff_id.as_str());
                None
            }
        } else {
            None
        };

        let owner_id = &request.key.owner_id;
        let installation_id = &request.key.installation_id;
        let expected_rev = request.expected_state_revision.as_ref();
        let draft_ref = request.draft_ref.as_ref();

        match self.store.admit_or_dedupe_operation_with_class(
            &request.key,
            &request.method,
            &request.input_digest,
            request.prepare_save,
            disposable_read && !request.prepare_save,
            refuse_reason,
            now_ms,
            |tx| {
                if let Some(handoff_id) = active_prepare_handoff {
                    if let Some(pinned) = draft_ref {
                        HandoffStore::verify_pinned_draft_in_tx(
                            tx,
                            owner_id,
                            installation_id,
                            handoff_id,
                            pinned,
                        )?;
                    } else if expected_rev.is_none() {
                        return Err(HandoffError::InvalidRequest(
                            "prepare_save must carry expected_state_revision or a verified pinned draft_ref"
                                .into(),
                        ));
                    }
                }
                Ok(())
            },
        )? {
            ReceiptAdmission::Existing(receipt) => Ok(AdmissionDecision::Deduplicated(receipt)),
            ReceiptAdmission::Admitted(receipt) => match &receipt.state {
                OperationState::NotAdmitted { reason } => Ok(AdmissionDecision::RefusedNotAdmitted {
                    reason: reason.clone(),
                    receipt,
                }),
                _ => Ok(AdmissionDecision::Admitted(receipt)),
            },
        }
    }

    /// Settles a previously admitted `Pending` operation to a terminal outcome and notifies
    /// any quiescence waiter on the installation.
    pub fn settle_mutation(
        &self,
        key: &OperationKey,
        state: OperationState,
        now_ms: u64,
    ) -> Result<OperationReceipt, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let receipt = self.store.settle_operation(key, state, now_ms)?;
        if let Some(inst) = map.get(&(key.owner_id.clone(), key.installation_id.clone())) {
            if let Some(prep) = &inst.preparing {
                let next = prep.progress_tx.borrow().wrapping_add(1);
                let _ = prep.progress_tx.send(next);
            }
        }
        Ok(receipt)
    }

    /// Queries an operation receipt (`GetAppViewOperation`), returning retained receipts
    /// across generation swaps and aborts.
    pub fn get_operation(
        &self,
        key: &OperationKey,
    ) -> Result<Option<OperationReceipt>, HandoffError> {
        self.store.get_operation(key)
    }

    /// Phase 2: records a participant view's `prepareReady` completion, enforcing
    /// `now_ms < deadline_ms`. Once every snapshotted participant has acknowledged,
    /// closes prepare-save admission too.
    pub fn mark_prepare_ready(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        view_id: &str,
        draft_ref: Option<DraftRef>,
        now_ms: u64,
    ) -> Result<PrepareReadyResult, HandoffError> {
        if let Some(ref pinned) = draft_ref {
            let stored = self
                .store
                .read_pinned_draft(owner_id, installation_id, &pinned.ref_id)?;
            if stored.draft_ref.sha256 != pinned.sha256
                || stored.draft_ref.total_bytes != pinned.total_bytes
            {
                return Err(HandoffError::IntegrityMismatch(
                    "prepareReady draft_ref failed verification".into(),
                ));
            }
        }
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        let Some(prep) = state.preparing.as_mut() else {
            return Err(HandoffError::Conflict(
                "no update preparation is active".into(),
            ));
        };
        if prep.handoff_id != handoff_id {
            return Err(HandoffError::Conflict("handoff_id mismatch".into()));
        }
        if now_ms >= prep.deadline_ms {
            return Err(HandoffError::Conflict(
                "prepareReady arrived after the prepare deadline expired".into(),
            ));
        }
        if !prep.participants.contains(view_id) {
            return Err(HandoffError::NotFound(
                "view_id is not a snapshotted prepare participant".into(),
            ));
        }
        prep.ready_views.insert(view_id.to_owned(), draft_ref);
        let remaining_views = prep
            .participants
            .len()
            .saturating_sub(prep.ready_views.len());
        if remaining_views == 0 {
            prep.prepare_saves_open = false;
        }
        let next = prep.progress_tx.borrow().wrapping_add(1);
        let _ = prep.progress_tx.send(next);
        Ok(PrepareReadyResult {
            handoff_id: prep.handoff_id.clone(),
            remaining_views,
            prepare_saves_closed: !prep.prepare_saves_open,
        })
    }

    /// Records `prepareReady` for a specific participating `view_id`.
    /// Omitting `view_id` is rejected whenever any view is participating so one window
    /// or device can never close prepare-save admission for another window.
    pub fn mark_prepare_ready_for_owner(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        view_id: Option<&str>,
        draft_ref: Option<DraftRef>,
        now_ms: u64,
    ) -> Result<PrepareReadyResult, HandoffError> {
        if let Some(view_id) = view_id {
            return self.mark_prepare_ready(
                owner_id,
                installation_id,
                handoff_id,
                view_id,
                draft_ref,
                now_ms,
            );
        }
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        let Some(prep) = state.preparing.as_mut() else {
            return Err(HandoffError::Conflict(
                "no update preparation is active".into(),
            ));
        };
        if prep.handoff_id != handoff_id {
            return Err(HandoffError::Conflict("handoff_id mismatch".into()));
        }
        if now_ms >= prep.deadline_ms {
            return Err(HandoffError::Conflict(
                "prepareReady arrived after the prepare deadline expired".into(),
            ));
        }
        if !prep.participants.is_empty() {
            return Err(HandoffError::InvalidRequest(
                "view_id is required to acknowledge prepareReady for participating views".into(),
            ));
        }
        prep.prepare_saves_open = false;
        let next = prep.progress_tx.borrow().wrapping_add(1);
        let _ = prep.progress_tx.send(next);
        Ok(PrepareReadyResult {
            handoff_id: prep.handoff_id.clone(),
            remaining_views: 0,
            prepare_saves_closed: true,
        })
    }

    /// Phase 3: atomically verifies both ordinary and prepare-save admission are closed AND
    /// zero unsettled (`Pending`) operations or unkeyed calls remain for `from_generation`.
    pub fn check_quiescence_ready(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<bool, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        let Some(prep) = &state.preparing else {
            return Err(HandoffError::Conflict(
                "no update preparation is active".into(),
            ));
        };
        if prep.handoff_id != handoff_id {
            return Err(HandoffError::Conflict("handoff_id mismatch".into()));
        }
        if prep.prepare_saves_open || state.in_flight_unkeyed > 0 {
            return Ok(false);
        }
        Ok(self
            .store
            .pending_count(owner_id, installation_id, prep.from_generation)?
            == 0)
    }

    /// Subscribes to barrier progress updates (`mark_prepare_ready` / `settle_mutation`)
    /// so installer jobs can await quiescence reactively without polling.
    pub fn subscribe_prepare_progress(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<watch::Receiver<u64>, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        let Some(prep) = &state.preparing else {
            return Err(HandoffError::Conflict(
                "no update preparation is active".into(),
            ));
        };
        if prep.handoff_id != handoff_id {
            return Err(HandoffError::Conflict("handoff_id mismatch".into()));
        }
        Ok(prep.progress_tx.subscribe())
    }

    /// Commits the generation swap inside one atomic critical section validating `handoff_id`,
    /// `!prepare_saves_open`, and zero `Pending` receipts, permanently fencing `from_generation`,
    /// releasing abandoned draft upload slots, and waking all held `ClientAppView::Open` waiters.
    pub fn commit_update(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<CommitOutcome, HandoffError> {
        let (outcome, open_done_tx) = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Err(HandoffError::NotFound("installation not registered".into()));
            };
            let Some(prep) = state.preparing.as_ref() else {
                return Err(HandoffError::Conflict(
                    "no update preparation is active".into(),
                ));
            };
            if prep.handoff_id != handoff_id {
                return Err(HandoffError::Conflict("handoff_id mismatch".into()));
            }
            if prep.prepare_saves_open
                || state.in_flight_unkeyed > 0
                || self
                    .store
                    .pending_count(owner_id, installation_id, prep.from_generation)?
                    != 0
            {
                return Err(HandoffError::Conflict(
                    "cannot commit update before all participants are ready and pending writes drain"
                        .into(),
                ));
            }
            let prep = state.preparing.take().expect("checked present");
            state.fenced_generations.insert(prep.from_generation);
            state.active_generation = prep.next_generation;
            state.open_views.clear();
            state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                kind: crate::local::AppViewHandoffNoticeKind::GenerationChanged,
                installation_id: installation_id.to_owned(),
                handoff_id: prep.handoff_id.clone(),
                from_generation: prep.from_generation.to_string(),
                next_generation: Some(prep.next_generation.to_string()),
                deadline_ms: None,
                participants: Vec::new(),
                reason: None,
            });
            (
                CommitOutcome {
                    handoff_id: prep.handoff_id,
                    from_generation: prep.from_generation,
                    active_generation: prep.next_generation,
                },
                prep.open_done_tx,
            )
        };
        let _ = self
            .store
            .cleanup_handoff_uploads(owner_id, installation_id, &outcome.handoff_id);
        let _ = open_done_tx.send(OpenWaitState::Released);
        self.notify_change(owner_id);
        Ok(outcome)
    }

    /// Aborts or holds an update, immediately exiting `PreparingUpdate`, restoring
    /// BOTH `ClientAppView::Open` admission AND ordinary mutation admission on the still-active
    /// generation, releasing abandoned uploads, and keeping persisted `NotAdmitted` receipts
    /// intact (>= 24h).
    pub fn abort_update(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        reason: impl Into<String>,
    ) -> Result<AbortOutcome, HandoffError> {
        let reason = reason.into();
        let (outcome, open_done_tx) = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Err(HandoffError::NotFound("installation not registered".into()));
            };
            let Some(prep) = state.preparing.as_ref() else {
                return Err(HandoffError::Conflict(
                    "no update preparation is active".into(),
                ));
            };
            if prep.handoff_id != handoff_id {
                return Err(HandoffError::Conflict("handoff_id mismatch".into()));
            }
            let prep = state.preparing.take().expect("checked present");
            state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                kind: crate::local::AppViewHandoffNoticeKind::UpdateAborted,
                installation_id: installation_id.to_owned(),
                handoff_id: prep.handoff_id.clone(),
                from_generation: state.active_generation.to_string(),
                next_generation: None,
                deadline_ms: None,
                participants: Vec::new(),
                reason: Some(reason.clone()),
            });
            (
                AbortOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    reason,
                },
                prep.open_done_tx,
            )
        };
        let _ = self
            .store
            .cleanup_handoff_uploads(owner_id, installation_id, &outcome.handoff_id);
        let _ = open_done_tx.send(OpenWaitState::Released);
        self.notify_change(owner_id);
        Ok(outcome)
    }

    /// Enforces the 5 s `beforeUpdate` deadline: if any snapshotted participant has not
    /// completed `prepareReady` by `deadline_ms`, aborts preparation, cleans up abandoned
    /// uploads, and immediately restores both `Open` and ordinary mutation admission.
    pub fn handle_prepare_timeout(
        &self,
        owner_id: &str,
        installation_id: &str,
        now_ms: u64,
    ) -> Result<Option<PrepareTimeoutOutcome>, HandoffError> {
        let timed_out = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Err(HandoffError::NotFound("installation not registered".into()));
            };
            let Some(prep) = state.preparing.as_ref() else {
                return Ok(None);
            };
            let missing: Vec<String> = prep
                .participants
                .iter()
                .filter(|view_id| !prep.ready_views.contains_key(*view_id))
                .cloned()
                .collect();
            if missing.is_empty() || now_ms < prep.deadline_ms {
                return Ok(None);
            }
            let prep = state.preparing.take().expect("checked present");
            state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                kind: crate::local::AppViewHandoffNoticeKind::UpdateAborted,
                installation_id: installation_id.to_owned(),
                handoff_id: prep.handoff_id.clone(),
                from_generation: state.active_generation.to_string(),
                next_generation: None,
                deadline_ms: None,
                participants: Vec::new(),
                reason: Some("prepare_timeout".into()),
            });
            (
                PrepareTimeoutOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    timed_out_views: missing,
                },
                prep.open_done_tx,
            )
        };
        let _ =
            self.store
                .cleanup_handoff_uploads(owner_id, installation_id, &timed_out.0.handoff_id);
        let _ = timed_out.1.send(OpenWaitState::Released);
        self.notify_change(owner_id);
        Ok(Some(timed_out.0))
    }

    /// Finalizes the active handoff once the durable writer confirms `committed_generation`.
    /// No-op if no matching handoff is active.
    pub fn commit_active_handoff_for_generation(
        &self,
        owner_id: &str,
        installation_id: &str,
        committed_generation: u64,
    ) -> Result<Option<CommitOutcome>, HandoffError> {
        self.commit_handoff_for_request(owner_id, installation_id, committed_generation, None)
    }

    /// Finalizes the active handoff once the durable writer confirms `committed_generation`,
    /// optionally matching the owning install `request_id`.
    pub fn commit_handoff_for_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        committed_generation: u64,
        request_id: Option<&str>,
    ) -> Result<Option<CommitOutcome>, HandoffError> {
        let handoff_id = {
            let map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
                return Ok(None);
            };
            let Some(prep) = &state.preparing else {
                return Ok(None);
            };
            if prep.next_generation != committed_generation {
                return Ok(None);
            }
            if let (Some(expected), Some(actual)) = (request_id, prep.owner_request_id.as_deref()) {
                if expected != actual {
                    return Ok(None);
                }
            }
            prep.handoff_id.clone()
        };
        self.commit_update(owner_id, installation_id, &handoff_id)
            .map(Some)
    }

    /// Aborts the active handoff on `(owner_id, installation_id)` ONLY if it is owned by
    /// `request_id`. A stale cancellation or pre-commit exit from an older request never
    /// disturbs a newer request's handoff.
    pub fn abort_handoff_for_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        request_id: &str,
        reason: impl Into<String>,
    ) -> Result<Option<AbortOutcome>, HandoffError> {
        let handoff_id = {
            let map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
                return Ok(None);
            };
            let Some(prep) = &state.preparing else {
                return Ok(None);
            };
            if prep.owner_request_id.as_deref() != Some(request_id) {
                return Ok(None);
            }
            prep.handoff_id.clone()
        };
        self.abort_update(owner_id, installation_id, &handoff_id, reason)
            .map(Some)
    }

    /// Atomically verifies pre-quiescence AND transfers sole lifecycle ownership of the
    /// update barrier for `(owner_id, installation_id, request_id, expected_generation)`
    /// under one coordinator lock acquisition.
    ///
    /// - If a `PreparingUpdate` barrier is active, it must match `request_id` and
    ///   `expected_generation`, have all snapshotted participants ready, and have zero
    ///   pending receipts; if so, ownership is atomically recorded (`lifecycle_owned = true`).
    /// - If no barrier is active and `open_views` is empty with zero pending receipts on
    ///   `base_generation`, atomically arms and claims a fresh quiescent barrier so a racing
    ///   `abort_handoff_if_unclaimed` can never let `start_kind` proceed without a barrier.
    /// - If no barrier is active and `open_views` is non-empty (for example an `Open` mounted
    ///   after a racing abort), returns `LifecycleHandoffClaim::Busy`.
    pub fn claim_quiescent_handoff_for_lifecycle(
        &self,
        owner_id: &str,
        installation_id: &str,
        request_id: &str,
        base_generation: u64,
        expected_generation: u64,
    ) -> Result<LifecycleHandoffClaim, HandoffError> {
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let state = map
            .entry((owner_id.to_owned(), installation_id.to_owned()))
            .or_insert_with(|| InstallationBarrier {
                active_generation: base_generation,
                fenced_generations: BTreeSet::new(),
                fenced_storage_error: None,
                open_views: BTreeSet::new(),
                in_flight_unkeyed: 0,
                preparing: None,
                latest_notice: None,
            });
        if let Some(reason) = &state.fenced_storage_error {
            return Err(HandoffError::Storage(reason.clone()));
        }
        if let Some(prep) = state.preparing.as_mut() {
            if prep.owner_request_id.as_deref() != Some(request_id)
                || prep.next_generation != expected_generation
            {
                return Ok(LifecycleHandoffClaim::Busy);
            }
            let all_ready = prep
                .participants
                .iter()
                .all(|view_id| prep.ready_views.contains_key(view_id));
            if !all_ready || state.in_flight_unkeyed > 0 {
                return Ok(LifecycleHandoffClaim::Busy);
            }
            if self
                .store
                .pending_count(owner_id, installation_id, prep.from_generation)?
                > 0
            {
                return Ok(LifecycleHandoffClaim::Busy);
            }
            let token = next_handoff_owner_token();
            prep.owner_token = token;
            prep.lifecycle_owned = true;
            return Ok(LifecycleHandoffClaim::Claimed(token));
        }
        if state.active_generation >= expected_generation {
            return Ok(LifecycleHandoffClaim::AlreadyCommitted);
        }
        if !state.open_views.is_empty() || state.in_flight_unkeyed > 0 {
            return Ok(LifecycleHandoffClaim::Busy);
        }
        let from_generation = state.active_generation.max(base_generation);
        if self
            .store
            .pending_count(owner_id, installation_id, from_generation)?
            > 0
        {
            return Ok(LifecycleHandoffClaim::Busy);
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let token = next_handoff_owner_token();
        let handoff_id = format!("handoff-{:032x}", rand::random::<u128>());
        let (open_done_tx, open_done_rx) = watch::channel(OpenWaitState::Pending);
        let (progress_tx, _) = watch::channel(0u64);
        #[cfg(any(test, feature = "test-support"))]
        let (held_waiters_tx, _) = watch::channel(0usize);
        state.active_generation = from_generation;
        state.preparing = Some(PreparingState {
            handoff_id,
            owner_request_id: Some(request_id.to_owned()),
            owner_token: token,
            lifecycle_owned: true,
            from_generation,
            next_generation: expected_generation,
            deadline_ms: now_ms.saturating_add(PREPARE_DEADLINE_MS),
            participants: BTreeSet::new(),
            ready_views: BTreeMap::new(),
            prepare_saves_open: false,
            open_done_tx,
            open_done_rx,
            progress_tx,
            #[cfg(any(test, feature = "test-support"))]
            held_waiters_tx,
        });
        Ok(LifecycleHandoffClaim::Claimed(token))
    }

    /// Aborts the barrier for `handoff_id` ONLY if ownership has NOT yet been transferred
    /// to a lifecycle start operation or owner thread.
    pub fn abort_handoff_if_unclaimed(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        reason: impl Into<String>,
    ) -> Result<Option<AbortOutcome>, HandoffError> {
        let reason = reason.into();
        let (outcome, open_done_tx) = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Ok(None);
            };
            let Some(prep) = state.preparing.as_ref() else {
                return Ok(None);
            };
            if prep.handoff_id != handoff_id || prep.lifecycle_owned {
                return Ok(None);
            }
            let prep = state.preparing.take().expect("checked present");
            state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                kind: crate::local::AppViewHandoffNoticeKind::UpdateAborted,
                installation_id: installation_id.to_owned(),
                handoff_id: prep.handoff_id.clone(),
                from_generation: state.active_generation.to_string(),
                next_generation: None,
                deadline_ms: None,
                participants: Vec::new(),
                reason: Some(reason.clone()),
            });
            (
                AbortOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    reason,
                },
                prep.open_done_tx,
            )
        };
        let _ = self
            .store
            .cleanup_handoff_uploads(owner_id, installation_id, &outcome.handoff_id);
        let _ = open_done_tx.send(OpenWaitState::Released);
        self.notify_change(owner_id);
        Ok(Some(outcome))
    }

    /// Aborts the barrier ONLY if it is still owned by the exact lifecycle start `token`.
    pub fn abort_handoff_for_token(
        &self,
        owner_id: &str,
        installation_id: &str,
        token: u64,
        reason: impl Into<String>,
    ) -> Result<Option<AbortOutcome>, HandoffError> {
        let reason = reason.into();
        let (outcome, open_done_tx) = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Ok(None);
            };
            let Some(prep) = state.preparing.as_ref() else {
                return Ok(None);
            };
            if prep.owner_token != token {
                return Ok(None);
            }
            let prep = state.preparing.take().expect("checked present");
            state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                kind: crate::local::AppViewHandoffNoticeKind::UpdateAborted,
                installation_id: installation_id.to_owned(),
                handoff_id: prep.handoff_id.clone(),
                from_generation: state.active_generation.to_string(),
                next_generation: None,
                deadline_ms: None,
                participants: Vec::new(),
                reason: Some(reason.clone()),
            });
            (
                AbortOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    reason,
                },
                prep.open_done_tx,
            )
        };
        let _ = self
            .store
            .cleanup_handoff_uploads(owner_id, installation_id, &outcome.handoff_id);
        let _ = open_done_tx.send(OpenWaitState::Released);
        self.notify_change(owner_id);
        Ok(Some(outcome))
    }

    /// Marks the installation's generation admission fenced after an indeterminate durable
    /// commit (`CommitUnknown`) and wakes any held `ClientAppView::Open` waiters with a
    /// typed storage error instead of leaving them stranded or reopening admission.
    pub fn fence_storage_error(
        &self,
        owner_id: &str,
        installation_id: &str,
        request_id: Option<&str>,
        reason: impl Into<String>,
    ) -> Result<bool, HandoffError> {
        let reason = reason.into();
        let fenced_prep = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let state = map
                .entry((owner_id.to_owned(), installation_id.to_owned()))
                .or_insert_with(|| InstallationBarrier {
                    active_generation: 0,
                    fenced_generations: BTreeSet::new(),
                    fenced_storage_error: None,
                    open_views: BTreeSet::new(),
                    in_flight_unkeyed: 0,
                    preparing: None,
                    latest_notice: None,
                });
            state.fenced_storage_error = Some(reason.clone());
            let matches = state.preparing.as_ref().is_some_and(|prep| {
                request_id.is_none_or(|expected| prep.owner_request_id.as_deref() == Some(expected))
            });
            if matches {
                let prep = state.preparing.take().expect("checked present");
                state.fenced_generations.insert(prep.from_generation);
                state.latest_notice = Some(crate::local::AppViewHandoffNotice {
                    kind: crate::local::AppViewHandoffNoticeKind::UpdateAborted,
                    installation_id: installation_id.to_owned(),
                    handoff_id: prep.handoff_id.clone(),
                    from_generation: prep.from_generation.to_string(),
                    next_generation: None,
                    deadline_ms: None,
                    participants: Vec::new(),
                    reason: Some(reason),
                });
                Some((prep.handoff_id, prep.open_done_tx, prep.progress_tx))
            } else {
                None
            }
        };
        if let Some((handoff_id, open_done_tx, progress_tx)) = fenced_prep {
            let _ = self
                .store
                .cleanup_handoff_uploads(owner_id, installation_id, &handoff_id);
            let _ = open_done_tx.send(OpenWaitState::FencedStorage);
            let next = progress_tx.borrow().wrapping_add(1);
            let _ = progress_tx.send(next);
            self.notify_change(owner_id);
            return Ok(true);
        }
        Ok(false)
    }

    /// Aborts any active handoff on `(owner_id, installation_id)` (e.g. for direct coordinator tests).
    pub fn abort_active_handoff(
        &self,
        owner_id: &str,
        installation_id: &str,
        reason: impl Into<String>,
    ) -> Result<Option<AbortOutcome>, HandoffError> {
        let handoff_id = {
            let map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
                return Ok(None);
            };
            let Some(prep) = &state.preparing else {
                return Ok(None);
            };
            prep.handoff_id.clone()
        };
        self.abort_update(owner_id, installation_id, &handoff_id, reason)
            .map(Some)
    }

    /// Returns whether `generation` has been permanently fenced by a committed update.
    pub fn is_generation_fenced(
        &self,
        owner_id: &str,
        installation_id: &str,
        generation: u64,
    ) -> Result<bool, HandoffError> {
        let map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        Ok(state.fenced_generations.contains(&generation))
    }
}

#[cfg(test)]
mod tests;
