//! Pre-quiescence ClientAppView update handoff coordinator (Stage 1 Plan Section 4.3.2).
//!
//! Coordinates the strict three-phase barrier before installer quiescence and migration
//! snapshot:
//! 1. Enter `PreparingUpdate`: immediately close both new old-generation `ClientAppView::Open`
//!    admission (holding callers on a `tokio::sync::Notify`) and unseen ordinary mutations
//!    (dedupe-lookup-first transaction returning existing receipts verbatim, and persisting
//!    durable `NotAdmitted { reason: "APP_UPDATE_PREPARING" }` receipts retained >= 24h across
//!    both commit and abort).
//! 2. Collect bounded `beforeUpdate` `prepareReady` acknowledgements from snapshotted open
//!    views (up to 5 s deadline), allowing tracked prepare-save writes with revision
//!    preconditions or pinned migration-exempt draft refs, then close prepare-save admission.
//! 3. Drain all already-admitted operations to zero before quiescence/snapshot, or restore
//!    both `Open` and ordinary mutation admission immediately on abort/hold/timeout.

pub mod checkpoint;
pub mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::Notify;

pub use checkpoint::{
    deterministic_handoff_operation_id, CheckpointDraft, HandoffCheckpoint, HeadClassification,
    PossiblySent, SettledStep, TerminalOutcome,
};
pub use store::{sha256_hex, HandoffStore, ReceiptAdmission, StoredDraft};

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
    /// Alternative to `expected_state_revision`: persisting into a pinned draft slot.
    pub draft_ref: Option<DraftRef>,
}

/// Outcome of `admit_mutation` under the dedupe-lookup-first transaction.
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

/// Result of checking `ClientAppView::Open` admission against the coordinator.
#[derive(Clone)]
pub enum OpenGate {
    /// Admission is open for the current active generation.
    Allowed { generation: u64 },
    /// Admission is held while `PreparingUpdate` is active; await `waiter.notified()`
    /// to wake immediately when the update commits or aborts.
    Held {
        handoff_id: String,
        waiter: Arc<Notify>,
    },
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

#[derive(Debug, Clone)]
struct PreparingState {
    handoff_id: String,
    from_generation: u64,
    next_generation: u64,
    deadline_ms: u64,
    participants: BTreeSet<String>,
    ready_views: BTreeMap<String, Option<DraftRef>>,
    prepare_saves_open: bool,
    open_waiters: Arc<Notify>,
}

#[derive(Debug, Clone)]
struct InstallationBarrier {
    active_generation: u64,
    fenced_generations: BTreeSet<u64>,
    open_views: BTreeSet<String>,
    preparing: Option<PreparingState>,
}

/// Coordinates ClientAppView pre-quiescence update barriers, open-view admission
/// gating, and durable operation receipt / draft-ref persistence.
#[derive(Clone)]
pub struct ClientAppViewHandoffCoordinator {
    store: HandoffStore,
    installations: Arc<Mutex<BTreeMap<(String, String), InstallationBarrier>>>,
}

impl ClientAppViewHandoffCoordinator {
    pub fn new(store: HandoffStore) -> Self {
        Self {
            store,
            installations: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn store(&self) -> &HandoffStore {
        &self.store
    }

    /// Registers an installation's active generation (idempotent if already tracked).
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
        map.entry((owner_id.to_owned(), installation_id.to_owned()))
            .or_insert_with(|| InstallationBarrier {
                active_generation,
                fenced_generations: BTreeSet::new(),
                open_views: BTreeSet::new(),
                preparing: None,
            });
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
        if let Some(prep) = &state.preparing {
            return Ok(OpenGate::Held {
                handoff_id: prep.handoff_id.clone(),
                waiter: prep.open_waiters.clone(),
            });
        }
        Ok(OpenGate::Allowed {
            generation: state.active_generation,
        })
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
        if state.preparing.is_some() {
            return Err(HandoffError::Conflict(REASON_APP_UPDATE_PREPARING.into()));
        }
        state.open_views.insert(view_id.to_owned());
        Ok(state.active_generation)
    }

    /// Removes a closed view from the active view set.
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
        let mut map = self
            .installations
            .lock()
            .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
        let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned())) else {
            return Err(HandoffError::NotFound("installation not registered".into()));
        };
        if state.preparing.is_some() {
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
        state.preparing = Some(PreparingState {
            handoff_id: handoff_id.clone(),
            from_generation,
            next_generation,
            deadline_ms,
            participants: participants.clone(),
            ready_views: BTreeMap::new(),
            prepare_saves_open,
            open_waiters: Arc::new(Notify::new()),
        });
        Ok(PrepareUpdateNotice {
            handoff_id,
            from_generation,
            next_generation,
            deadline_ms,
            participants: participants.into_iter().collect(),
        })
    }

    /// Dedupe-lookup-first mutation admission transaction.
    ///
    /// Always checks the generation-scoped receipt table BEFORE applying any `PreparingUpdate`
    /// or `APP_VIEW_STALE` fence so an already-admitted/committed call whose reply was lost
    /// returns its true receipt verbatim instead of being overwritten by a refusal.
    pub fn admit_mutation(
        &self,
        request: &MutationAdmissionRequest,
        now_ms: u64,
    ) -> Result<AdmissionDecision, HandoffError> {
        let refuse_reason = {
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

            if state.fenced_generations.contains(&request.key.generation)
                || request.key.generation != state.active_generation
            {
                Some(REASON_APP_VIEW_STALE)
            } else if let Some(prep) = &state.preparing {
                if !request.prepare_save {
                    Some(REASON_APP_UPDATE_PREPARING)
                } else if !prep.prepare_saves_open || !prep.participants.contains(&request.view_id)
                {
                    Some(REASON_APP_UPDATE_PREPARING)
                } else {
                    if request.expected_state_revision.is_none() && request.draft_ref.is_none() {
                        return Err(HandoffError::InvalidRequest(
                            "prepare_save must carry expected_state_revision or a pinned draft_ref"
                                .into(),
                        ));
                    }
                    None
                }
            } else {
                None
            }
        };

        match self.store.admit_or_dedupe_operation(
            &request.key,
            &request.method,
            &request.input_digest,
            request.prepare_save,
            refuse_reason,
            now_ms,
        )? {
            ReceiptAdmission::Existing(receipt) => Ok(AdmissionDecision::Deduplicated(receipt)),
            ReceiptAdmission::Admitted(receipt) => match &receipt.state {
                OperationState::NotAdmitted { reason } => {
                    Ok(AdmissionDecision::RefusedNotAdmitted {
                        reason: reason.clone(),
                        receipt,
                    })
                }
                _ => Ok(AdmissionDecision::Admitted(receipt)),
            },
        }
    }

    /// Settles a previously admitted `Pending` operation to a terminal outcome.
    pub fn settle_mutation(
        &self,
        key: &OperationKey,
        state: OperationState,
        now_ms: u64,
    ) -> Result<OperationReceipt, HandoffError> {
        self.store.settle_operation(key, state, now_ms)
    }

    /// Queries an operation receipt (`GetAppViewOperation`), returning retained receipts
    /// across generation swaps and aborts.
    pub fn get_operation(
        &self,
        key: &OperationKey,
    ) -> Result<Option<OperationReceipt>, HandoffError> {
        self.store.get_operation(key)
    }

    /// Phase 2: records a participant view's `prepareReady` completion. Once every
    /// snapshotted participant has acknowledged, closes prepare-save admission too.
    pub fn mark_prepare_ready(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        view_id: &str,
        draft_ref: Option<DraftRef>,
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
        Ok(PrepareReadyResult {
            handoff_id: prep.handoff_id.clone(),
            remaining_views,
            prepare_saves_closed: !prep.prepare_saves_open,
        })
    }

    /// Phase 3: verifies both ordinary and prepare-save admission are closed AND zero
    /// unsettled (`Pending`) operations remain for `from_generation`.
    pub fn check_quiescence_ready(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<bool, HandoffError> {
        let from_generation = {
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
            if prep.prepare_saves_open {
                return Ok(false);
            }
            prep.from_generation
        };
        Ok(self
            .store
            .pending_count(owner_id, installation_id, from_generation)?
            == 0)
    }

    /// Commits the generation swap after quiescence/migration succeeds, permanently fencing
    /// `from_generation` and waking all held `ClientAppView::Open` waiters.
    pub fn commit_update(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<CommitOutcome, HandoffError> {
        if !self.check_quiescence_ready(owner_id, installation_id, handoff_id)? {
            return Err(HandoffError::Conflict(
                "cannot commit update before all participants are ready and pending writes drain"
                    .into(),
            ));
        }
        let (outcome, waiters) = {
            let mut map = self
                .installations
                .lock()
                .map_err(|_| HandoffError::Storage("coordinator lock poisoned".into()))?;
            let Some(state) = map.get_mut(&(owner_id.to_owned(), installation_id.to_owned()))
            else {
                return Err(HandoffError::NotFound("installation not registered".into()));
            };
            let prep = state
                .preparing
                .take()
                .ok_or_else(|| HandoffError::Conflict("no update preparation is active".into()))?;
            state.fenced_generations.insert(prep.from_generation);
            state.active_generation = prep.next_generation;
            state.open_views.clear();
            (
                CommitOutcome {
                    handoff_id: prep.handoff_id,
                    from_generation: prep.from_generation,
                    active_generation: prep.next_generation,
                },
                prep.open_waiters,
            )
        };
        waiters.notify_waiters();
        Ok(outcome)
    }

    /// Aborts or holds an update, immediately exiting `PreparingUpdate` and restoring
    /// BOTH `ClientAppView::Open` admission AND ordinary mutation admission on the still-active
    /// generation while keeping persisted `NotAdmitted` receipts intact (>= 24h).
    pub fn abort_update(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        reason: impl Into<String>,
    ) -> Result<AbortOutcome, HandoffError> {
        let (outcome, waiters) = {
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
            (
                AbortOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    reason: reason.into(),
                },
                prep.open_waiters,
            )
        };
        waiters.notify_waiters();
        Ok(outcome)
    }

    /// Enforces the 5 s `beforeUpdate` deadline: if any snapshotted participant has not
    /// completed `prepareReady` by `deadline_ms`, aborts preparation and immediately restores
    /// both `Open` and ordinary mutation admission (same rule for release updates & dev pushes).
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
            (
                PrepareTimeoutOutcome {
                    handoff_id: prep.handoff_id,
                    restored_generation: state.active_generation,
                    timed_out_views: missing,
                },
                prep.open_waiters,
            )
        };
        timed_out.1.notify_waiters();
        Ok(Some(timed_out.0))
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
