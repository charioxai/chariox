//! Owner-approved permanent folder grants (`FILES-FOLDER-01`).
//!
//! Host paths are private kernel state and are never exposed to App workers or
//! returned in [`FolderGrantSummary`]. Every list/read/write routes through
//! held directory descriptors opened with `O_NOFOLLOW | O_DIRECTORY` and
//! verified against the grant's pinned `(st_dev, st_ino, stable_identity)`.

mod fs_broker;
mod store;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

pub use fs_broker::{
    open_verified_root, FolderEntry, FolderEntryKind, FolderQuotas, PinnedRootDir,
};
pub use store::{
    create_table_sql, FolderAccessMode, FolderGrantRecord, FolderGrantStatus, FolderGrantSummary,
};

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
    #[error("INVALID_GRANT: {0}")]
    InvalidGrant(String),
    #[error("DATABASE_ERROR: {0}")]
    Database(#[from] rusqlite::Error),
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
            Self::InvalidGrant(_) => "INVALID_GRANT",
            Self::Database(_) => "DATABASE_ERROR",
            Self::Io(_) => "IO_ERROR",
        }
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

/// Durable SQLite-backed store + object-bound filesystem broker for `FILES-FOLDER-01`.
#[derive(Clone)]
pub struct FolderGrantStore {
    conn: Arc<Mutex<Connection>>,
    quotas: FolderQuotas,
    written_bytes: Arc<Mutex<std::collections::HashMap<String, u64>>>,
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
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            quotas,
            written_bytes: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
    }

    /// Opens an in-memory store (convenient for isolated unit tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        store::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            quotas: FolderQuotas::default(),
            written_bytes: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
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

    /// Marks a grant revoked in SQLite (idempotent if already revoked).
    pub fn revoke(&self, owner_id: &str, grant_id: &str) -> Result<FolderGrantRecord> {
        let conn = self.conn.lock().expect("folder grant mutex poisoned");
        store::revoke(&conn, owner_id, grant_id)
    }

    /// Revokes all grants belonging to an installation (e.g. on uninstall or capability removal).
    pub fn revoke_for_installation(&self, owner_id: &str, installation_id: &str) -> Result<usize> {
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
    /// re-checking grant status and root `(st_dev, st_ino)` at the publication boundary before `renameat`.
    pub fn write_file(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<()> {
        self.write_file_with_hook(owner_id, installation_id, grant_id, rel_path, bytes, || {
            Ok(())
        })
    }

    /// Internal/testable variant exposing a pre-publication hook to prove revocation fences
    /// before `renameat` cancel the write with zero side effects.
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
        let root = fs_broker::open_verified_root(&record)?;
        let res = root.write_file_atomic(rel_path, bytes, || {
            before_publish()?;
            // Single ordered publication boundary: re-check grant is still Active and
            // root directory identity still matches right before renameat.
            let fresh = self.require_active(owner_id, installation_id, grant_id)?;
            if fresh.access_mode != FolderAccessMode::ReadWrite {
                return Err(FolderGrantError::ReadOnlyGrant);
            }
            fs_broker::verify_root_path_identity(&fresh)
        });
        if res.is_err() {
            let mut totals = self
                .written_bytes
                .lock()
                .expect("written_bytes mutex poisoned");
            if let Some(entry) = totals.get_mut(grant_id) {
                *entry = entry.saturating_sub(len);
            }
        }
        res
    }

    /// Removes a regular file inside a `read_write` granted folder via `unlinkat`,
    /// fencing grant status and root identity before unlinking.
    pub fn remove_file(
        &self,
        owner_id: &str,
        installation_id: &str,
        grant_id: &str,
        rel_path: &str,
    ) -> Result<()> {
        let record = self.require_active(owner_id, installation_id, grant_id)?;
        if record.access_mode != FolderAccessMode::ReadWrite {
            return Err(FolderGrantError::ReadOnlyGrant);
        }
        let root = fs_broker::open_verified_root(&record)?;
        fs_broker::verify_root_path_identity(&record)?;
        root.remove_file(rel_path)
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
