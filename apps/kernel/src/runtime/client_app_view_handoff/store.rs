//! Migration-exempt durable SQLite store for ClientAppView operation receipts,
//! content-addressed immutable handoff drafts, and durable handoff checkpoints
//! (Stage 1 Plan Section 4.3.2).
//!
//! Kept outside App-managed SQLite state so schema-changing migrations can never
//! mutate or drop retained operation receipts (>= 24h), pinned handoff drafts,
//! or write-ahead checkpoints.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    DraftRef, HandoffCheckpoint, HandoffError, OperationKey, OperationReceipt, OperationState,
    MAX_DRAFT_CHUNK_BYTES, MAX_HOST_DRAFT_BYTES, RECEIPT_RETENTION_MS,
};

/// TTL for abandoned in-progress chunked draft uploads before automatic reclamation.
pub const UPLOAD_TTL_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptAdmission {
    /// Unseen operation admitted as `Pending`.
    Admitted(OperationReceipt),
    /// Existing receipt returned verbatim without overwriting its outcome.
    Existing(OperationReceipt),
}

#[derive(Debug, Clone)]
struct PendingUpload {
    owner_id: String,
    installation_id: String,
    handoff_id: String,
    entity_id: String,
    base_revision: String,
    expected_total_bytes: usize,
    expected_sha256: String,
    created_ms: u64,
    buffer: Vec<u8>,
}

/// Durable, migration-exempt SQLite store for view operation receipts, pinned
/// immutable handoff draft payloads, and durable write-ahead checkpoints.
#[derive(Clone)]
pub struct HandoffStore {
    conn: Arc<Mutex<Connection>>,
    uploads: Arc<Mutex<BTreeMap<String, PendingUpload>>>,
}

impl HandoffStore {
    /// Opens or creates the dedicated migration-exempt SQLite database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, HandoffError> {
        let conn = Connection::open(path).map_err(|err| HandoffError::Storage(err.to_string()))?;
        Self::init(conn)
    }

    /// Opens an in-memory SQLite store (for unit tests).
    pub fn open_in_memory() -> Result<Self, HandoffError> {
        let conn =
            Connection::open_in_memory().map_err(|err| HandoffError::Storage(err.to_string()))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, HandoffError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS app_view_operation_receipts (
                 owner_id TEXT NOT NULL,
                 scope_id TEXT NOT NULL,
                 installation_id TEXT NOT NULL,
                 generation INTEGER NOT NULL,
                 operation_id TEXT NOT NULL,
                 method TEXT NOT NULL,
                 input_digest TEXT NOT NULL,
                 prepare_save INTEGER NOT NULL CHECK(prepare_save IN (0, 1)),
                 state_json TEXT NOT NULL,
                 created_ms INTEGER NOT NULL,
                 updated_ms INTEGER NOT NULL,
                 retain_until_ms INTEGER NOT NULL,
                 PRIMARY KEY (owner_id, scope_id, installation_id, generation, operation_id)
             );
             CREATE INDEX IF NOT EXISTS app_view_receipts_pending_idx
                 ON app_view_operation_receipts (owner_id, installation_id, generation);
             CREATE TABLE IF NOT EXISTS app_view_handoff_drafts (
                 ref_id TEXT PRIMARY KEY,
                 owner_id TEXT NOT NULL,
                 installation_id TEXT NOT NULL,
                 handoff_id TEXT NOT NULL,
                 entity_id TEXT NOT NULL,
                 base_revision TEXT NOT NULL,
                 total_bytes INTEGER NOT NULL,
                 sha256 TEXT NOT NULL,
                 payload BLOB NOT NULL,
                 pinned INTEGER NOT NULL CHECK(pinned IN (0, 1)),
                 created_ms INTEGER NOT NULL,
                 unpinned_ms INTEGER
             );
             CREATE INDEX IF NOT EXISTS app_view_handoff_drafts_owner_idx
                 ON app_view_handoff_drafts (owner_id, installation_id, pinned);
             CREATE TABLE IF NOT EXISTS app_view_handoff_checkpoints (
                 owner_id TEXT NOT NULL,
                 installation_id TEXT NOT NULL,
                 handoff_id TEXT NOT NULL,
                 checkpoint_json TEXT NOT NULL,
                 updated_ms INTEGER NOT NULL,
                 PRIMARY KEY (owner_id, installation_id, handoff_id)
             );",
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;
        // Any `Pending` receipt persisted by an earlier kernel process belongs to a
        // worker/request that no longer exists after crash or restart. Settle it to an
        // ambiguous manual-recovery outcome so it never permanently blocks future updates.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64);
        let recovered_json = serde_json::to_string(&OperationState::UpdatePreempted {
            reason: "KERNEL_RESTART_AMBIGUOUS".into(),
            effect_none: false,
        })
        .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let retain_until = now_ms.saturating_add(RECEIPT_RETENTION_MS);
        conn.execute(
            "UPDATE app_view_operation_receipts
             SET state_json = ?1,
                 updated_ms = CASE WHEN updated_ms > ?2 THEN updated_ms ELSE ?2 END,
                 retain_until_ms = CASE WHEN retain_until_ms > ?3 THEN retain_until_ms ELSE ?3 END
             WHERE state_json = '{\"kind\":\"pending\"}'",
            params![recovered_json, now_ms as i64, retain_until as i64],
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            uploads: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Single atomic dedupe-lookup-first transaction for `CallAppView` mutation admission.
    ///
    /// 1. Looks up `(owner, scope, installation, generation, operation_id)` first.
    /// 2. If found: verifies `(method, input_digest)` match (`HandoffError::Conflict` on mismatch)
    ///    and returns `ReceiptAdmission::Existing` without overwriting it.
    /// 3. If unseen: runs optional `validate_unseen` check (e.g. verifying a pinned `draft_ref`
    ///    for a `prepare_save`), then inserts either `Pending` (when `refuse_reason` is `None`)
    ///    or a durable `NotAdmitted { reason }` receipt retained for >= 24h.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit SQLite transaction inputs for dedupe-lookup-first mutation admission"
    )]
    pub fn admit_or_dedupe_operation_checked<F>(
        &self,
        key: &OperationKey,
        method: &str,
        input_digest: &str,
        prepare_save: bool,
        refuse_reason: Option<&str>,
        now_ms: u64,
        validate_unseen: F,
    ) -> Result<ReceiptAdmission, HandoffError>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<(), HandoffError>,
    {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| HandoffError::Storage(err.to_string()))?;

        if let Some(existing) = load_receipt_tx(&tx, key)? {
            if existing.method != method || existing.input_digest != input_digest {
                return Err(HandoffError::Conflict(
                    "operation_id already bound to a different method or input digest".into(),
                ));
            }
            tx.commit()
                .map_err(|err| HandoffError::Storage(err.to_string()))?;
            return Ok(ReceiptAdmission::Existing(existing));
        }

        if refuse_reason.is_none() {
            validate_unseen(&tx)?;
        }

        let state = match refuse_reason {
            Some(reason) => OperationState::NotAdmitted {
                reason: reason.to_owned(),
            },
            None => OperationState::Pending,
        };
        let state_json =
            serde_json::to_string(&state).map_err(|err| HandoffError::Storage(err.to_string()))?;
        let retain_until_ms = now_ms.saturating_add(RECEIPT_RETENTION_MS);
        tx.execute(
            "INSERT INTO app_view_operation_receipts (
                 owner_id, scope_id, installation_id, generation, operation_id,
                 method, input_digest, prepare_save, state_json,
                 created_ms, updated_ms, retain_until_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            params![
                key.owner_id,
                key.scope_id,
                key.installation_id,
                key.generation as i64,
                key.operation_id,
                method,
                input_digest,
                i64::from(prepare_save),
                state_json,
                now_ms as i64,
                retain_until_ms as i64,
            ],
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;

        let receipt = OperationReceipt {
            key: key.clone(),
            method: method.to_owned(),
            input_digest: input_digest.to_owned(),
            prepare_save,
            state,
            created_ms: now_ms,
            updated_ms: now_ms,
            retain_until_ms,
        };
        tx.commit()
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(ReceiptAdmission::Admitted(receipt))
    }

    /// Convenience wrapper without an extra unseen-operation validation hook.
    pub fn admit_or_dedupe_operation(
        &self,
        key: &OperationKey,
        method: &str,
        input_digest: &str,
        prepare_save: bool,
        refuse_reason: Option<&str>,
        now_ms: u64,
    ) -> Result<ReceiptAdmission, HandoffError> {
        self.admit_or_dedupe_operation_checked(
            key,
            method,
            input_digest,
            prepare_save,
            refuse_reason,
            now_ms,
            |_| Ok(()),
        )
    }

    /// Verifies inside an active SQLite transaction that `draft_ref` is currently pinned,
    /// matches `(owner_id, installation_id, handoff_id)`, and passes `(total_bytes, sha256)`.
    pub(crate) fn verify_pinned_draft_in_tx(
        tx: &rusqlite::Transaction<'_>,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        draft_ref: &DraftRef,
    ) -> Result<(), HandoffError> {
        let row = tx
            .query_row(
                "SELECT handoff_id, entity_id, base_revision, total_bytes, sha256, payload, pinned
                 FROM app_view_handoff_drafts
                 WHERE ref_id = ?1 AND owner_id = ?2 AND installation_id = ?3",
                params![draft_ref.ref_id, owner_id, installation_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? as usize,
                        row.get::<_, String>(4)?,
                        row.get::<_, Vec<u8>>(5)?,
                        row.get::<_, i64>(6)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(|err| HandoffError::Storage(err.to_string()))?;

        let Some((
            stored_handoff_id,
            entity_id,
            base_revision,
            total_bytes,
            sha256,
            payload,
            pinned,
        )) = row
        else {
            return Err(HandoffError::NotFound("handoff draft ref not found".into()));
        };
        if !pinned {
            return Err(HandoffError::Conflict(
                "handoff draft ref is not pinned".into(),
            ));
        }
        if stored_handoff_id != handoff_id
            || entity_id != draft_ref.entity_id
            || base_revision != draft_ref.base_revision
            || total_bytes != draft_ref.total_bytes
            || sha256 != draft_ref.sha256
            || payload.len() != total_bytes
            || sha256_hex(&payload) != sha256
        {
            return Err(HandoffError::IntegrityMismatch(
                "handoff draft_ref failed handoff or integrity validation".into(),
            ));
        }
        Ok(())
    }

    /// Transitions a `Pending` receipt to a terminal state (`Committed`, `TerminalOutcome`,
    /// or `UpdatePreempted`). Refuses overwriting an already terminal receipt.
    pub fn settle_operation(
        &self,
        key: &OperationKey,
        next_state: OperationState,
        now_ms: u64,
    ) -> Result<OperationReceipt, HandoffError> {
        if matches!(next_state, OperationState::Pending) {
            return Err(HandoffError::InvalidRequest(
                "cannot settle an operation back to Pending".into(),
            ));
        }
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let Some(mut receipt) = load_receipt_tx(&tx, key)? else {
            return Err(HandoffError::NotFound("operation receipt not found".into()));
        };
        if !matches!(receipt.state, OperationState::Pending) {
            return Err(HandoffError::Conflict(
                "operation receipt is already terminal".into(),
            ));
        }
        let state_json = serde_json::to_string(&next_state)
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let retain_until_ms = receipt
            .retain_until_ms
            .max(now_ms.saturating_add(RECEIPT_RETENTION_MS));
        tx.execute(
            "UPDATE app_view_operation_receipts
             SET state_json = ?1, updated_ms = ?2, retain_until_ms = ?3
             WHERE owner_id = ?4 AND scope_id = ?5 AND installation_id = ?6
               AND generation = ?7 AND operation_id = ?8",
            params![
                state_json,
                now_ms as i64,
                retain_until_ms as i64,
                key.owner_id,
                key.scope_id,
                key.installation_id,
                key.generation as i64,
                key.operation_id,
            ],
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;
        tx.commit()
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        receipt.state = next_state;
        receipt.updated_ms = now_ms;
        receipt.retain_until_ms = retain_until_ms;
        Ok(receipt)
    }

    /// Reads an operation receipt for `GetAppViewOperation` (retaining across generations).
    pub fn get_operation(
        &self,
        key: &OperationKey,
    ) -> Result<Option<OperationReceipt>, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        load_receipt_conn(&conn, key)
    }

    /// Counts still-`Pending` receipts for `(owner_id, installation_id, generation)`.
    pub fn pending_count(
        &self,
        owner_id: &str,
        installation_id: &str,
        generation: u64,
    ) -> Result<usize, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let mut stmt = conn
            .prepare(
                "SELECT state_json FROM app_view_operation_receipts
                 WHERE owner_id = ?1 AND installation_id = ?2 AND generation = ?3",
            )
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let rows = stmt
            .query_map(
                params![owner_id, installation_id, generation as i64],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let mut count = 0usize;
        for row in rows {
            let state_json = row.map_err(|err| HandoffError::Storage(err.to_string()))?;
            let state: OperationState = serde_json::from_str(&state_json)
                .map_err(|err| HandoffError::Storage(err.to_string()))?;
            if matches!(state, OperationState::Pending) {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Purges only expired terminal receipts past their >= 24h `retain_until_ms` window.
    pub fn purge_expired_receipts(&self, now_ms: u64) -> Result<usize, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let deleted = conn
            .execute(
                "DELETE FROM app_view_operation_receipts
                 WHERE retain_until_ms <= ?1
                   AND state_json != '{\"kind\":\"pending\"}'",
                params![now_ms as i64],
            )
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(deleted)
    }

    /// Durably persists a `HandoffCheckpoint` (including write-ahead `possibly_sent` or
    /// committed replacement `base_draft` + `checkpoint_seq`) to SQLite (`synchronous = FULL`).
    pub fn save_checkpoint(
        &self,
        checkpoint: &HandoffCheckpoint,
        now_ms: u64,
    ) -> Result<(), HandoffError> {
        let json = serde_json::to_string(checkpoint)
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        conn.execute(
            "INSERT INTO app_view_handoff_checkpoints (
                 owner_id, installation_id, handoff_id, checkpoint_json, updated_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(owner_id, installation_id, handoff_id)
             DO UPDATE SET checkpoint_json = excluded.checkpoint_json,
                           updated_ms = excluded.updated_ms",
            params![
                checkpoint.owner_id,
                checkpoint.installation_id,
                checkpoint.handoff_id,
                json,
                now_ms as i64,
            ],
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(())
    }

    /// Loads a persisted `HandoffCheckpoint` across restarts/crashes.
    pub fn load_checkpoint(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<Option<HandoffCheckpoint>, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let raw = conn
            .query_row(
                "SELECT checkpoint_json FROM app_view_handoff_checkpoints
                 WHERE owner_id = ?1 AND installation_id = ?2 AND handoff_id = ?3",
                params![owner_id, installation_id, handoff_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let cp: HandoffCheckpoint =
            serde_json::from_str(&raw).map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(Some(cp))
    }

    /// Begins a chunked upload (`<= 192 KiB` per chunk, up to `2 MiB` total) for a
    /// content-addressed, migration-exempt immutable handoff draft, reclaiming any
    /// abandoned uploads older than `UPLOAD_TTL_MS`.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_draft_upload(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
        entity_id: &str,
        base_revision: &str,
        total_bytes: usize,
        expected_sha256: &str,
        now_ms: u64,
    ) -> Result<String, HandoffError> {
        if owner_id.is_empty()
            || installation_id.is_empty()
            || handoff_id.is_empty()
            || entity_id.is_empty()
            || base_revision.is_empty()
        {
            return Err(HandoffError::InvalidRequest(
                "draft metadata fields must be non-empty".into(),
            ));
        }
        if total_bytes == 0 || total_bytes > MAX_HOST_DRAFT_BYTES {
            return Err(HandoffError::LimitExceeded(format!(
                "draft total_bytes ({total_bytes}) exceeds 1..={MAX_HOST_DRAFT_BYTES} bound"
            )));
        }
        if expected_sha256.len() != 64
            || !expected_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(HandoffError::InvalidRequest(
                "expected_sha256 must be 64 lowercase hex characters".into(),
            ));
        }
        let upload_id = format!("draft-upload-{:032x}", rand::random::<u128>());
        let mut uploads = self
            .uploads
            .lock()
            .map_err(|_| HandoffError::Storage("draft upload lock poisoned".into()))?;
        // Reclaim abandoned uploads past TTL so interrupted clients cannot exhaust slots.
        uploads.retain(|_, pending| now_ms.saturating_sub(pending.created_ms) < UPLOAD_TTL_MS);
        if uploads.len() >= 128 {
            return Err(HandoffError::LimitExceeded(
                "too many concurrent handoff draft uploads".into(),
            ));
        }
        uploads.insert(
            upload_id.clone(),
            PendingUpload {
                owner_id: owner_id.to_owned(),
                installation_id: installation_id.to_owned(),
                handoff_id: handoff_id.to_owned(),
                entity_id: entity_id.to_owned(),
                base_revision: base_revision.to_owned(),
                expected_total_bytes: total_bytes,
                expected_sha256: expected_sha256.to_owned(),
                created_ms: now_ms,
                buffer: Vec::with_capacity(total_bytes.min(MAX_DRAFT_CHUNK_BYTES)),
            },
        );
        Ok(upload_id)
    }

    /// Releases all abandoned in-progress uploads associated with a completed/aborted handoff.
    pub fn cleanup_handoff_uploads(
        &self,
        owner_id: &str,
        installation_id: &str,
        handoff_id: &str,
    ) -> Result<usize, HandoffError> {
        let mut uploads = self
            .uploads
            .lock()
            .map_err(|_| HandoffError::Storage("draft upload lock poisoned".into()))?;
        let before = uploads.len();
        uploads.retain(|_, pending| {
            !(pending.owner_id == owner_id
                && pending.installation_id == installation_id
                && pending.handoff_id == handoff_id)
        });
        Ok(before.saturating_sub(uploads.len()))
    }

    /// Returns the number of currently active in-progress upload slots.
    pub fn active_upload_count(&self) -> Result<usize, HandoffError> {
        let uploads = self
            .uploads
            .lock()
            .map_err(|_| HandoffError::Storage("draft upload lock poisoned".into()))?;
        Ok(uploads.len())
    }

    /// Appends one bounded chunk (`<= 192 KiB`) to a staged draft upload.
    pub fn append_draft_chunk(
        &self,
        upload_id: &str,
        owner_id: &str,
        chunk: &[u8],
    ) -> Result<usize, HandoffError> {
        if chunk.is_empty() || chunk.len() > MAX_DRAFT_CHUNK_BYTES {
            return Err(HandoffError::LimitExceeded(format!(
                "draft chunk size ({}) must be in 1..={MAX_DRAFT_CHUNK_BYTES}",
                chunk.len()
            )));
        }
        let mut uploads = self
            .uploads
            .lock()
            .map_err(|_| HandoffError::Storage("draft upload lock poisoned".into()))?;
        let Some(upload) = uploads.get_mut(upload_id) else {
            return Err(HandoffError::NotFound("draft upload not found".into()));
        };
        if upload.owner_id != owner_id {
            return Err(HandoffError::NotFound("draft upload not found".into()));
        }
        let next_len = upload.buffer.len().saturating_add(chunk.len());
        if next_len > upload.expected_total_bytes || next_len > MAX_HOST_DRAFT_BYTES {
            return Err(HandoffError::LimitExceeded(
                "draft chunks exceed declared total_bytes".into(),
            ));
        }
        upload.buffer.extend_from_slice(chunk);
        Ok(upload.buffer.len())
    }

    /// Verifies exact `(total_bytes, sha256)` and commits the pinned, content-addressed,
    /// migration-exempt immutable draft to SQLite.
    pub fn finish_draft_upload(
        &self,
        upload_id: &str,
        owner_id: &str,
        now_ms: u64,
    ) -> Result<DraftRef, HandoffError> {
        let upload = {
            let mut uploads = self
                .uploads
                .lock()
                .map_err(|_| HandoffError::Storage("draft upload lock poisoned".into()))?;
            let Some(existing) = uploads.get(upload_id) else {
                return Err(HandoffError::NotFound("draft upload not found".into()));
            };
            if existing.owner_id != owner_id {
                return Err(HandoffError::NotFound("draft upload not found".into()));
            }
            uploads.remove(upload_id).expect("checked present")
        };

        if upload.buffer.len() != upload.expected_total_bytes {
            return Err(HandoffError::IntegrityMismatch(format!(
                "draft byte count mismatch: got {}, expected {}",
                upload.buffer.len(),
                upload.expected_total_bytes
            )));
        }
        let actual_sha = sha256_hex(&upload.buffer);
        if actual_sha != upload.expected_sha256 {
            return Err(HandoffError::IntegrityMismatch(
                "draft SHA-256 verification failed".into(),
            ));
        }
        let ref_id = format!(
            "draft-ref-{}-{}",
            &actual_sha[..16],
            format_args!("{:016x}", rand::random::<u64>())
        );

        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        conn.execute(
            "INSERT INTO app_view_handoff_drafts (
                 ref_id, owner_id, installation_id, handoff_id,
                 entity_id, base_revision, total_bytes, sha256, payload,
                 pinned, created_ms, unpinned_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, NULL)",
            params![
                ref_id,
                upload.owner_id,
                upload.installation_id,
                upload.handoff_id,
                upload.entity_id,
                upload.base_revision,
                upload.expected_total_bytes as i64,
                actual_sha,
                upload.buffer,
                now_ms as i64,
            ],
        )
        .map_err(|err| HandoffError::Storage(err.to_string()))?;

        Ok(DraftRef {
            ref_id,
            total_bytes: upload.expected_total_bytes,
            sha256: actual_sha,
            entity_id: upload.entity_id,
            base_revision: upload.base_revision,
        })
    }

    /// Reads and verifies a pinned immutable draft payload across any generation/migration.
    pub fn read_pinned_draft(
        &self,
        owner_id: &str,
        installation_id: &str,
        ref_id: &str,
    ) -> Result<StoredDraft, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let row = conn
            .query_row(
                "SELECT entity_id, base_revision, total_bytes, sha256, payload, pinned
                 FROM app_view_handoff_drafts
                 WHERE ref_id = ?1 AND owner_id = ?2 AND installation_id = ?3",
                params![ref_id, owner_id, installation_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? as usize,
                        row.get::<_, String>(3)?,
                        row.get::<_, Vec<u8>>(4)?,
                        row.get::<_, i64>(5)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(|err| HandoffError::Storage(err.to_string()))?;

        let Some((entity_id, base_revision, total_bytes, sha256, payload, pinned)) = row else {
            return Err(HandoffError::NotFound("handoff draft ref not found".into()));
        };
        if !pinned {
            return Err(HandoffError::Conflict(
                "handoff draft ref has already been unpinned".into(),
            ));
        }
        if payload.len() != total_bytes || sha256_hex(&payload) != sha256 {
            return Err(HandoffError::IntegrityMismatch(
                "stored handoff draft failed integrity check".into(),
            ));
        }
        Ok(StoredDraft {
            draft_ref: DraftRef {
                ref_id: ref_id.to_owned(),
                total_bytes,
                sha256,
                entity_id,
                base_revision,
            },
            payload,
        })
    }

    /// Unpins a superseded draft ref only after a newer checkpoint commits or recovery finishes.
    pub fn unpin_draft(
        &self,
        owner_id: &str,
        installation_id: &str,
        ref_id: &str,
        now_ms: u64,
    ) -> Result<bool, HandoffError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HandoffError::Storage("handoff store lock poisoned".into()))?;
        let changed = conn
            .execute(
                "UPDATE app_view_handoff_drafts
                 SET pinned = 0, unpinned_ms = ?1
                 WHERE ref_id = ?2 AND owner_id = ?3 AND installation_id = ?4 AND pinned = 1",
                params![now_ms as i64, ref_id, owner_id, installation_id],
            )
            .map_err(|err| HandoffError::Storage(err.to_string()))?;
        Ok(changed > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDraft {
    pub draft_ref: DraftRef,
    pub payload: Vec<u8>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn load_receipt_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &OperationKey,
) -> Result<Option<OperationReceipt>, HandoffError> {
    load_receipt_conn(tx, key)
}

fn load_receipt_conn(
    conn: &Connection,
    key: &OperationKey,
) -> Result<Option<OperationReceipt>, HandoffError> {
    let row = conn
        .query_row(
            "SELECT method, input_digest, prepare_save, state_json,
                    created_ms, updated_ms, retain_until_ms
             FROM app_view_operation_receipts
             WHERE owner_id = ?1 AND scope_id = ?2 AND installation_id = ?3
               AND generation = ?4 AND operation_id = ?5",
            params![
                key.owner_id,
                key.scope_id,
                key.installation_id,
                key.generation as i64,
                key.operation_id,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? != 0,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)? as u64,
                    row.get::<_, i64>(5)? as u64,
                    row.get::<_, i64>(6)? as u64,
                ))
            },
        )
        .optional()
        .map_err(|err| HandoffError::Storage(err.to_string()))?;

    let Some((
        method,
        input_digest,
        prepare_save,
        state_json,
        created_ms,
        updated_ms,
        retain_until_ms,
    )) = row
    else {
        return Ok(None);
    };
    let state: OperationState =
        serde_json::from_str(&state_json).map_err(|err| HandoffError::Storage(err.to_string()))?;
    Ok(Some(OperationReceipt {
        key: key.clone(),
        method,
        input_digest,
        prepare_save,
        state,
        created_ms,
        updated_ms,
        retain_until_ms,
    }))
}
