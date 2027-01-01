// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Owner-approved permanent folder grants (`FILES-FOLDER-01`).
//!
//! Host paths are private kernel state and are never exposed to App workers or
//! returned in [`FolderGrantSummary`]. Every list/read/write routes through
//! held directory descriptors opened with `O_NOFOLLOW | O_DIRECTORY` and
//! verified against the grant's pinned `(st_dev, st_ino, stable_identity)`.

mod fs_broker;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

pub use fs_broker::{
    open_verified_root, FolderEntry, FolderEntryKind, FolderQuotas, HostFile, PinnedRootDir,
};
pub use store::{
    create_table_sql, FolderAccessMode, FolderGrantRecord, FolderGrantStatus, FolderGrantSummary,
};

use fs_broker::{CasPostHooks, ExpectedBase};

/// Typed errors returned by the folder grants store and broker.
#[derive(Debug, thiserror::Error)]
pub enum FolderGrantError {
    #[error("GRANT_NOT_FOUND: folder grant does not exist")]
    GrantNotFound,
    #[error("GRANT_REVOKED: folder grant has been revoked")]
    GrantRevoked,
    #[error("GRANT_IDENTITY_MISMATCH: granted folder moved, disappeared, or was replaced")]
    GrantIdentityMismatch,
    #[error("INVALID_PATH: {0}")]
    InvalidPath(String),
    #[error("READ_ONLY_GRANT: folder grant is read-only")]
    ReadOnlyGrant,
    #[error("QUOTA_EXCEEDED: {0}")]
    QuotaExceeded(String),
    #[error("UNSAFE_ENTRY: {0}")]
    UnsafeEntry(String),
    #[error("FILE_NOT_FOUND: requested entry does not exist")]
    FileNotFound,
    #[error("CONFLICT: target '{path}' changed concurrently on host ({reason})")]
    Conflict { path: String, reason: String },
    #[error("PUBLISHED_RECOVERY_PRESERVED: target '{path}' changed concurrently on host; displaced host file preserved at '{recovery_path}' ({reason})")]
    PublishedRecoveryPreserved {
        path: String,
        recovery_path: String,
        reason: String,
    },
    #[error("UNSUPPORTED_ATOMIC_CAS: {0}")]
    UnsupportedAtomicCas(String),
    #[error("PUBLISHED_SYNC_UNCERTAIN: {0}")]
    PublishedSyncUncertain(String),
    #[error("INVALID_GRANT: {0}")]
    InvalidGrant(String),
    #[error("DATABASE_ERROR: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("LOCK_BUSY: folder grants lock is held by another process")]
    LockBusy,
    #[error("IO_ERROR: {0}")]
    Io(#[from] std::io::Error),
}

impl FolderGrantError {
    /// Stable machine-readable refusal code for protocol/broker callers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::GrantNotFound => "GRANT_NOT_FOUND",
            Self::GrantRevoked => "GRANT_REVOKED",
            Self::GrantIdentityMismatch => "GRANT_IDENTITY_MISMATCH",
            Self::InvalidPath(_) => "INVALID_PATH",
            Self::ReadOnlyGrant => "READ_ONLY_GRANT",
            Self::QuotaExceeded(_) => "QUOTA_EXCEEDED",
            Self::UnsafeEntry(_) => "UNSAFE_ENTRY",
            Self::FileNotFound => "FILE_NOT_FOUND",
            Self::Conflict { .. } => "CONFLICT",
            Self::PublishedRecoveryPreserved { .. } => "PUBLISHED_RECOVERY_PRESERVED",
            Self::UnsupportedAtomicCas(_) => "UNSUPPORTED_ATOMIC_CAS",
            Self::PublishedSyncUncertain(_) => "PUBLISHED_SYNC_UNCERTAIN",
            Self::InvalidGrant(_) => "INVALID_GRANT",
            Self::Database(_) => "DATABASE_ERROR",
            Self::LockBusy => "LOCK_BUSY",
            Self::Io(_) => "IO_ERROR",
        }
    }

    /// Returns true if the filesystem mutation already crossed publication (`renameat`/`unlinkat`)
    /// and only the subsequent durability sync or conflict recovery remained.
    pub fn is_post_publish_uncertain(&self) -> bool {
        matches!(
            self,
            Self::PublishedSyncUncertain(_) | Self::PublishedRecoveryPreserved { .. }
        )
    }
}

pub type Result<T> = std::result::Result<T, FolderGrantError>;

/// Parameters supplied by the authenticated owner when granting a local folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFolderGrant {
    pub owner_id: String,
    pub installation_id: String,
    pub label: String,
    pub root_path: PathBuf,
    pub access_mode: FolderAccessMode,
}

/// Shared publication/revocation fence keyed by canonical SQLite database path.
///
/// Guarantees that even independently opened `FolderGrantStore::open` handles (or
/// separate OS processes via advisory `flock` on `<db>.pub.lock`) strictly serialize
/// grant verification + filesystem publication (`mkdirat`/`renameat`/`unlinkat`)
/// against `revoke` and `revoke_for_installation`.
struct SharedDbFence {
    /// Store-wide fence serializing `revoke_for_installation` against in-flight boundaries.
    installation_revoke_lock: RwLock<()>,
    /// Per-grant lock serializing final filesystem mutations with per-grant `revoke`.
    grant_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Cross-process advisory lock file (`<canonical_db>.pub.lock`), `None` for in-memory DBs.
    flock_path: Option<PathBuf>,
}

impl SharedDbFence {
    fn new_in_memory() -> Self {
        Self {
            installation_revoke_lock: RwLock::new(()),
            grant_locks: Mutex::new(HashMap::new()),
            flock_path: None,
        }
    }

    fn for_db_path(canonical_db: PathBuf) -> Arc<Self> {
        static REGISTRY: OnceLock<Mutex<BTreeMap<PathBuf, Arc<SharedDbFence>>>> = OnceLock::new();
        let registry = REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut map = registry.lock().expect("db fence registry poisoned");
        map.entry(canonical_db.clone())
            .or_insert_with(|| {
                let mut os = canonical_db.into_os_string();
                os.push(".pub.lock");
                Arc::new(SharedDbFence {
                    installation_revoke_lock: RwLock::new(()),
                    grant_locks: Mutex::new(HashMap::new()),
                    flock_path: Some(PathBuf::from(os)),
                })
            })
            .clone()
    }

    fn grant_lock(&self, grant_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.grant_locks.lock().expect("grant locks mutex poisoned");
        locks
            .entry(grant_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn lock_file_shared(&self) -> Result<Option<FlockGuard>> {
        self.flock_path
            .as_deref()
            .map(|p| FlockGuard::acquire(p, libc::LOCK_SH))
            .transpose()
    }

    fn lock_file_exclusive(&self) -> Result<Option<FlockGuard>> {
        self.flock_path
            .as_deref()
            .map(|p| FlockGuard::acquire(p, libc::LOCK_EX))
            .transpose()
    }

    fn lock_file_exclusive_bounded(&self, max_wait: Duration) -> Result<Option<FlockGuard>> {
        self.flock_path
            .as_deref()
            .map(|p| FlockGuard::try_acquire_bounded(p, libc::LOCK_EX, max_wait))
            .transpose()
    }
}

struct FlockGuard {
    fd: OwnedFd,
}

impl FlockGuard {
    fn open_lock_fd(path: &Path) -> Result<OwnedFd> {
        let cpath = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| FolderGrantError::InvalidPath("lock path contains NUL".to_string()))?;
        let raw = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_CREAT | libc::O_RDWR | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if raw < 0 {
            return Err(FolderGrantError::Io(std::io::Error::last_os_error()));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }

    fn acquire(path: &Path, op: libc::c_int) -> Result<Self> {
        let fd = Self::open_lock_fd(path)?;
        loop {
            if unsafe { libc::flock(fd.as_raw_fd(), op) } == 0 {
                return Ok(Self { fd });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(FolderGrantError::Io(err));
        }
    }

    fn try_acquire_bounded(path: &Path, op: libc::c_int, max_wait: Duration) -> Result<Self> {
        let fd = Self::open_lock_fd(path)?;
        let deadline = Instant::now() + max_wait;
        loop {
            if unsafe { libc::flock(fd.as_raw_fd(), op | libc::LOCK_NB) } == 0 {
                return Ok(Self { fd });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if err.kind() == std::io::ErrorKind::WouldBlock {
                let now = Instant::now();
                if now >= deadline {
                    return Err(FolderGrantError::LockBusy);
                }
                std::thread::sleep(Duration::from_millis(10).min(deadline - now));
                continue;
            }
            return Err(FolderGrantError::Io(err));
        }
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::flock(self.fd.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// Durable SQLite-backed store + object-bound filesystem broker for `FILES-FOLDER-01`.
#[derive(Clone)]
pub struct FolderGrantStore {
    conn: Arc<Mutex<Connection>>,
    quotas: FolderQuotas,
    written_bytes: Arc<Mutex<HashMap<String, u64>>>,
    /// Process-global + cross-process (`flock`) publication/revocation fence for this database.
    fence: Arc<SharedDbFence>,
}

impl FolderGrantStore {
    /// Opens or creates the durable SQLite database at `db_path` and initializes `app_folder_grants`.
    pub fn open(db_path: &Path) -> Result<Self> {
        Self::open_with_quotas(db_path, FolderQuotas::default())
    }

    /// Opens or creates the durable SQLite database with custom broker quotas.
    pub fn open_with_quotas(db_path: &Path, quotas: FolderQuotas) -> Result<Self> {
        let conn = Connection::open(db_path)?;
        store::configure_connection(&conn)?;
        store::init_schema(&conn)?;
        let canonical_db = std::fs::canonicalize(db_path).unwrap_or_else(|_| db_path.to_path_buf());
        let fence = SharedDbFence::for_db_path(canonical_db);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            quotas,
            written_bytes: Arc::new(Mutex::new(HashMap::new())),
            fence,
        })
    }

    /// Opens an in-memory store (convenient for isolated unit tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        store::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            quotas: FolderQuotas::default(),
            written_bytes: Arc::new(Mutex::new(HashMap::new())),
            fence: Arc::new(SharedDbFence::new_in_memory()),
        })
    }

    fn grant_lock(&self, grant_id: &str) -> Arc<Mutex<()>> {
        self.fence.grant_lock(grant_id)
    }

    pub fn quotas(&self) -> FolderQuotas {
        self.quotas
    }

    /// Owner grants a kernel-local folder to an installation.
    ///
    /// Canonicalizes `root_path` once, verifies it is a real directory, records its
    /// `(st_dev, st_ino, stable_identity)`, and returns the persisted kernel record.
    pub fn create_grant(&self, req: CreateFolderGrant) -> Result<FolderGrantRecord> {
        validate_id(&req.owner_id, "owner_id")?;
        validate_id(&req.installation_id, "installation_id")?;
        let label = req.label.trim().to_string();
        if label.is_empty() || label.len() > 128 {
            return Err(FolderGrantError::InvalidGrant(
                "label must be 1..=128 characters".to_string(),
            ));
        }
        if !req.root_path.is_absolute() {
            return Err(FolderGrantError::InvalidPath(
                "granted folder root_path must be absolute".to_string(),
            ));
        }
        let canonical_root = std::fs::canonicalize(&req.root_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                FolderGrantError::FileNotFound
            } else {
                FolderGrantError::Io(err)
            }
        })?;
        let identity = fs_broker::probe_root_identity(&canonical_root)?;
        if identity.stable_identity.is_empty() {
            return Err(FolderGrantError::InvalidGrant(
                "granted directory filesystem does not expose a stable creation/generation identity"
                    .to_string(),
            ));
        }
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::insert_grant(
            &conn,
            &req.owner_id,
            &req.installation_id,
            &label,
            &canonical_root,
            identity.device_id,
            identity.inode,
            &identity.stable_identity,
            req.access_mode,
        )
    }

    /// Lists opaque summaries for an installation (never exposing raw host paths).
    pub fn list_summaries_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Vec<FolderGrantSummary>> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        let records = store::list_for_installation(&conn, owner_id, installation_id)?;
        Ok(records.into_iter().map(|r| r.summary()).collect())
    }

    /// Lists full kernel records for an owner (for kernel settings UI / diagnostics).
    pub fn list_records_for_owner(&self, owner_id: &str) -> Result<Vec<FolderGrantRecord>> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::list_for_owner(&conn, owner_id)
    }

    /// Lists distinct `(owner_id, installation_id)` pairs that currently hold at least one
    /// active folder grant (for capability-revocation reconciliation).
    pub fn active_grant_installations(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::active_grant_installations(&conn, limit)
    }

    /// Fetches a single kernel grant record by ID (regardless of status).
    pub fn get_record(&self, grant_id: &str) -> Result<FolderGrantRecord> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::get_by_id(&conn, grant_id)
    }

    /// Resolves an active grant scoped to `(owner_id, installation_id)`.
    /// Returns `GrantNotFound` for unknown/other-owner/other-installation grants and
    /// `GrantRevoked` for revoked grants.
    pub fn require_active(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
    ) -> Result<FolderGrantRecord> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::require_active_for(&conn, owner_id, installation_id, grant_id)
    }

    /// Marks a grant revoked in SQLite (idempotent if already revoked), serialized
    /// against the grant's publication boundary (across handles and processes) so no
    /// mutation can publish after ack.
    pub fn revoke(&self, owner_id: &str, grant_id: &str) -> Result<FolderGrantRecord> {
        let _inst_guard = self
            .fence
            .installation_revoke_lock
            .read()
            .expect("installation revoke lock poisoned");
        let grant_lock = self.grant_lock(grant_id);
        let _grant_guard = grant_lock.lock().expect("grant lock poisoned");
        let _flock_guard = self.fence.lock_file_exclusive()?;
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::revoke(&conn, owner_id, grant_id)
    }

    /// Atomically re-owns every folder grant of `old_owner` to `new_owner`
    /// (used when a machine links to a Cloud account or joins accounts).
    /// Idempotent: a second pass finds nothing owned by `old_owner`.
    /// Skips touching `.pub.lock` when `old_owner` has no grants to move.
    pub fn enroll_owner(&self, old_owner: &str, new_owner: &str) -> Result<usize> {
        self.enroll_owner_with_wait(old_owner, new_owner, None)
    }

    /// Bounded-wait variant of [`Self::enroll_owner`] for startup/background retry paths:
    /// skips `.pub.lock` when `old_owner` has no rows, and returns [`FolderGrantError::LockBusy`]
    /// if another process holds `.pub.lock` past `max_wait`.
    pub fn enroll_owner_bounded(
        &self,
        old_owner: &str,
        new_owner: &str,
        max_wait: Duration,
    ) -> Result<usize> {
        self.enroll_owner_with_wait(old_owner, new_owner, Some(max_wait))
    }

    fn enroll_owner_with_wait(
        &self,
        old_owner: &str,
        new_owner: &str,
        max_wait: Option<Duration>,
    ) -> Result<usize> {
        validate_id(old_owner, "old_owner")?;
        validate_id(new_owner, "new_owner")?;
        if old_owner == new_owner {
            return Ok(0);
        }
        let _inst_guard = self
            .fence
            .installation_revoke_lock
            .write()
            .expect("installation revoke lock poisoned");
        let has_rows = {
            let conn = self.conn.lock().expect("folder grant mutex poisoned");
            store::has_owner_grants(&conn, old_owner)?
        };
        if !has_rows {
            return Ok(0);
        }
        let _flock_guard = match max_wait {
            Some(wait) => self.fence.lock_file_exclusive_bounded(wait)?,
            None => self.fence.lock_file_exclusive()?,
        };
        let mut conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::enroll_owner(&mut conn, old_owner, new_owner)
    }

    /// Revokes all grants belonging to an installation (e.g. on uninstall or capability removal),
    /// serialized against all active publication boundaries (across handles and processes).
    pub fn revoke_for_installation(&self, owner_id: &str, installation_id: &str) -> Result<usize> {
        let _inst_guard = self
            .fence
            .installation_revoke_lock
            .write()
            .expect("installation revoke lock poisoned");
        let _flock_guard = self.fence.lock_file_exclusive()?;
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::revoke_for_installation(&conn, owner_id, installation_id)
    }

    /// Opens and verifies the grant's pinned directory descriptor (`O_NOFOLLOW | O_DIRECTORY` +
    /// `(st_dev, st_ino, stable_identity)` check).
    pub fn open_pinned_root(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
    ) -> Result<PinnedRootDir> {
        let record = self.require_active(owner_id, installation_id, grant_id)?;
        fs_broker::open_verified_root(&record)
    }

    /// Lists entries inside a granted folder via held directory descriptors.
    pub fn list_dir(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
    ) -> Result<Vec<FolderEntry>> {
        let root = self.open_pinned_root(owner_id, installation_id, grant_id)?;
        root.list_dir(rel_path, self.quotas.max_list_entries)
    }

    /// Reads a regular file inside a granted folder via `openat(..., O_NOFOLLOW)`.
    pub fn read_file(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
    ) -> Result<Vec<u8>> {
        let root = self.open_pinned_root(owner_id, installation_id, grant_id)?;
        root.read_file(rel_path, self.quotas.max_file_bytes)
    }

    /// Atomically writes a file inside a `read_write` granted folder via held parent `dirfd`,
    /// serializing grant verification, parent directory creation, and `renameat` with revocation.
    pub fn write_file(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<()> {
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::Any,
            || Ok(()),
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Atomically writes a file only if the live host target matches `expected_base_sha256`
    /// (`None` = must not exist; `Some(hash)` = must exist with matching SHA-256) at the
    /// serialized publication boundary. Returns `FolderGrantError::Conflict` otherwise.
    pub fn write_file_if_base_matches(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base_sha256: Option<[u8; 32]>,
    ) -> Result<()> {
        let expected = match expected_base_sha256 {
            None => ExpectedBase::Absent,
            Some(hash) => ExpectedBase::PresentHash(hash),
        };
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            expected,
            || Ok(()),
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Internal/testable variant exposing a pre-publication hook (before acquiring the
    /// serialized publication boundary) to prove revocation cancels writes with zero side effects.
    pub fn write_file_with_hook<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        before_publish: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::Any,
            before_publish,
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Testable variant exposing a hook strictly INSIDE the serialized publication boundary
    /// (after `require_active` + identity check and right before `renameat`) to prove revocation
    /// cannot commit or acknowledge while publication is in flight.
    pub fn write_file_with_boundary_hook<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        inside_boundary_before_rename: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::Any,
            || Ok(()),
            inside_boundary_before_rename,
            CasPostHooks::default(),
        )
    }

    /// Testable CAS variant exposing a hook right between base-hash pre-check and the final
    /// atomic publication syscall (`RENAME_NOREPLACE`/`linkat` or `RENAME_SWAP`/`RENAME_EXCHANGE`)
    /// to prove concurrent native host edits inside the publication gap are detected and preserved.
    #[allow(clippy::too_many_arguments)]
    pub fn write_file_if_base_matches_with_boundary_hook<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base_sha256: Option<[u8; 32]>,
        inside_boundary_before_publish: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        let expected = match expected_base_sha256 {
            None => ExpectedBase::Absent,
            Some(hash) => ExpectedBase::PresentHash(hash),
        };
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            expected,
            || Ok(()),
            inside_boundary_before_publish,
            CasPostHooks::default(),
        )
    }

    /// Testable CAS variant exposing BOTH a pre-exchange hook and a post-exchange hook
    /// (between the atomic swap and restore check) to prove a displaced host file is NEVER
    /// unlinked when another host edit arrives in the post-exchange window.
    #[allow(clippy::too_many_arguments)]
    pub fn write_file_if_base_matches_with_post_exchange_hook<FPre, FPost>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base_sha256: [u8; 32],
        before_exchange: FPre,
        after_exchange: FPost,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FPost: FnOnce(),
    {
        let mut after_opt = Some(after_exchange);
        let mut after_fn = move || {
            if let Some(f) = after_opt.take() {
                f();
            }
        };
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::PresentHash(expected_base_sha256),
            || Ok(()),
            before_exchange,
            CasPostHooks {
                after_exchange: Some(&mut after_fn),
                after_hash_before_unlink: None,
                before_reverse_swap: None,
            },
        )
    }

    /// Testable CAS variant exposing a hook right AFTER the displaced inode's hash matches
    /// `expected_base_sha256` and right BEFORE `unlinkat`, to prove a native editor holding an
    /// open write FD (or writing in the pre-unlink gap) never loses saved bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn write_file_if_base_matches_with_pre_unlink_hook<FHook>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base_sha256: [u8; 32],
        after_hash_before_unlink: FHook,
    ) -> Result<()>
    where
        FHook: FnOnce(),
    {
        let mut hook_opt = Some(after_hash_before_unlink);
        let mut hook_fn = move || {
            if let Some(f) = hook_opt.take() {
                f();
            }
        };
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::PresentHash(expected_base_sha256),
            || Ok(()),
            || Ok(()),
            CasPostHooks {
                after_exchange: None,
                after_hash_before_unlink: Some(&mut hook_fn),
                before_reverse_swap: None,
            },
        )
    }

    /// Testable CAS variant exposing a pre-exchange hook and a hook strictly BETWEEN the
    /// destination inode identity check and the reverse `RENAME_EXCHANGE`/`RENAME_SWAP` to
    /// prove a newer host file replacing the destination in that gap is preserved under a
    /// reported recovery name instead of hidden behind an ordinary `Conflict`.
    #[allow(clippy::too_many_arguments)]
    pub fn write_file_if_base_matches_with_reverse_swap_gap_hook<FPre, FGap>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base_sha256: [u8; 32],
        before_exchange: FPre,
        before_reverse_swap: FGap,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FGap: FnOnce(),
    {
        let mut gap_opt = Some(before_reverse_swap);
        let mut gap_fn = move || {
            if let Some(f) = gap_opt.take() {
                f();
            }
        };
        self.write_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            bytes,
            ExpectedBase::PresentHash(expected_base_sha256),
            || Ok(()),
            before_exchange,
            CasPostHooks {
                after_exchange: None,
                after_hash_before_unlink: None,
                before_reverse_swap: Some(&mut gap_fn),
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn write_file_internal<FPre, FBoundary>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
        expected_base: ExpectedBase,
        before_publish: FPre,
        inside_boundary_before_rename: FBoundary,
        post_hooks: CasPostHooks<'_>,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FBoundary: FnOnce() -> Result<()>,
    {
        let record = self.require_active(owner_id, installation_id, grant_id)?;
        if record.access_mode != FolderAccessMode::ReadWrite {
            return Err(FolderGrantError::ReadOnlyGrant);
        }
        let len = bytes.len() as u64;
        if len > self.quotas.max_file_bytes {
            return Err(FolderGrantError::QuotaExceeded(format!(
                "file size {len} exceeds max_file_bytes ({})",
                self.quotas.max_file_bytes
            )));
        }
        {
            let mut totals = self
                .written_bytes
                .lock()
                .expect("written_bytes mutex poisoned");
            let entry = totals.entry(grant_id.to_string()).or_insert(0);
            if entry.saturating_add(len) > self.quotas.max_cumulative_write_bytes {
                return Err(FolderGrantError::QuotaExceeded(format!(
                    "cumulative writes exceed max_cumulative_write_bytes ({})",
                    self.quotas.max_cumulative_write_bytes
                )));
            }
            *entry = entry.saturating_add(len);
        }

        let res = (|| -> Result<()> {
            let root = fs_broker::open_verified_root(&record)?;
            // Stage & fsync bytes into deepest existing directory OUTSIDE the publication lock.
            // Missing parent directories are NOT created until inside the publication boundary.
            let mut staged = root.stage_file_write(rel_path, bytes)?;
            before_publish()?;

            // Single ordered publication boundary: hold per-grant + installation + cross-process
            // flock fence across active check, root identity re-verification, mkdirat, CAS check,
            // and final atomic publication syscall.
            let _inst_guard = self
                .fence
                .installation_revoke_lock
                .read()
                .expect("installation revoke lock poisoned");
            let grant_lock = self.grant_lock(grant_id);
            let _grant_guard = grant_lock.lock().expect("grant lock poisoned");
            let _flock_guard = self.fence.lock_file_shared()?;

            let fresh = self.require_active(owner_id, installation_id, grant_id)?;
            if fresh.access_mode != FolderAccessMode::ReadWrite {
                return Err(FolderGrantError::ReadOnlyGrant);
            }
            fs_broker::verify_root_path_identity(&fresh)?;
            root.verify_fd_identity()?;

            root.publish_staged_write(
                &mut staged,
                expected_base,
                self.quotas.max_file_bytes,
                inside_boundary_before_rename,
                post_hooks,
            )
        })();

        // Roll back reserved quota ONLY on definite pre-publication failures.
        // An already-published write whose post-publication fsync failed consumed the quota.
        if let Err(err) = &res {
            if !err.is_post_publish_uncertain() {
                let mut totals = self
                    .written_bytes
                    .lock()
                    .expect("written_bytes mutex poisoned");
                if let Some(entry) = totals.get_mut(grant_id) {
                    *entry = entry.saturating_sub(len);
                }
            }
        }
        res
    }

    /// Removes a regular file inside a `read_write` granted folder via `unlinkat`,
    /// serializing grant status verification, root identity check, and `unlinkat` with revocation.
    pub fn remove_file(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
    ) -> Result<()> {
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::Any,
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Removes a regular file only if the live host file's SHA-256 matches `expected_base_sha256`
    /// at the serialized publication boundary. Returns `FolderGrantError::Conflict` if modified.
    pub fn remove_file_if_base_matches(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        expected_base_sha256: [u8; 32],
    ) -> Result<()> {
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::PresentHash(expected_base_sha256),
            || Ok(()),
            CasPostHooks::default(),
        )
    }

    /// Testable CAS removal variant exposing a hook right between base-hash pre-check and
    /// atomic quarantine-rename to prove concurrent host edits are restored instead of deleted.
    pub fn remove_file_if_base_matches_with_boundary_hook<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        expected_base_sha256: [u8; 32],
        inside_boundary_before_unlink: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::PresentHash(expected_base_sha256),
            inside_boundary_before_unlink,
            CasPostHooks::default(),
        )
    }

    /// Testable CAS removal variant exposing BOTH a pre-quarantine hook and a post-quarantine
    /// hook (between `renameat(leaf -> quarantine)` and restore `linkat`) to prove a quarantined
    /// host edit is preserved under a recovery name instead of unlinked when another host file
    /// appears at `leaf`.
    #[allow(clippy::too_many_arguments)]
    pub fn remove_file_if_base_matches_with_post_quarantine_hook<FPre, FPost>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        expected_base_sha256: [u8; 32],
        before_quarantine: FPre,
        after_quarantine: FPost,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
        FPost: FnOnce(),
    {
        let mut after_opt = Some(after_quarantine);
        let mut after_fn = move || {
            if let Some(f) = after_opt.take() {
                f();
            }
        };
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::PresentHash(expected_base_sha256),
            before_quarantine,
            CasPostHooks {
                after_exchange: Some(&mut after_fn),
                after_hash_before_unlink: None,
                before_reverse_swap: None,
            },
        )
    }

    /// Testable CAS removal variant exposing a hook right AFTER the quarantined inode's hash
    /// matches `expected_base_sha256` and right BEFORE `unlinkat`.
    pub fn remove_file_if_base_matches_with_pre_unlink_hook<FHook>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        expected_base_sha256: [u8; 32],
        after_hash_before_unlink: FHook,
    ) -> Result<()>
    where
        FHook: FnOnce(),
    {
        let mut hook_opt = Some(after_hash_before_unlink);
        let mut hook_fn = move || {
            if let Some(f) = hook_opt.take() {
                f();
            }
        };
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::PresentHash(expected_base_sha256),
            || Ok(()),
            CasPostHooks {
                after_exchange: None,
                after_hash_before_unlink: Some(&mut hook_fn),
                before_reverse_swap: None,
            },
        )
    }

    /// Testable variant exposing a hook strictly INSIDE the serialized removal boundary
    /// right before `unlinkat` to prove revocation cannot commit/acknowledge concurrently.
    pub fn remove_file_with_boundary_hook<F>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        inside_boundary_before_unlink: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.remove_file_internal(
            owner_id,
            installation_id,
            grant_id,
            rel_path,
            ExpectedBase::Any,
            inside_boundary_before_unlink,
            CasPostHooks::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn remove_file_internal<FPre>(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        expected_base: ExpectedBase,
        inside_boundary_before_unlink: FPre,
        post_hooks: CasPostHooks<'_>,
    ) -> Result<()>
    where
        FPre: FnOnce() -> Result<()>,
    {
        let _inst_guard = self
            .fence
            .installation_revoke_lock
            .read()
            .expect("installation revoke lock poisoned");
        let grant_lock = self.grant_lock(grant_id);
        let _grant_guard = grant_lock.lock().expect("grant lock poisoned");
        let _flock_guard = self.fence.lock_file_shared()?;

        let record = self.require_active(owner_id, installation_id, grant_id)?;
        if record.access_mode != FolderAccessMode::ReadWrite {
            return Err(FolderGrantError::ReadOnlyGrant);
        }
        let root = fs_broker::open_verified_root(&record)?;
        fs_broker::verify_root_path_identity(&record)?;
        root.verify_fd_identity()?;
        root.remove_file_checked(
            rel_path,
            expected_base,
            self.quotas.max_file_bytes,
            inside_boundary_before_unlink,
            post_hooks,
        )
    }
}

fn validate_id(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return Err(FolderGrantError::InvalidGrant(format!(
            "{field} must be 1..=128 safe identifier characters"
        )));
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) use fs_broker::set_inject_post_publish_sync_failure_for_test;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_file_names_the_very_file_and_never_one_behind_a_link() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("chariox-host-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let songs = dir.join("songs");
        std::fs::create_dir_all(songs.join("album")).unwrap();
        std::fs::write(songs.join("album/one.mp3"), b"tone").unwrap();
        std::fs::write(dir.join("private.mp3"), b"other").unwrap();
        std::os::unix::fs::symlink(dir.join("private.mp3"), songs.join("link.mp3")).unwrap();
        let store = FolderGrantStore::open(&dir.join("grants.sqlite")).unwrap();
        let grant = store
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".into(),
                installation_id: "inst-1".into(),
                label: "Songs".into(),
                root_path: songs.clone(),
                access_mode: FolderAccessMode::ReadOnly,
            })
            .unwrap();
        let root = open_verified_root(&grant).unwrap();
        let file = root.host_file("album/one.mp3").unwrap();
        let there = std::fs::metadata(songs.join("album/one.mp3")).unwrap();
        assert_eq!((file.device, file.inode), (there.dev(), there.ino()));
        assert!(file.path.ends_with("songs/album/one.mp3"));
        for wrong in ["link.mp3", "album", "../private.mp3", "gone.mp3"] {
            assert!(root.host_file(wrong).is_err(), "{wrong}");
            assert!(root.read_range(wrong, 0, 1).is_err(), "{wrong}");
        }
        assert_eq!(
            root.read_range("album/one.mp3", 1, 2).unwrap(),
            (b"on".to_vec(), 4)
        );
        assert_eq!(
            root.read_range("album/one.mp3", 3, 9).unwrap(),
            (b"e".to_vec(), 4)
        );
        assert_eq!(root.read_range("album/one.mp3", 9, 9).unwrap(), (vec![], 4));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn post_publish_sync_failure_returns_distinct_uncertain_error() {
        let err = fs_broker::sync_post_publish_fd(-1, "test dir").unwrap_err();
        assert_eq!(err.code(), "PUBLISHED_SYNC_UNCERTAIN");
        assert!(err.is_post_publish_uncertain());
        assert!(!FolderGrantError::GrantRevoked.is_post_publish_uncertain());
    }

    #[test]
    fn writer_inspection_failure_preserves_displaced_inode_under_visible_recovery_path() {
        use sha2::{Digest, Sha256};

        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                fs_broker::set_inject_writer_inspection_failure_for_test(false);
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "chariox-writer-inspect-fail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let granted = dir.join("workspace");
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::write(granted.join("doc.md"), b"v1-base").unwrap();
        std::fs::write(granted.join("del.md"), b"v1-base").unwrap();
        let v1_hash: [u8; 32] = Sha256::digest(b"v1-base").into();

        let store = FolderGrantStore::open(&dir.join("grants.sqlite")).unwrap();
        let grant = store
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Writer Inspect Fail".to_string(),
                root_path: granted.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();

        let _reset = ResetGuard;
        fs_broker::set_inject_writer_inspection_failure_for_test(true);

        // Write CAS: inspection fails -> displaced inode MUST be preserved at visible recovery path.
        let write_err = store
            .write_file_if_base_matches(
                "owner-1",
                "inst-1",
                &grant.grant_id,
                "doc.md",
                b"harness-v2",
                Some(v1_hash),
            )
            .unwrap_err();
        assert_eq!(write_err.code(), "PUBLISHED_RECOVERY_PRESERVED");
        assert!(write_err.is_post_publish_uncertain());
        let write_recovery = match write_err {
            FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            } => {
                assert_eq!(path, "doc.md");
                recovery_path
            }
            other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
        };
        assert_eq!(
            std::fs::read(granted.join("doc.md")).unwrap(),
            b"harness-v2"
        );
        assert_eq!(
            std::fs::read(granted.join(&write_recovery)).unwrap(),
            b"v1-base",
            "displaced inode must be preserved at visible recovery path when writer inspection fails"
        );

        // Remove CAS: inspection fails -> displaced inode MUST be preserved at visible recovery path.
        let remove_err = store
            .remove_file_if_base_matches("owner-1", "inst-1", &grant.grant_id, "del.md", v1_hash)
            .unwrap_err();
        assert_eq!(remove_err.code(), "PUBLISHED_RECOVERY_PRESERVED");
        assert!(remove_err.is_post_publish_uncertain());
        let del_recovery = match remove_err {
            FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            } => {
                assert_eq!(path, "del.md");
                recovery_path
            }
            other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
        };
        assert!(!granted.join("del.md").exists());
        assert_eq!(
            std::fs::read(granted.join(&del_recovery)).unwrap(),
            b"v1-base",
            "quarantined inode must be preserved at visible recovery path when writer inspection fails"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_no_lease_fallback_preserves_displaced_inode_with_temporarily_readonly_shared_mmap() {
        use sha2::{Digest, Sha256};
        use std::os::fd::AsRawFd;

        struct FallbackResetGuard;
        impl Drop for FallbackResetGuard {
            fn drop(&mut self) {
                fs_broker::set_force_no_lease_fallback_for_test(false);
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "chariox-linux-mprotect-mmap-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let granted = dir.join("workspace");
        std::fs::create_dir_all(&granted).unwrap();
        let initial = b"v1-base-padding-for-mmap";
        let updated_write = b"MPROTECT-WRITE-RECOVERY!";
        let updated_remove = b"MPROTECT-REMOV-RECOVERY!";
        assert_eq!(initial.len(), updated_write.len());
        assert_eq!(initial.len(), updated_remove.len());
        std::fs::write(granted.join("mp-doc.md"), initial).unwrap();
        std::fs::write(granted.join("mp-del.md"), initial).unwrap();
        let v1_hash: [u8; 32] = Sha256::digest(initial).into();

        let store = FolderGrantStore::open(&dir.join("grants.sqlite")).unwrap();
        let grant = store
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Linux No-Lease Mprotect Mmap".to_string(),
                root_path: granted.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();

        let _reset = FallbackResetGuard;
        fs_broker::set_force_no_lease_fallback_for_test(true);

        // Case 1 (Write): map `mp-doc.md` as MAP_SHARED | PROT_WRITE, temporarily flip to
        // `PROT_READ` via `mprotect` (`r--s` in `/proc/self/maps`), then close the FD!
        let write_ptr = {
            let f = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(granted.join("mp-doc.md"))
                .unwrap();
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    initial.len(),
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    f.as_raw_fd(),
                    0,
                )
            };
            assert_ne!(ptr, libc::MAP_FAILED);
            assert_eq!(
                unsafe { libc::mprotect(ptr, initial.len(), libc::PROT_READ) },
                0
            );
            drop(f);
            ptr
        };

        let write_err = store
            .write_file_if_base_matches(
                "owner-1",
                "inst-1",
                &grant.grant_id,
                "mp-doc.md",
                b"harness-v2",
                Some(v1_hash),
            )
            .unwrap_err();
        assert_eq!(write_err.code(), "PUBLISHED_RECOVERY_PRESERVED");
        let write_recovery = match write_err {
            FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            } => {
                assert_eq!(path, "mp-doc.md");
                recovery_path
            }
            other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
        };

        // Flip mapping back to `PROT_READ | PROT_WRITE` AFTER broker returned, write bytes,
        // and prove they land intact in the preserved recovery file!
        unsafe {
            assert_eq!(
                libc::mprotect(
                    write_ptr,
                    updated_write.len(),
                    libc::PROT_READ | libc::PROT_WRITE
                ),
                0
            );
            std::ptr::copy_nonoverlapping(
                updated_write.as_ptr(),
                write_ptr as *mut u8,
                updated_write.len(),
            );
            assert_eq!(
                libc::msync(write_ptr, updated_write.len(), libc::MS_SYNC),
                0
            );
            assert_eq!(libc::munmap(write_ptr, updated_write.len()), 0);
        }
        assert_eq!(
            std::fs::read(granted.join("mp-doc.md")).unwrap(),
            b"harness-v2"
        );
        assert_eq!(
            std::fs::read(granted.join(&write_recovery)).unwrap(),
            updated_write
        );

        // Case 2 (Remove): same temporarily read-only `MAP_SHARED` + closed FD on `mp-del.md`.
        let del_ptr = {
            let f = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(granted.join("mp-del.md"))
                .unwrap();
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    initial.len(),
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    f.as_raw_fd(),
                    0,
                )
            };
            assert_ne!(ptr, libc::MAP_FAILED);
            assert_eq!(
                unsafe { libc::mprotect(ptr, initial.len(), libc::PROT_READ) },
                0
            );
            drop(f);
            ptr
        };

        let del_err = store
            .remove_file_if_base_matches("owner-1", "inst-1", &grant.grant_id, "mp-del.md", v1_hash)
            .unwrap_err();
        assert_eq!(del_err.code(), "PUBLISHED_RECOVERY_PRESERVED");
        let del_recovery = match del_err {
            FolderGrantError::PublishedRecoveryPreserved {
                path,
                recovery_path,
                ..
            } => {
                assert_eq!(path, "mp-del.md");
                recovery_path
            }
            other => panic!("expected PublishedRecoveryPreserved, got {other:?}"),
        };

        unsafe {
            assert_eq!(
                libc::mprotect(
                    del_ptr,
                    updated_remove.len(),
                    libc::PROT_READ | libc::PROT_WRITE
                ),
                0
            );
            std::ptr::copy_nonoverlapping(
                updated_remove.as_ptr(),
                del_ptr as *mut u8,
                updated_remove.len(),
            );
            assert_eq!(libc::msync(del_ptr, updated_remove.len(), libc::MS_SYNC), 0);
            assert_eq!(libc::munmap(del_ptr, updated_remove.len()), 0);
        }
        assert!(!granted.join("mp-del.md").exists());
        assert_eq!(
            std::fs::read(granted.join(&del_recovery)).unwrap(),
            updated_remove
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enroll_owner_moves_only_old_owner_grants_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "chariox-folder-enroll-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let granted = dir.join("music");
        let other = dir.join("other");
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(granted.join("song.mp3"), b"track-bytes").unwrap();

        let store = FolderGrantStore::open(&dir.join("grants.sqlite")).unwrap();
        let active = store
            .create_grant(CreateFolderGrant {
                owner_id: "local".into(),
                installation_id: "music-app".into(),
                label: "Music".into(),
                root_path: granted.clone(),
                access_mode: FolderAccessMode::ReadOnly,
            })
            .unwrap();
        let revoked = store
            .create_grant(CreateFolderGrant {
                owner_id: "local".into(),
                installation_id: "music-app".into(),
                label: "Old Music".into(),
                root_path: granted.clone(),
                access_mode: FolderAccessMode::ReadOnly,
            })
            .unwrap();
        store.revoke("local", &revoked.grant_id).unwrap();
        let untouched = store
            .create_grant(CreateFolderGrant {
                owner_id: "other-person".into(),
                installation_id: "music-app".into(),
                label: "Other".into(),
                root_path: other.clone(),
                access_mode: FolderAccessMode::ReadOnly,
            })
            .unwrap();

        let moved = store.enroll_owner("local", "enrolled-person").unwrap();
        assert_eq!(moved, 2);
        assert!(store.list_records_for_owner("local").unwrap().is_empty());
        assert_eq!(
            store
                .list_records_for_owner("enrolled-person")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .read_file("enrolled-person", "music-app", &active.grant_id, "song.mp3")
                .unwrap(),
            b"track-bytes"
        );
        assert_eq!(
            store.get_record(&revoked.grant_id).unwrap().owner_id,
            "enrolled-person"
        );
        assert_eq!(
            store.get_record(&untouched.grant_id).unwrap().owner_id,
            "other-person"
        );

        // Second pass changes nothing.
        assert_eq!(store.enroll_owner("local", "enrolled-person").unwrap(), 0);
        // Unrelated enrollment leaves enrolled-person untouched.
        assert_eq!(
            store.enroll_owner("another-local", "third-person").unwrap(),
            0
        );
        assert_eq!(
            store
                .list_records_for_owner("enrolled-person")
                .unwrap()
                .len(),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enroll_owner_bounded_skips_pub_lock_when_no_rows_and_bounds_wait_when_held() {
        let dir = std::env::temp_dir().join(format!(
            "chariox-r2905-pub-lock-unit-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let db = dir.join("grants.sqlite");
        let store = FolderGrantStore::open(&db).unwrap();

        let canonical_db = std::fs::canonicalize(&db).unwrap();
        let mut lock_os = canonical_db.into_os_string();
        lock_os.push(".pub.lock");
        let lock_path = PathBuf::from(lock_os);

        // 1. With zero rows for "local", even an inaccessible directory at .pub.lock is untouched.
        std::fs::create_dir_all(&lock_path).unwrap();
        assert_eq!(
            store
                .enroll_owner_bounded("local", "enrolled-person", Duration::from_millis(50))
                .unwrap(),
            0
        );
        assert!(
            lock_path.is_dir(),
            ".pub.lock directory must remain untouched"
        );
        std::fs::remove_dir(&lock_path).unwrap();

        // 2. With a real grant for "local", a held LOCK_EX fails bounded with LockBusy,
        //    and succeeds immediately once released.
        store
            .create_grant(CreateFolderGrant {
                owner_id: "local".into(),
                installation_id: "app-1".into(),
                label: "Docs".into(),
                root_path: root.clone(),
                access_mode: FolderAccessMode::ReadOnly,
            })
            .unwrap();
        let held = FlockGuard::acquire(&lock_path, libc::LOCK_EX).unwrap();
        let started = Instant::now();
        let err = store
            .enroll_owner_bounded("local", "enrolled-person", Duration::from_millis(80))
            .unwrap_err();
        assert!(matches!(err, FolderGrantError::LockBusy), "got {err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "bounded wait took too long: {:?}",
            started.elapsed()
        );
        drop(held);

        let moved = store
            .enroll_owner_bounded("local", "enrolled-person", Duration::from_millis(80))
            .unwrap();
        assert_eq!(moved, 1);
        assert!(store.list_records_for_owner("local").unwrap().is_empty());
        assert_eq!(
            store
                .list_records_for_owner("enrolled-person")
                .unwrap()
                .len(),
            1
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
