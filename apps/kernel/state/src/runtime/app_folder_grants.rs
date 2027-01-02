// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel control-plane owner for `FILES-FOLDER-01` permanent folder grants and
//! pending `host.pick_folder` requests.
//!
//! Backed directly by `chariox_app_runtime::folder_grants::FolderGrantStore` for
//! pinned `(st_dev, st_ino, stable_identity)` directory grants, plus a durable
//! `app_folder_requests` table in the same SQLite database. Never exposes raw
//! host filesystem paths in owner summaries or wire responses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chariox_app_runtime::folder_grants::{
    open_verified_root, CreateFolderGrant, FolderAccessMode, FolderGrantError, FolderGrantRecord,
    FolderGrantStatus, FolderGrantStore, PinnedRootDir,
};
use chariox_app_runtime::harnesses::{HarnessError, HarnessSupervisor};
use rusqlite::{params, Connection, OptionalExtension};

use crate::local::{
    AppFolderAccessMode, AppFolderGrantRequestSummary, AppFolderGrantStatus, AppFolderGrantSummary,
    AppRequestErrorCode,
};

const MAX_REQUEST_REASON_BYTES: usize = 512;
const MAX_PENDING_REQUESTS_PER_INSTALLATION: i64 = 16;
const MAX_CAPABILITY_CACHE_ENTRIES: usize = 256;
const STARTUP_ENROLL_LOCK_WAIT: Duration = Duration::from_millis(250);
const RETRY_ENROLL_LOCK_WAIT: Duration = Duration::from_millis(50);

pub const FOLDER_GRANTS_CLOSED_NOTICE: &str = "App folder access is closed because its saved data could not be read. Restore or unlock it, and access will return automatically.";

#[derive(Debug, Clone)]
pub struct PendingFolderRequestRecord {
    pub owner_id: String,
    pub installation_id: String,
    pub operation_id: String,
    pub reason: String,
    pub requested_mode: AppFolderAccessMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRequestStatusRecord {
    pub operation_id: String,
    pub state: String,
    pub grant_id: Option<String>,
    pub requested_mode: AppFolderAccessMode,
    pub requested_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FolderGrantActionError {
    pub code: AppRequestErrorCode,
    pub message: String,
}

struct Inner {
    db_path: PathBuf,
    store: Option<FolderGrantStore>,
    requests_conn: Option<Connection>,
    harness_supervisor: Option<Arc<HarnessSupervisor>>,
    memory_staging_dir: Option<PathBuf>,
    pending_enrollments: Vec<(String, String)>,
    #[cfg(any(test, feature = "test-support"))]
    fail_revoke: bool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(dir) = self.memory_staging_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

type UserFolderCapabilityCache = HashMap<(String, String), (String, bool)>;

/// RAII guard that pauses background folder-grant revocation while owner enrollment
/// moves App installations and folder grants to the new owner.
pub struct FolderRevocationEnrollmentGuard(Arc<AtomicUsize>);

impl Drop for FolderRevocationEnrollmentGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct AppFolderGrantsControl {
    inner: Arc<Mutex<Inner>>,
    /// Bounded cache of verified `externalFiles.contains(UserFolder)` keyed by
    /// `(owner_id, installation_id) -> (package_digest, has_user_folder)`.
    capability_cache: Arc<Mutex<UserFolderCapabilityCache>>,
    enrolling_owners: Arc<AtomicUsize>,
    has_pending_enrollment: Arc<AtomicBool>,
    store_unreadable: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    capability_verify_count: Arc<AtomicUsize>,
}

impl AppFolderGrantsControl {
    pub fn new(db_path: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                db_path,
                store: None,
                requests_conn: None,
                harness_supervisor: None,
                memory_staging_dir: None,
                pending_enrollments: Vec::new(),
                #[cfg(any(test, feature = "test-support"))]
                fail_revoke: false,
            })),
            capability_cache: Arc::new(Mutex::new(HashMap::new())),
            enrolling_owners: Arc::new(AtomicUsize::new(0)),
            has_pending_enrollment: Arc::new(AtomicBool::new(false)),
            store_unreadable: Arc::new(AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            capability_verify_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn pause_revocation_for_enrollment(&self) -> FolderRevocationEnrollmentGuard {
        self.enrolling_owners.fetch_add(1, Ordering::SeqCst);
        FolderRevocationEnrollmentGuard(Arc::clone(&self.enrolling_owners))
    }

    pub fn is_enrollment_in_progress(&self) -> bool {
        self.enrolling_owners.load(Ordering::SeqCst) > 0
            || self.has_pending_enrollment.load(Ordering::Acquire)
    }

    pub fn has_pending_enrollment(&self) -> bool {
        self.has_pending_enrollment.load(Ordering::Acquire)
    }

    pub fn needs_recovery(&self) -> bool {
        self.has_pending_enrollment.load(Ordering::Acquire)
            || self.store_unreadable.load(Ordering::Acquire)
    }

    /// Plain user-facing notice when folder access is held closed for `owner`
    /// (no paths, no internal names). Clears automatically once recovery succeeds.
    pub fn blocked_notice_for(&self, owner: &str) -> Option<String> {
        if self.store_unreadable.load(Ordering::Acquire) {
            return Some(FOLDER_GRANTS_CLOSED_NOTICE.to_owned());
        }
        if self.has_pending_enrollment.load(Ordering::Acquire) {
            if let Ok(inner) = self.inner.lock() {
                if inner
                    .pending_enrollments
                    .iter()
                    .any(|(_, new)| new == owner)
                {
                    return Some(FOLDER_GRANTS_CLOSED_NOTICE.to_owned());
                }
            }
        }
        None
    }

    /// Retries any deferred folder-grant owner enrollments or previously unreadable
    /// store opens without blocking callers.
    pub fn retry_pending_enrollments(&self) {
        let pending = self.has_pending_enrollment.load(Ordering::Acquire);
        let unreadable = self.store_unreadable.load(Ordering::Acquire);
        if !pending && !unreadable {
            return;
        }
        if let Ok(mut inner) = self.inner.lock() {
            if pending {
                let _ = Self::try_drain_pending_enrollments(
                    &mut inner,
                    &self.has_pending_enrollment,
                    &self.store_unreadable,
                    &self.capability_cache,
                    RETRY_ENROLL_LOCK_WAIT,
                );
            } else {
                let _ = Self::open_store_raw(&mut inner, &self.store_unreadable);
            }
        }
    }

    pub fn cached_user_folder_capability(
        &self,
        owner_id: &str,
        installation_id: &str,
        package_digest: &str,
    ) -> Option<bool> {
        let cache = self.capability_cache.lock().ok()?;
        cache
            .get(&(owner_id.to_owned(), installation_id.to_owned()))
            .filter(|(cached_digest, _)| cached_digest == package_digest)
            .map(|(_, has_user_folder)| *has_user_folder)
    }

    pub fn cache_user_folder_capability(
        &self,
        owner_id: &str,
        installation_id: &str,
        package_digest: String,
        has_user_folder: bool,
    ) {
        if let Ok(mut cache) = self.capability_cache.lock() {
            let key = (owner_id.to_owned(), installation_id.to_owned());
            if !cache.contains_key(&key) && cache.len() >= MAX_CAPABILITY_CACHE_ENTRIES {
                cache.clear();
            }
            cache.insert(key, (package_digest, has_user_folder));
        }
    }

    pub fn clear_cached_user_folder_capability(&self, owner_id: &str, installation_id: &str) {
        if let Ok(mut cache) = self.capability_cache.lock() {
            cache.remove(&(owner_id.to_owned(), installation_id.to_owned()));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_capability_verify_for_tests(&self) {
        self.capability_verify_count.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn capability_verify_count_for_tests(&self) -> usize {
        self.capability_verify_count.load(Ordering::Relaxed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_fail_revoke_for_tests(&self, fail: bool) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.fail_revoke = fail;
        }
    }

    fn open_store_raw(
        inner: &mut Inner,
        store_unreadable: &AtomicBool,
    ) -> Result<(), AppRequestErrorCode> {
        if inner.store.is_some()
            && inner.requests_conn.is_some()
            && inner.harness_supervisor.is_some()
        {
            store_unreadable.store(false, Ordering::Release);
            return Ok(());
        }
        let use_memory = is_memory_db_path(&inner.db_path);
        let existed_before = !use_memory && path_exists_or_unreadable(&inner.db_path);
        let result = (|| -> Result<
            (
                FolderGrantStore,
                Connection,
                Arc<HarnessSupervisor>,
                Option<PathBuf>,
            ),
            AppRequestErrorCode,
        > {
            let (store, conn, staging_root, memory_staging_dir) = if use_memory {
                let store = FolderGrantStore::open_in_memory()
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                let conn = Connection::open_in_memory()
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                let staging = std::env::temp_dir().join(format!(
                    "chariox-harness-staging-{}-{:016x}",
                    std::process::id(),
                    rand::random::<u64>()
                ));
                (store, conn, staging.clone(), Some(staging))
            } else {
                validate_existing_sqlite_file(&inner.db_path)
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                if let Some(parent) = inner.db_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let store = FolderGrantStore::open(&inner.db_path)
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                let conn = Connection::open(&inner.db_path)
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                let _ = conn.execute_batch(
                    "PRAGMA journal_mode = WAL;
                     PRAGMA synchronous = FULL;
                     PRAGMA busy_timeout = 5000;",
                );
                let staging = inner.db_path.with_extension("harness-staging");
                (store, conn, staging, None)
            };
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS app_folder_requests (
                    operation_id TEXT PRIMARY KEY,
                    owner_id TEXT NOT NULL,
                    installation_id TEXT NOT NULL,
                    reason TEXT NOT NULL,
                    requested_mode TEXT NOT NULL CHECK (requested_mode IN ('read_only', 'read_write')),
                    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'declined')),
                    grant_id TEXT,
                    requested_at_ms INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_app_folder_requests_owner_inst
                    ON app_folder_requests (owner_id, installation_id, status);",
            )
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
            let supervisor = Arc::new(
                HarnessSupervisor::new(store.clone(), staging_root)
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?,
            );
            Ok((store, conn, supervisor, memory_staging_dir))
        })();
        match result {
            Ok((store, conn, supervisor, memory_staging_dir)) => {
                inner.store = Some(store);
                inner.requests_conn = Some(conn);
                inner.harness_supervisor = Some(supervisor);
                inner.memory_staging_dir = memory_staging_dir;
                store_unreadable.store(false, Ordering::Release);
                Ok(())
            }
            Err(code) => {
                if !use_memory {
                    cleanup_empty_new_sqlite_file(&inner.db_path, existed_before);
                }
                store_unreadable.store(true, Ordering::Release);
                Err(code)
            }
        }
    }

    fn reset_handles_after_storage_error(inner: &mut Inner) {
        if let Some(supervisor) = inner.harness_supervisor.take() {
            let _ = supervisor.terminate_all();
        }
        inner.store = None;
        inner.requests_conn = None;
    }

    fn try_drain_pending_enrollments(
        inner: &mut Inner,
        has_pending: &AtomicBool,
        store_unreadable: &AtomicBool,
        capability_cache: &Mutex<UserFolderCapabilityCache>,
        max_wait: Duration,
    ) -> Result<usize, AppRequestErrorCode> {
        if inner.pending_enrollments.is_empty() {
            has_pending.store(false, Ordering::Release);
            return Ok(0);
        }
        if let Err(code) = Self::open_store_raw(inner, store_unreadable) {
            Self::reset_handles_after_storage_error(inner);
            return Err(code);
        }
        let mut total_moved = 0usize;
        while let Some((old, new)) = inner.pending_enrollments.first().cloned() {
            enum EnrollFail {
                LockBusy,
                Storage(AppRequestErrorCode),
            }
            let result = (|| -> Result<usize, EnrollFail> {
                let Inner {
                    store: Some(store),
                    requests_conn: Some(conn),
                    ..
                } = &mut *inner
                else {
                    return Err(EnrollFail::Storage(AppRequestErrorCode::StorageUnavailable));
                };
                let mut moved =
                    store
                        .enroll_owner_bounded(&old, &new, max_wait)
                        .map_err(|err| match err {
                            FolderGrantError::LockBusy => EnrollFail::LockBusy,
                            other => EnrollFail::Storage(map_folder_error(other)),
                        })?;
                let has_requests: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM app_folder_requests WHERE owner_id=?1 LIMIT 1",
                        params![&old],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| EnrollFail::Storage(AppRequestErrorCode::StorageUnavailable))?;
                if has_requests.is_some() {
                    let tx = conn
                        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                        .map_err(|_| {
                            EnrollFail::Storage(AppRequestErrorCode::StorageUnavailable)
                        })?;
                    moved += tx
                        .execute(
                            "UPDATE app_folder_requests SET owner_id=?1 WHERE owner_id=?2",
                            params![&new, &old],
                        )
                        .map_err(|_| {
                            EnrollFail::Storage(AppRequestErrorCode::StorageUnavailable)
                        })?;
                    tx.commit().map_err(|_| {
                        EnrollFail::Storage(AppRequestErrorCode::StorageUnavailable)
                    })?;
                }
                Ok(moved)
            })();
            match result {
                Ok(moved) => {
                    total_moved += moved;
                    inner.pending_enrollments.remove(0);
                    if let Ok(mut cache) = capability_cache.lock() {
                        cache.retain(|(owner_id, _), _| owner_id != &old && owner_id != &new);
                    }
                }
                Err(EnrollFail::LockBusy) => {
                    // Keep the live store and supervisor intact so running helpers stay tracked
                    // while the lock clears.
                    return Err(AppRequestErrorCode::StorageUnavailable);
                }
                Err(EnrollFail::Storage(code)) => {
                    Self::reset_handles_after_storage_error(inner);
                    store_unreadable.store(true, Ordering::Release);
                    return Err(code);
                }
            }
        }
        has_pending.store(false, Ordering::Release);
        store_unreadable.store(false, Ordering::Release);
        Ok(total_moved)
    }

    fn ensure_store_initialized(&self, inner: &mut Inner) -> Result<(), AppRequestErrorCode> {
        if !inner.pending_enrollments.is_empty() {
            Self::try_drain_pending_enrollments(
                inner,
                &self.has_pending_enrollment,
                &self.store_unreadable,
                &self.capability_cache,
                RETRY_ENROLL_LOCK_WAIT,
            )?;
        }
        Self::open_store_raw(inner, &self.store_unreadable)
    }

    /// Returns the shared brokered-harness supervisor bound to the same `FolderGrantStore`.
    pub fn harness_supervisor(&self) -> Result<Arc<HarnessSupervisor>, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        inner
            .harness_supervisor
            .clone()
            .ok_or(AppRequestErrorCode::StorageUnavailable)
    }

    /// Returns the supervisor if already initialized without opening the store.
    pub fn existing_harness_supervisor(&self) -> Option<Arc<HarnessSupervisor>> {
        self.inner.lock().ok()?.harness_supervisor.clone()
    }

    fn folder_store(&self) -> Result<FolderGrantStore, FolderGrantError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| FolderGrantError::Io(std::io::Error::other("lock poisoned")))?;
        self.ensure_store_initialized(&mut inner)
            .map_err(|_| FolderGrantError::Io(std::io::Error::other("storage unavailable")))?;
        inner
            .store
            .clone()
            .ok_or_else(|| FolderGrantError::Io(std::io::Error::other("storage unavailable")))
    }

    fn validate_grant_id(grant_id: &str) -> Result<(), FolderGrantError> {
        if grant_id.trim().is_empty()
            || grant_id.len() > 128
            || grant_id.chars().any(char::is_control)
        {
            return Err(FolderGrantError::InvalidGrant(
                "invalid folder grant identifier".into(),
            ));
        }
        Ok(())
    }

    /// Atomically writes a file through `FolderGrantStore::write_file_with_boundary_hook`,
    /// holding the store's revocation/publication fence and cumulative write quota accounting.
    /// The caller's `inside_boundary` hook runs inside the serialized publication fence right
    /// before `renameat` (for example to verify current installation generation/capability).
    pub fn write_file_checked<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        inside_boundary: F,
    ) -> Result<(), FolderGrantError>
    where
        F: FnOnce() -> Result<(), FolderGrantError>,
    {
        Self::validate_grant_id(grant_id)?;
        let store = self.folder_store()?;
        store.write_file_with_boundary_hook(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            inside_boundary,
        )
    }

    /// Removes a regular file through `FolderGrantStore::remove_file_with_boundary_hook`,
    /// holding the store's revocation/publication fence right across `unlinkat`.
    pub fn remove_file_checked<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        inside_boundary: F,
    ) -> Result<(), FolderGrantError>
    where
        F: FnOnce() -> Result<(), FolderGrantError>,
    {
        Self::validate_grant_id(grant_id)?;
        let store = self.folder_store()?;
        store.remove_file_with_boundary_hook(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            inside_boundary,
        )
    }

    /// Opens a verified pinned directory descriptor for an active folder grant owned by
    /// `(owner_id, installation_id)`. Never exposes host filesystem paths.
    pub fn open_verified_folder(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        require_write: bool,
    ) -> Result<PinnedRootDir, FolderGrantError> {
        Self::validate_grant_id(grant_id)?;
        let store = self.folder_store()?;
        let record = store.get_record(grant_id)?;
        if record.owner_id != owner_id || record.installation_id != installation_id {
            return Err(FolderGrantError::GrantNotFound);
        }
        if record.status != FolderGrantStatus::Active {
            return Err(FolderGrantError::GrantRevoked);
        }
        if require_write && record.access_mode != FolderAccessMode::ReadWrite {
            return Err(FolderGrantError::ReadOnlyGrant);
        }
        open_verified_root(&record)
    }

    /// Lists distinct `(owner_id, installation_id)` pairs holding active folder grants.
    pub fn active_grant_installations(
        &self,
        limit: usize,
    ) -> Result<Vec<(String, String)>, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let store = inner
            .store
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        store
            .active_grant_installations(limit)
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)
    }

    /// Lists pending folder-access requests across installations for the validation pump.
    pub fn pending_requests(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingFolderRequestRecord>, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        let mut stmt = conn
            .prepare(
                "SELECT owner_id, installation_id, operation_id, reason, requested_mode
                 FROM app_folder_requests
                 WHERE status='pending'
                 ORDER BY requested_at_ms ASC, operation_id ASC
                 LIMIT ?1",
            )
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                let mode_str: String = row.get(4)?;
                Ok(PendingFolderRequestRecord {
                    owner_id: row.get(0)?,
                    installation_id: row.get(1)?,
                    operation_id: row.get(2)?,
                    reason: row.get(3)?,
                    requested_mode: parse_wire_mode(&mode_str)
                        .unwrap_or(AppFolderAccessMode::ReadOnly),
                })
            })
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|_| AppRequestErrorCode::StorageUnavailable)?);
        }
        Ok(out)
    }

    /// Creates a pending folder-access request for an owned installation.
    pub fn create_pending_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: &str,
        reason: &str,
        requested_mode: AppFolderAccessMode,
        now_ms: u64,
    ) -> Result<AppFolderGrantRequestSummary, AppRequestErrorCode> {
        if operation_id.trim().is_empty()
            || operation_id.len() > 128
            || operation_id.chars().any(char::is_control)
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let reason = reason.trim();
        let reason = if reason.is_empty() {
            "App requested folder access."
        } else if reason.len() > MAX_REQUEST_REASON_BYTES || reason.chars().any(char::is_control) {
            return Err(AppRequestErrorCode::InvalidRequest);
        } else {
            reason
        };

        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;

        let open_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM app_folder_requests
                 WHERE owner_id=?1 AND installation_id=?2 AND status='pending'",
                params![owner_id, installation_id],
                |row| row.get(0),
            )
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        if open_count >= MAX_PENDING_REQUESTS_PER_INSTALLATION {
            return Err(AppRequestErrorCode::LimitExceeded);
        }

        let inserted = conn.execute(
            "INSERT INTO app_folder_requests (
                operation_id, owner_id, installation_id, reason, requested_mode,
                status, requested_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?6)",
            params![
                operation_id,
                owner_id,
                installation_id,
                reason,
                to_runtime_mode(requested_mode).as_str(),
                now_ms as i64
            ],
        );
        match inserted {
            Ok(_) => Ok(AppFolderGrantRequestSummary {
                operation_id: operation_id.to_string(),
                reason: reason.to_string(),
                requested_mode,
                requested_at_ms: now_ms,
            }),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Err(AppRequestErrorCode::Conflict)
            }
            Err(_) => Err(AppRequestErrorCode::StorageUnavailable),
        }
    }

    /// Looks up a folder-access request's current status for `(owner_id, installation_id)`.
    pub fn request_status(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: &str,
    ) -> Result<Option<FolderRequestStatusRecord>, AppRequestErrorCode> {
        if operation_id.trim().is_empty()
            || operation_id.len() > 128
            || operation_id.chars().any(char::is_control)
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        conn.query_row(
            "SELECT status, grant_id, requested_mode, requested_at_ms
             FROM app_folder_requests
             WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3",
            params![operation_id, owner_id, installation_id],
            |row| {
                let status: String = row.get(0)?;
                let grant_id: Option<String> = row.get(1)?;
                let mode_str: String = row.get(2)?;
                let requested_at_ms = row.get::<_, i64>(3)?.max(0) as u64;
                let state = match status.as_str() {
                    "approved" => "granted",
                    other => other,
                };
                Ok(FolderRequestStatusRecord {
                    operation_id: operation_id.to_string(),
                    state: state.to_string(),
                    grant_id,
                    requested_mode: parse_wire_mode(&mode_str)
                        .unwrap_or(AppFolderAccessMode::ReadOnly),
                    requested_at_ms,
                })
            },
        )
        .optional()
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)
    }

    /// Cancels a pending folder-access request from the requesting App worker.
    /// Already-resolved requests remain unchanged.
    pub fn cancel_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: &str,
        now_ms: u64,
    ) -> Result<(), AppRequestErrorCode> {
        if operation_id.trim().is_empty()
            || operation_id.len() > 128
            || operation_id.chars().any(char::is_control)
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        conn.execute(
            "UPDATE app_folder_requests SET status='declined', updated_at_ms=?4
             WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3 AND status='pending'",
            params![operation_id, owner_id, installation_id, now_ms as i64],
        )
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        Ok(())
    }

    /// Returns the current owner of a folder-pick request by `operation_id`,
    /// reflecting any owner migration that ran while the prompt was open.
    pub fn request_owner(&self, operation_id: &str) -> Result<Option<String>, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        conn.query_row(
            "SELECT owner_id FROM app_folder_requests WHERE operation_id=?1",
            params![operation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)
    }

    /// Re-owns every durable folder grant and folder-pick request of `old` to `new`
    /// (opening the SQLite sidecar even before lazy initialization when the file
    /// already exists on disk) and invalidates cached user-folder capabilities.
    /// Idempotent: a second pass finds nothing owned by `old`.
    ///
    /// If the database is unreadable or `.pub.lock` stays held past the bounded wait,
    /// `(old, new)` stays queued in `pending_enrollments`, folder access remains closed,
    /// the file on disk is left untouched, and subsequent calls or maintenance ticks
    /// automatically retry until the file is healthy again.
    pub fn enroll_owner(&self, old: &str, new: &str) -> Result<usize, AppRequestErrorCode> {
        if old == new {
            return Ok(0);
        }
        let moved = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
            let use_memory = is_memory_db_path(&inner.db_path);
            let has_state = inner.store.is_some()
                || inner.requests_conn.is_some()
                || !inner.pending_enrollments.is_empty()
                || (!use_memory && path_exists_or_unreadable(&inner.db_path));
            if has_state {
                let pair = (old.to_owned(), new.to_owned());
                if !inner.pending_enrollments.contains(&pair) {
                    inner.pending_enrollments.push(pair);
                }
                self.has_pending_enrollment.store(true, Ordering::Release);
                Self::try_drain_pending_enrollments(
                    &mut inner,
                    &self.has_pending_enrollment,
                    &self.store_unreadable,
                    &self.capability_cache,
                    STARTUP_ENROLL_LOCK_WAIT,
                )?
            } else {
                0
            }
        };
        if let Ok(mut cache) = self.capability_cache.lock() {
            cache.retain(|(owner_id, _), _| owner_id != old && owner_id != new);
        }
        Ok(moved)
    }

    /// Reports whether `operation_id` is still in `pending` state.
    pub fn is_request_pending(&self, operation_id: &str) -> Result<bool, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM app_folder_requests WHERE operation_id=?1",
                params![operation_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        Ok(status.as_deref() == Some("pending"))
    }

    /// Lists owner-approved folder grants (with redacted leaf labels and live identity status)
    /// and pending folder requests for `(owner_id, installation_id)`.
    pub fn list_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<
        (
            Vec<AppFolderGrantSummary>,
            Vec<AppFolderGrantRequestSummary>,
        ),
        AppRequestErrorCode,
    > {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let store = inner
            .store
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;

        let records = store
            .list_records_for_owner(owner_id)
            .map_err(map_folder_error)?;
        let grants: Vec<AppFolderGrantSummary> = records
            .into_iter()
            .filter(|record| record.installation_id == installation_id)
            .map(|record| project_grant_summary(&record))
            .collect();

        let mut stmt = conn
            .prepare(
                "SELECT operation_id, reason, requested_mode, requested_at_ms
                 FROM app_folder_requests
                 WHERE owner_id=?1 AND installation_id=?2 AND status='pending'
                 ORDER BY requested_at_ms ASC, operation_id ASC",
            )
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let pending_requests = stmt
            .query_map(params![owner_id, installation_id], |row| {
                let mode_str: String = row.get(2)?;
                let mode = parse_wire_mode(&mode_str).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(AppFolderGrantRequestSummary {
                    operation_id: row.get(0)?,
                    reason: row.get(1)?,
                    requested_mode: mode,
                    requested_at_ms: row.get::<_, i64>(3)?.max(0) as u64,
                })
            })
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;

        Ok((grants, pending_requests))
    }

    /// Owner approves a kernel-local folder grant (proactively or answering `operation_id`).
    pub fn grant_folder(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: Option<&str>,
        raw_path: &str,
        mode: AppFolderAccessMode,
        now_ms: u64,
    ) -> Result<AppFolderGrantSummary, AppRequestErrorCode> {
        self.grant_folder_detailed(
            owner_id,
            installation_id,
            operation_id,
            raw_path,
            mode,
            now_ms,
        )
        .map_err(|err| err.code)
    }

    /// Owner approves a kernel-local folder grant, returning an actionable error reason on failure.
    pub fn grant_folder_detailed(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: Option<&str>,
        raw_path: &str,
        mode: AppFolderAccessMode,
        now_ms: u64,
    ) -> Result<AppFolderGrantSummary, FolderGrantActionError> {
        let (root_path, label) = validate_and_expand_folder_path(raw_path)?;
        if let Some(op_id) = operation_id {
            if op_id.trim().is_empty() || op_id.len() > 128 || op_id.chars().any(char::is_control) {
                return Err(FolderGrantActionError {
                    code: AppRequestErrorCode::InvalidRequest,
                    message: "Invalid folder request identifier.".into(),
                });
            }
        }

        let mut inner = self.inner.lock().map_err(|_| FolderGrantActionError {
            code: AppRequestErrorCode::StorageUnavailable,
            message: "Folder grant storage is temporarily unavailable. Try again.".into(),
        })?;
        self.ensure_store_initialized(&mut inner).map_err(|code| {
            let message = if self.has_pending_enrollment() {
                FOLDER_GRANTS_CLOSED_NOTICE
            } else {
                "Folder grant storage is temporarily unavailable. Try again."
            };
            FolderGrantActionError {
                code,
                message: message.into(),
            }
        })?;
        let Inner {
            store: Some(store),
            requests_conn: Some(conn),
            ..
        } = &mut *inner
        else {
            return Err(FolderGrantActionError {
                code: AppRequestErrorCode::StorageUnavailable,
                message: "Folder grant storage is temporarily unavailable. Try again.".into(),
            });
        };

        if let Some(op_id) = operation_id {
            let status: Option<String> = conn
                .query_row(
                    "SELECT status FROM app_folder_requests
                     WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3",
                    params![op_id, owner_id, installation_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| FolderGrantActionError {
                    code: AppRequestErrorCode::StorageUnavailable,
                    message: "Folder grant storage is temporarily unavailable. Try again.".into(),
                })?;
            match status.as_deref() {
                None => {
                    return Err(FolderGrantActionError {
                        code: AppRequestErrorCode::NotFound,
                        message: "This folder access request no longer exists.".into(),
                    })
                }
                Some("pending") => {}
                Some(_) => {
                    return Err(FolderGrantActionError {
                        code: AppRequestErrorCode::Conflict,
                        message: "This folder access request was already resolved.".into(),
                    })
                }
            }
        }

        let record = store
            .create_grant(CreateFolderGrant {
                owner_id: owner_id.to_string(),
                installation_id: installation_id.to_string(),
                label,
                root_path,
                access_mode: to_runtime_mode(mode),
            })
            .map_err(map_folder_error_detailed)?;

        if let Some(op_id) = operation_id {
            let updated = conn
                .execute(
                    "UPDATE app_folder_requests SET status='approved', grant_id=?4, updated_at_ms=?5
                     WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3 AND status='pending'",
                    params![
                        op_id,
                        owner_id,
                        installation_id,
                        &record.grant_id,
                        now_ms as i64
                    ],
                )
                .map_err(|_| FolderGrantActionError {
                    code: AppRequestErrorCode::StorageUnavailable,
                    message: "Could not save folder approval. Try again.".into(),
                })?;
            if updated == 0 {
                let _ = store.revoke(owner_id, &record.grant_id);
                return Err(FolderGrantActionError {
                    code: AppRequestErrorCode::Conflict,
                    message: "This folder access request was already resolved.".into(),
                });
            }
        }

        Ok(project_grant_summary(&record))
    }

    /// Owner declines a pending folder request.
    pub fn decline_request(
        &self,
        owner_id: &str,
        installation_id: &str,
        operation_id: &str,
        now_ms: u64,
    ) -> Result<(), AppRequestErrorCode> {
        if operation_id.trim().is_empty()
            || operation_id.len() > 128
            || operation_id.chars().any(char::is_control)
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        let conn = inner
            .requests_conn
            .as_ref()
            .ok_or(AppRequestErrorCode::StorageUnavailable)?;

        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM app_folder_requests
                 WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3",
                params![operation_id, owner_id, installation_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        match status.as_deref() {
            None => return Err(AppRequestErrorCode::NotFound),
            Some("pending") => {}
            Some(_) => return Err(AppRequestErrorCode::Conflict),
        }
        conn.execute(
            "UPDATE app_folder_requests SET status='declined', updated_at_ms=?4
             WHERE operation_id=?1 AND owner_id=?2 AND installation_id=?3 AND status='pending'",
            params![operation_id, owner_id, installation_id, now_ms as i64],
        )
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        Ok(())
    }

    /// Owner revokes a single permanent folder grant belonging to `(owner_id, installation_id)`.
    /// Serializes against brokered harness launches via `HarnessSupervisor::revoke_grant`,
    /// terminating and reaping every active harness before acknowledging revocation.
    pub fn revoke_grant(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
    ) -> Result<(), AppRequestErrorCode> {
        if grant_id.trim().is_empty()
            || grant_id.len() > 128
            || grant_id.chars().any(char::is_control)
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let supervisor = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
            self.ensure_store_initialized(&mut inner)?;
            let store = inner
                .store
                .clone()
                .ok_or(AppRequestErrorCode::StorageUnavailable)?;
            let record = store.get_record(grant_id).map_err(map_folder_error)?;
            if record.owner_id != owner_id || record.installation_id != installation_id {
                return Err(AppRequestErrorCode::NotFound);
            }
            inner
                .harness_supervisor
                .clone()
                .ok_or(AppRequestErrorCode::StorageUnavailable)?
        };
        supervisor
            .revoke_grant(owner_id, grant_id)
            .map_err(map_harness_error)?;
        Ok(())
    }

    /// Revokes every folder grant and declines every pending folder request for an installation
    /// (called on `UninstallApp`). Terminates active brokered harnesses for the installation
    /// first. Returns every declined pending request ID so open interaction cards can be
    /// dismissed immediately.
    pub fn revoke_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        now_ms: u64,
    ) -> Result<Vec<String>, AppRequestErrorCode> {
        let supervisor = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
            if self.enrolling_owners.load(Ordering::SeqCst) > 0 {
                return Err(AppRequestErrorCode::StorageUnavailable);
            }
            #[cfg(any(test, feature = "test-support"))]
            if inner.fail_revoke {
                return Err(AppRequestErrorCode::StorageUnavailable);
            }
            self.ensure_store_initialized(&mut inner)?;
            inner
                .harness_supervisor
                .clone()
                .ok_or(AppRequestErrorCode::StorageUnavailable)?
        };
        supervisor
            .terminate_installation(owner_id, installation_id)
            .map_err(map_harness_error)?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        if self.enrolling_owners.load(Ordering::SeqCst) > 0 {
            return Err(AppRequestErrorCode::StorageUnavailable);
        }
        #[cfg(any(test, feature = "test-support"))]
        if inner.fail_revoke {
            return Err(AppRequestErrorCode::StorageUnavailable);
        }
        self.ensure_store_initialized(&mut inner)?;
        let Inner {
            store: Some(store),
            requests_conn: Some(conn),
            ..
        } = &mut *inner
        else {
            return Err(AppRequestErrorCode::StorageUnavailable);
        };
        store
            .revoke_for_installation(owner_id, installation_id)
            .map_err(map_folder_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT operation_id FROM app_folder_requests
                 WHERE owner_id=?1 AND installation_id=?2 AND status='pending'",
            )
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let declined_operation_ids = stmt
            .query_map(params![owner_id, installation_id], |row| row.get(0))
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        drop(stmt);
        conn.execute(
            "UPDATE app_folder_requests SET status='declined', updated_at_ms=?3
             WHERE owner_id=?1 AND installation_id=?2 AND status='pending'",
            params![owner_id, installation_id, now_ms as i64],
        )
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        Ok(declined_operation_ids)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn store_for_test(&self) -> Result<FolderGrantStore, AppRequestErrorCode> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        self.ensure_store_initialized(&mut inner)?;
        inner
            .store
            .clone()
            .ok_or(AppRequestErrorCode::StorageUnavailable)
    }
}

fn to_runtime_mode(mode: AppFolderAccessMode) -> FolderAccessMode {
    match mode {
        AppFolderAccessMode::ReadOnly => FolderAccessMode::ReadOnly,
        AppFolderAccessMode::ReadWrite => FolderAccessMode::ReadWrite,
    }
}

fn from_runtime_mode(mode: FolderAccessMode) -> AppFolderAccessMode {
    match mode {
        FolderAccessMode::ReadOnly => AppFolderAccessMode::ReadOnly,
        FolderAccessMode::ReadWrite => AppFolderAccessMode::ReadWrite,
    }
}

fn parse_wire_mode(value: &str) -> Option<AppFolderAccessMode> {
    match value {
        "read_only" => Some(AppFolderAccessMode::ReadOnly),
        "read_write" => Some(AppFolderAccessMode::ReadWrite),
        _ => None,
    }
}

fn from_runtime_status(status: FolderGrantStatus) -> AppFolderGrantStatus {
    match status {
        FolderGrantStatus::Active => AppFolderGrantStatus::Active,
        FolderGrantStatus::Revoked => AppFolderGrantStatus::Revoked,
    }
}

fn redacted_leaf_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .map(|name| name.chars().take(128).collect())
        .unwrap_or_else(|| "Folder".to_string())
}

fn project_grant_summary(record: &FolderGrantRecord) -> AppFolderGrantSummary {
    let safe_label = {
        let trimmed = record.label.trim();
        if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains(['/', '\\']) {
            redacted_leaf_label(&record.root_path)
        } else {
            trimmed.to_string()
        }
    };
    let pinned_identity_valid =
        record.status == FolderGrantStatus::Active && open_verified_root(record).is_ok();
    AppFolderGrantSummary {
        grant_id: record.grant_id.clone(),
        label: safe_label.clone(),
        display_path: safe_label,
        access_mode: from_runtime_mode(record.access_mode),
        status: from_runtime_status(record.status),
        granted_at_ms: record.created_at_ms.max(0) as u64,
        pinned_identity_valid,
    }
}

fn validate_and_expand_folder_path(raw: &str) -> Result<(PathBuf, String), FolderGrantActionError> {
    let invalid = |message: &str| FolderGrantActionError {
        code: AppRequestErrorCode::InvalidRequest,
        message: message.to_string(),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_control) {
        return Err(invalid(
            "Enter an absolute folder path on this machine (for example ~/Documents/Notes).",
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.split('/').any(|segment| segment == "..") {
        return Err(invalid(
            "Folder path cannot contain '..' segments. Enter an absolute folder path.",
        ));
    }
    let expanded = if normalized == "~" {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| invalid("Could not expand '~': HOME is not set on this kernel."))?;
        PathBuf::from(home)
    } else if let Some(rest) = normalized.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| invalid("Could not expand '~': HOME is not set on this kernel."))?;
        PathBuf::from(home).join(rest.trim_end_matches('/'))
    } else if normalized.starts_with('/') {
        let stripped = if normalized.len() > 1 {
            normalized.trim_end_matches('/')
        } else {
            normalized.as_str()
        };
        PathBuf::from(stripped)
    } else {
        return Err(invalid(
            "Folder path must be absolute (starting with '/' or '~/').",
        ));
    };
    if !expanded.is_absolute() {
        return Err(invalid(
            "Folder path must be absolute (starting with '/' or '~/').",
        ));
    }
    let label = redacted_leaf_label(&expanded);
    Ok((expanded, label))
}

fn map_folder_error_detailed(err: FolderGrantError) -> FolderGrantActionError {
    let code = map_folder_error(err);
    let message = match code {
        AppRequestErrorCode::InvalidRequest => {
            "Folder path must point to an existing, non-symlinked directory on this machine."
        }
        AppRequestErrorCode::NotFound => "That folder or grant could not be found.",
        AppRequestErrorCode::Conflict => "That folder grant conflicts with an existing state.",
        AppRequestErrorCode::LimitExceeded => "Folder grant limit reached for this App.",
        _ => "Could not save the folder grant because kernel storage is unavailable. Try again.",
    };
    FolderGrantActionError {
        code,
        message: message.to_string(),
    }
}

fn map_harness_error(err: HarnessError) -> AppRequestErrorCode {
    match err {
        HarnessError::GrantNotFound | HarnessError::RunNotFound => AppRequestErrorCode::NotFound,
        HarnessError::GrantRevoked | HarnessError::GrantIdentityMismatch => {
            AppRequestErrorCode::Conflict
        }
        HarnessError::ForbiddenScope(_)
        | HarnessError::ReadOnlyGrant
        | HarnessError::InvalidRequest(_) => AppRequestErrorCode::InvalidRequest,
        HarnessError::FolderGrant(folder_err) => map_folder_error(folder_err),
        HarnessError::SyncBackConflict { .. }
        | HarnessError::SyncBackPartialFailure { .. }
        | HarnessError::MacosContainmentUnavailable(_)
        | HarnessError::LinuxContainmentUnavailable(_)
        | HarnessError::Io(_) => AppRequestErrorCode::StorageUnavailable,
    }
}

fn map_folder_error(err: FolderGrantError) -> AppRequestErrorCode {
    match err {
        FolderGrantError::GrantNotFound | FolderGrantError::FileNotFound => {
            AppRequestErrorCode::NotFound
        }
        FolderGrantError::GrantRevoked
        | FolderGrantError::GrantIdentityMismatch
        | FolderGrantError::Conflict { .. } => AppRequestErrorCode::Conflict,
        FolderGrantError::InvalidPath(_)
        | FolderGrantError::InvalidGrant(_)
        | FolderGrantError::UnsafeEntry(_)
        | FolderGrantError::ReadOnlyGrant => AppRequestErrorCode::InvalidRequest,
        FolderGrantError::QuotaExceeded(_) => AppRequestErrorCode::LimitExceeded,
        FolderGrantError::PublishedRecoveryPreserved { .. }
        | FolderGrantError::UnsupportedAtomicCas(_)
        | FolderGrantError::PublishedSyncUncertain(_)
        | FolderGrantError::Database(_)
        | FolderGrantError::LockBusy
        | FolderGrantError::Io(_) => AppRequestErrorCode::StorageUnavailable,
    }
}

fn is_memory_db_path(path: &Path) -> bool {
    path.as_os_str().is_empty() || path.as_os_str() == ":memory:"
}

pub(crate) fn path_exists_or_unreadable(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Refuses to open an existing path unless it is a regular file starting with a valid
/// SQLite v3 header (>= 100 bytes), preventing SQLite from overwriting an existing 0-byte
/// empty or truncated file on disk. A genuinely absent path returns `Ok(())`.
pub(crate) fn validate_existing_sqlite_file(path: &Path) -> std::io::Result<()> {
    let lmeta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let meta = if lmeta.file_type().is_symlink() {
        std::fs::metadata(path)?
    } else {
        lmeta
    };
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "database path is not a regular file",
        ));
    }
    if meta.len() < 100 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "database file is empty or truncated",
        ));
    }
    let mut header = [0u8; 16];
    let mut file = std::fs::File::open(path)?;
    std::io::Read::read_exact(&mut file, &mut header)?;
    if &header != b"SQLite format 3\0" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "database file header is invalid",
        ));
    }
    Ok(())
}

/// Removes a 0-byte file left behind only when the path did not exist before our own open
/// attempt and initialization failed before SQLite wrote its first page. A pre-existing
/// 0-byte file is never touched.
pub(crate) fn cleanup_empty_new_sqlite_file(path: &Path, existed_before: bool) {
    if existed_before {
        return;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.is_file() && meta.len() == 0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn revoke_grant_waits_for_in_flight_write_and_remove_publication_boundary() {
        let dir = crate::test_support::TestTempDir::new("chariox-r933-p2-fence");
        let root = dir.path().join("approved");
        std::fs::create_dir_all(&root).unwrap();
        let control = AppFolderGrantsControl::new(dir.path().join("folder-grants.db"));
        let approved = control
            .grant_folder(
                "owner-1",
                "inst-1",
                None,
                &root.to_string_lossy(),
                AppFolderAccessMode::ReadWrite,
                1_000,
            )
            .unwrap();
        let grant_id = approved.grant_id;

        // 1. In-flight write: revoke_grant must block until the publication boundary finishes.
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let control_w = control.clone();
        let grant_w = grant_id.clone();
        let writer = std::thread::spawn(move || {
            control_w.write_file_checked("owner-1", "inst-1", &grant_w, "a.txt", b"hello", || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let (revoked_tx, revoked_rx) = mpsc::channel();
        let control_r = control.clone();
        let grant_r = grant_id.clone();
        let revoker = std::thread::spawn(move || {
            let res = control_r.revoke_grant("owner-1", "inst-1", &grant_r);
            revoked_tx.send(res).unwrap();
        });
        assert!(
            revoked_rx.recv_timeout(Duration::from_millis(120)).is_err(),
            "revoke_grant must not return while an in-flight write holds the publication boundary"
        );
        release_tx.send(()).unwrap();
        writer.join().unwrap().unwrap();
        revoked_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        revoker.join().unwrap();
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"hello");

        // Any subsequent write or remove after revocation is rejected immediately.
        assert!(matches!(
            control.write_file_checked("owner-1", "inst-1", &grant_id, "b.txt", b"no", || Ok(())),
            Err(FolderGrantError::GrantRevoked)
        ));
        assert!(matches!(
            control.remove_file_checked("owner-1", "inst-1", &grant_id, "a.txt", || Ok(())),
            Err(FolderGrantError::GrantRevoked)
        ));

        // 2. In-flight remove on a fresh grant: revoke_grant must likewise wait for unlinkat.
        let approved2 = control
            .grant_folder(
                "owner-1",
                "inst-1",
                None,
                &root.to_string_lossy(),
                AppFolderAccessMode::ReadWrite,
                2_000,
            )
            .unwrap();
        let grant_id2 = approved2.grant_id;
        let (rm_entered_tx, rm_entered_rx) = mpsc::channel();
        let (rm_release_tx, rm_release_rx) = mpsc::channel();
        let control_rm = control.clone();
        let grant_rm = grant_id2.clone();
        let remover = std::thread::spawn(move || {
            control_rm.remove_file_checked("owner-1", "inst-1", &grant_rm, "a.txt", || {
                rm_entered_tx.send(()).unwrap();
                rm_release_rx.recv().unwrap();
                Ok(())
            })
        });
        rm_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let (revoked2_tx, revoked2_rx) = mpsc::channel();
        let control_r2 = control.clone();
        let grant_r2 = grant_id2.clone();
        let revoker2 = std::thread::spawn(move || {
            let res = control_r2.revoke_grant("owner-1", "inst-1", &grant_r2);
            revoked2_tx.send(res).unwrap();
        });
        assert!(
            revoked2_rx
                .recv_timeout(Duration::from_millis(120))
                .is_err(),
            "revoke_grant must not return while an in-flight remove holds the publication boundary"
        );
        rm_release_tx.send(()).unwrap();
        remover.join().unwrap().unwrap();
        revoked2_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        revoker2.join().unwrap();
        assert!(!root.join("a.txt").exists());
    }

    #[test]
    fn app_folder_grants_enrollment_moves_only_local_records_and_a_second_pass_changes_nothing() {
        let dir = crate::test_support::TestTempDir::new("chariox-r2119-folder-enroll");
        let music_root = dir.path().join("music");
        let other_root = dir.path().join("other");
        std::fs::create_dir_all(&music_root).unwrap();
        std::fs::create_dir_all(&other_root).unwrap();
        std::fs::write(music_root.join("track.mp3"), b"audio").unwrap();

        let db_path = dir.path().join("kernel.app-folder-grants.sqlite");
        {
            let control = AppFolderGrantsControl::new(db_path.clone());
            let grant = control
                .grant_folder(
                    "local",
                    "music-inst",
                    None,
                    &music_root.to_string_lossy(),
                    AppFolderAccessMode::ReadOnly,
                    1_000,
                )
                .unwrap();
            assert_eq!(grant.status, AppFolderGrantStatus::Active);
            let pending = "folder-pick-local-1";
            control
                .create_pending_request(
                    "local",
                    "music-inst",
                    pending,
                    "Pick another folder",
                    AppFolderAccessMode::ReadOnly,
                    2_000,
                )
                .unwrap();
            assert_eq!(
                control.request_owner(pending).unwrap().as_deref(),
                Some("local")
            );
            control
                .grant_folder(
                    "other-person",
                    "music-inst",
                    None,
                    &other_root.to_string_lossy(),
                    AppFolderAccessMode::ReadOnly,
                    3_000,
                )
                .unwrap();
            control
                .create_pending_request(
                    "other-person",
                    "music-inst",
                    "folder-pick-other-1",
                    "Other folder",
                    AppFolderAccessMode::ReadOnly,
                    4_000,
                )
                .unwrap();
        }

        // Reopen without initializing first: enrollment must open the existing sidecar on disk.
        let control = AppFolderGrantsControl::new(db_path);
        control.cache_user_folder_capability("local", "music-inst", "digest-1".into(), true);
        control.cache_user_folder_capability("other-person", "music-inst", "digest-1".into(), true);

        let moved = control.enroll_owner("local", "enrolled-person").unwrap();
        assert_eq!(moved, 2);

        // Second pass changes nothing, and unrelated enrollment leaves enrolled-person untouched.
        assert_eq!(control.enroll_owner("local", "enrolled-person").unwrap(), 0);
        assert_eq!(
            control
                .enroll_owner("someone-else", "third-person")
                .unwrap(),
            0
        );

        let (local_grants, local_reqs) = control
            .list_for_installation("local", "music-inst")
            .unwrap();
        assert!(local_grants.is_empty());
        assert!(local_reqs.is_empty());

        let (enrolled_grants, enrolled_reqs) = control
            .list_for_installation("enrolled-person", "music-inst")
            .unwrap();
        assert_eq!(enrolled_grants.len(), 1);
        assert_eq!(enrolled_grants[0].status, AppFolderGrantStatus::Active);
        assert_eq!(enrolled_reqs.len(), 1);
        assert_eq!(
            control
                .request_owner(&enrolled_reqs[0].operation_id)
                .unwrap()
                .as_deref(),
            Some("enrolled-person")
        );

        let (other_grants, other_reqs) = control
            .list_for_installation("other-person", "music-inst")
            .unwrap();
        assert_eq!(other_grants.len(), 1);
        assert_eq!(other_reqs.len(), 1);

        assert_eq!(
            control.cached_user_folder_capability("local", "music-inst", "digest-1"),
            None
        );
        assert_eq!(
            control.cached_user_folder_capability("other-person", "music-inst", "digest-1"),
            Some(true)
        );
    }
}
