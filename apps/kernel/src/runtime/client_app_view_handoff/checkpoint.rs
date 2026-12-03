//! Host-paced single-input / single-step handoff checkpointing and superseding
//! `A -> B -> C` classification engine (Stage 1 Plan Section 4.3.2).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DraftRef, HandoffError, HandoffStore, OperationKey, OperationState, TerminalOutcomeStatus,
};

/// Inline or pinned content-addressed draft held in a handoff checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckpointDraft {
    Inline {
        entity_id: String,
        base_revision: String,
        payload: Vec<u8>,
        sha256: String,
    },
    PinnedRef(DraftRef),
}

impl CheckpointDraft {
    pub fn pinned_ref_id(&self) -> Option<&str> {
        match self {
            Self::PinnedRef(draft_ref) => Some(draft_ref.ref_id.as_str()),
            Self::Inline { .. } => None,
        }
    }
}

/// Write-ahead record durably persisted before handing step `k` to transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossiblySent {
    pub generation: u64,
    pub operation_id: String,
    pub method: String,
    pub input_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledStep {
    pub step: u32,
    pub method: String,
    pub input: Value,
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutcome {
    pub status: TerminalOutcomeStatus,
    pub step: u32,
    pub reason: String,
}

/// Deterministic three-part replay operation ID (`handoff:<handoff_id>:<seq>:<step>:<attempt>`).
pub fn deterministic_handoff_operation_id(
    handoff_id: &str,
    seq: u64,
    step: u32,
    attempt: u32,
) -> String {
    format!("handoff:{handoff_id}:{seq}:{step}:{attempt}")
}

/// Durable checkpoint for host-paced single-input replay across generation swaps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffCheckpoint {
    pub handoff_id: String,
    pub owner_id: String,
    pub scope_id: String,
    pub installation_id: String,
    pub base_draft: CheckpointDraft,
    /// `-1` before input `0` has completed; otherwise the highest applied input sequence.
    pub checkpoint_seq: i64,
    /// `None` for unfinished live edits carried from the fence so resumption always
    /// rebases onto `base_draft` and preserves all live local edits up to the fence.
    pub in_flight_draft_snapshot: Option<CheckpointDraft>,
    /// Atomic synchronous local phase completed for `checkpoint_seq + 1`.
    pub draft_local_step: Option<u32>,
    pub attempt: u32,
    pub possibly_sent: Option<PossiblySent>,
    pub settled_steps: Vec<SettledStep>,
    pub terminal_outcome: Option<TerminalOutcome>,
}

/// Classification of the single possible in-flight head call `(seq, k)` when
/// a superseding update (`B -> C`) or Desktop crash/relaunch occurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadClassification {
    /// Step `k` was never handed to transport (`possibly_sent == None`); resume on `C` without bumping `attempt`.
    ResumeWithoutSending,
    /// Operation on `B` is still `Pending` prior to `C`'s snapshot; hold fence while `B` drains.
    WaitForDrain,
    /// Operation on `B` committed; record `settled_steps[k]` and continue at `k + 1` on `C` without duplicating step `k`.
    RecordCommittedAndContinue { step: u32, result: Value },
    /// Operation ended in a user-terminal cancellation/denial or domain refusal; persist `terminal_outcome`, never re-prompt or execute dependent steps.
    PersistTerminalOutcomeAndSkip { outcome: TerminalOutcome },
    /// Authoritative zero-effect update interruption (`APP_UPDATE_PREPARING`, `APP_VIEW_STALE`, `not_admitted`, or `update_preempted` with `effect_none`); bump `attempt += 1` and resume on active generation.
    RetryWithNextAttempt {
        next_attempt: u32,
        next_operation_id: String,
    },
    /// Ambiguous, expired past retention, or unknown outcome; enter trusted-chrome manual recovery rather than blindly duplicating.
    ManualRecovery { reason: String },
}

impl HandoffCheckpoint {
    pub fn new(
        handoff_id: impl Into<String>,
        owner_id: impl Into<String>,
        scope_id: impl Into<String>,
        installation_id: impl Into<String>,
        base_draft: CheckpointDraft,
    ) -> Self {
        Self {
            handoff_id: handoff_id.into(),
            owner_id: owner_id.into(),
            scope_id: scope_id.into(),
            installation_id: installation_id.into(),
            base_draft,
            checkpoint_seq: -1,
            in_flight_draft_snapshot: None,
            draft_local_step: None,
            attempt: 0,
            possibly_sent: None,
            settled_steps: Vec::new(),
            terminal_outcome: None,
        }
    }

    /// Selects the single restoration draft (`in_flight_draft_snapshot ?? base_draft`).
    pub fn restore_draft(&self) -> &CheckpointDraft {
        self.in_flight_draft_snapshot
            .as_ref()
            .unwrap_or(&self.base_draft)
    }

    /// Durably writes and commits the write-ahead `possibly_sent` marker into SQLite
    /// BEFORE returning the deterministic `operation_id` for transport handoff.
    /// If the process crashes before receiving a reply, reopening SQLite recovers the
    /// exact `possibly_sent` record so `classify_in_flight_head` can reconcile it.
    pub fn record_possibly_sent_durable(
        &mut self,
        store: &HandoffStore,
        generation: u64,
        step: u32,
        method: impl Into<String>,
        input_digest: impl Into<String>,
        now_ms: u64,
    ) -> Result<String, HandoffError> {
        let next_seq = (self.checkpoint_seq + 1).max(0) as u64;
        let operation_id =
            deterministic_handoff_operation_id(&self.handoff_id, next_seq, step, self.attempt);
        let mut candidate = self.clone();
        candidate.possibly_sent = Some(PossiblySent {
            generation,
            operation_id: operation_id.clone(),
            method: method.into(),
            input_digest: input_digest.into(),
        });
        store.save_checkpoint(&candidate, now_ms)?;
        *self = candidate;
        Ok(operation_id)
    }

    /// Classifies the single possible in-flight head call `(checkpoint_seq + 1, step)` against
    /// retained durable operation receipts (Section 4.3.2 step 5).
    pub fn classify_in_flight_head(
        &self,
        store: &HandoffStore,
        step: u32,
        generation_permanently_fenced: bool,
        within_retention: bool,
    ) -> Result<HeadClassification, HandoffError> {
        let Some(possibly_sent) = &self.possibly_sent else {
            return Ok(HeadClassification::ResumeWithoutSending);
        };
        let key = OperationKey {
            owner_id: self.owner_id.clone(),
            scope_id: self.scope_id.clone(),
            installation_id: self.installation_id.clone(),
            generation: possibly_sent.generation,
            operation_id: possibly_sent.operation_id.clone(),
        };
        let receipt = store.get_operation(&key)?;
        let Some(receipt) = receipt else {
            if generation_permanently_fenced && within_retention {
                let next_attempt = self.attempt.saturating_add(1);
                let next_seq = (self.checkpoint_seq + 1).max(0) as u64;
                return Ok(HeadClassification::RetryWithNextAttempt {
                    next_attempt,
                    next_operation_id: deterministic_handoff_operation_id(
                        &self.handoff_id,
                        next_seq,
                        step,
                        next_attempt,
                    ),
                });
            }
            return Ok(HeadClassification::ManualRecovery {
                reason: if !within_retention {
                    "operation receipt expired past retention".into()
                } else {
                    "operation outcome unknown on non-fenced generation".into()
                },
            });
        };

        if receipt.method != possibly_sent.method
            || receipt.input_digest != possibly_sent.input_digest
        {
            return Ok(HeadClassification::ManualRecovery {
                reason: "receipt method or input digest diverged from checkpoint".into(),
            });
        }

        match receipt.state {
            OperationState::Pending => Ok(HeadClassification::WaitForDrain),
            OperationState::Committed { result } => {
                Ok(HeadClassification::RecordCommittedAndContinue { step, result })
            }
            OperationState::TerminalOutcome { status, reason } => {
                Ok(HeadClassification::PersistTerminalOutcomeAndSkip {
                    outcome: TerminalOutcome {
                        status,
                        step,
                        reason,
                    },
                })
            }
            OperationState::NotAdmitted { .. }
            | OperationState::UpdatePreempted {
                effect_none: true, ..
            } => {
                let next_attempt = self.attempt.saturating_add(1);
                let next_seq = (self.checkpoint_seq + 1).max(0) as u64;
                Ok(HeadClassification::RetryWithNextAttempt {
                    next_attempt,
                    next_operation_id: deterministic_handoff_operation_id(
                        &self.handoff_id,
                        next_seq,
                        step,
                        next_attempt,
                    ),
                })
            }
            OperationState::UpdatePreempted {
                effect_none: false,
                reason,
            } => Ok(HeadClassification::ManualRecovery {
                reason: format!("preempted without authoritative effect_none: {reason}"),
            }),
        }
    }

    /// Applies a `HeadClassification` update and durably persists the updated checkpoint.
    pub fn apply_classification_durable(
        &mut self,
        store: &HandoffStore,
        classification: &HeadClassification,
        step: u32,
        method: &str,
        input: Value,
        now_ms: u64,
    ) -> Result<(), HandoffError> {
        let mut candidate = self.clone();
        match classification {
            HeadClassification::RecordCommittedAndContinue { result, .. } => {
                if !candidate.settled_steps.iter().any(|s| s.step == step) {
                    candidate.settled_steps.push(SettledStep {
                        step,
                        method: method.to_owned(),
                        input,
                        result: result.clone(),
                    });
                }
                candidate.possibly_sent = None;
            }
            HeadClassification::PersistTerminalOutcomeAndSkip { outcome } => {
                candidate.terminal_outcome = Some(outcome.clone());
                candidate.possibly_sent = None;
            }
            HeadClassification::RetryWithNextAttempt { next_attempt, .. } => {
                candidate.attempt = *next_attempt;
                candidate.possibly_sent = None;
            }
            HeadClassification::ResumeWithoutSending
            | HeadClassification::WaitForDrain
            | HeadClassification::ManualRecovery { .. } => return Ok(()),
        }
        store.save_checkpoint(&candidate, now_ms)?;
        *self = candidate;
        Ok(())
    }

    /// Atomically verifies the new draft (confirming any pinned `draft_ref` is readable
    /// across generation/migration boundaries), durably persists the replacement checkpoint
    /// `(base_draft, checkpoint_seq)` to SQLite FIRST, updates in-memory state, and unpins
    /// any superseded `draft_ref` ONLY AFTER the durable checkpoint commit succeeds.
    pub fn advance_checkpoint(
        &mut self,
        store: &HandoffStore,
        verified_draft: CheckpointDraft,
        next_seq: i64,
        now_ms: u64,
    ) -> Result<(), HandoffError> {
        if next_seq != self.checkpoint_seq + 1 {
            return Err(HandoffError::Conflict(format!(
                "checkpoint_seq must advance strictly by 1 (expected {}, got {next_seq})",
                self.checkpoint_seq + 1
            )));
        }
        if let CheckpointDraft::PinnedRef(ref draft_ref) = verified_draft {
            let stored = store.read_pinned_draft(
                &self.owner_id,
                &self.installation_id,
                &draft_ref.ref_id,
            )?;
            if stored.draft_ref.sha256 != draft_ref.sha256
                || stored.draft_ref.total_bytes != draft_ref.total_bytes
            {
                return Err(HandoffError::IntegrityMismatch(
                    "pinned draft_ref metadata mismatch during advance_checkpoint".into(),
                ));
            }
        }

        let new_ref_id = verified_draft.pinned_ref_id().map(str::to_owned);
        let old_base_ref = self.base_draft.pinned_ref_id().map(str::to_owned);
        let old_in_flight_ref = self
            .in_flight_draft_snapshot
            .as_ref()
            .and_then(CheckpointDraft::pinned_ref_id)
            .map(str::to_owned);

        // Build replacement checkpoint and persist durably BEFORE releasing any old pin.
        let mut next = self.clone();
        next.base_draft = verified_draft;
        next.checkpoint_seq = next_seq;
        next.in_flight_draft_snapshot = None;
        next.draft_local_step = None;
        next.attempt = 0;
        next.possibly_sent = None;
        next.settled_steps.clear();
        next.terminal_outcome = None;

        store.save_checkpoint(&next, now_ms)?;
        *self = next;

        // Only after durable checkpoint commit, unpin any superseded draft refs.
        for old_ref in [old_base_ref, old_in_flight_ref].into_iter().flatten() {
            if new_ref_id.as_deref() != Some(old_ref.as_str()) {
                let _ =
                    store.unpin_draft(&self.owner_id, &self.installation_id, &old_ref, now_ms)?;
            }
        }
        Ok(())
    }
}
