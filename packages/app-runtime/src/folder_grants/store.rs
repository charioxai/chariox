// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::{FolderGrantError, Result};

/// Access mode granted by the owner for a permanent local folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderAccessMode {
    ReadOnly,
    ReadWrite,
}

impl FolderAccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "read_only" => Ok(Self::ReadOnly),
            "read_write" => Ok(Self::ReadWrite),
            other => Err(FolderGrantError::InvalidGrant(format!(
                "unknown access_mode: {other}"
            ))),
        }
    }
}

/// Lifecycle status of a permanent folder grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderGrantStatus {
    Active,
    Revoked,
}

impl FolderGrantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "active" => Ok(Self::Active),
            "revoked" => Ok(Self::Revoked),
            other => Err(FolderGrantError::InvalidGrant(format!(
                "unknown status: {other}"
            ))),
        }
    }
}

/// Opaque grant summary safe to expose to App workers and SDK results.
/// Never contains host filesystem paths, device IDs, or inode numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderGrantSummary {
    pub grant_id: String,
    pub label: String,
    pub access_mode: FolderAccessMode,
    pub status: FolderGrantStatus,
}

/// Private kernel-owned folder grant record stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderGrantRecord {
    pub grant_id: String,
    pub owner_id: String,
    pub installation_id: String,
    pub label: String,
    pub root_path: PathBuf,
    pub device_id: u64,
    pub inode: u64,
    pub stable_identity: String,
    pub access_mode: FolderAccessMode,
    pub status: FolderGrantStatus,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
}

impl FolderGrantRecord {
    pub fn summary(&self) -> FolderGrantSummary {
        FolderGrantSummary {
            grant_id: self.grant_id.clone(),
            label: self.label.clone(),
            access_mode: self.access_mode,
            status: self.status,
        }
    }
}

pub fn create_table_sql() -> &'static str {
    "CREATE TABLE IF NOT EXISTS app_folder_grants (
        grant_id TEXT PRIMARY KEY,
        owner_id TEXT NOT NULL,
        installation_id TEXT NOT NULL,
        label TEXT NOT NULL,
        root_path TEXT NOT NULL,
        device_id INTEGER NOT NULL,
        inode INTEGER NOT NULL,
        stable_identity TEXT NOT NULL DEFAULT '',
        access_mode TEXT NOT NULL CHECK (access_mode IN ('read_only', 'read_write')),
        status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
        created_at_ms INTEGER NOT NULL,
        revoked_at_ms INTEGER
    );
    CREATE INDEX IF NOT EXISTS idx_app_folder_grants_owner_inst
        ON app_folder_grants (owner_id, installation_id, status);"
}

pub(super) fn configure_connection(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

pub(super) fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(create_table_sql())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_grant(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    label: &str,
    root_path: &Path,
    device_id: u64,
    inode: u64,
    stable_identity: &str,
    access_mode: FolderAccessMode,
) -> Result<FolderGrantRecord> {
    let root_str = root_path.to_str().ok_or_else(|| {
        FolderGrantError::InvalidPath("granted root_path must be valid UTF-8".to_string())
    })?;
    let grant_id = generate_grant_id();
    let created_at_ms = now_ms();
    conn.execute(
        "INSERT INTO app_folder_grants (
            grant_id, owner_id, installation_id, label, root_path,
            device_id, inode, stable_identity, access_mode, status,
            created_at_ms, revoked_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', ?10, NULL)",
        params![
            grant_id,
            owner_id,
            installation_id,
            label,
            root_str,
            device_id as i64,
            inode as i64,
            stable_identity,
            access_mode.as_str(),
            created_at_ms,
        ],
    )?;
    Ok(FolderGrantRecord {
        grant_id,
        owner_id: owner_id.to_string(),
        installation_id: installation_id.to_string(),
        label: label.to_string(),
        root_path: root_path.to_path_buf(),
        device_id,
        inode,
        stable_identity: stable_identity.to_string(),
        access_mode,
        status: FolderGrantStatus::Active,
        created_at_ms,
        revoked_at_ms: None,
    })
}

pub(super) fn list_for_installation(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<FolderGrantRecord>> {
    let mut stmt = conn.prepare(
        "SELECT grant_id, owner_id, installation_id, label, root_path,
                device_id, inode, stable_identity, access_mode, status,
                created_at_ms, revoked_at_ms
         FROM app_folder_grants
         WHERE owner_id = ?1 AND installation_id = ?2
         ORDER BY created_at_ms ASC, grant_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id, installation_id], parse_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn list_for_owner(conn: &Connection, owner_id: &str) -> Result<Vec<FolderGrantRecord>> {
    let mut stmt = conn.prepare(
        "SELECT grant_id, owner_id, installation_id, label, root_path,
                device_id, inode, stable_identity, access_mode, status,
                created_at_ms, revoked_at_ms
         FROM app_folder_grants
         WHERE owner_id = ?1
         ORDER BY created_at_ms ASC, grant_id ASC",
    )?;
    let rows = stmt.query_map(params![owner_id], parse_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(super) fn get_by_id(conn: &Connection, grant_id: &str) -> Result<FolderGrantRecord> {
    conn.query_row(
        "SELECT grant_id, owner_id, installation_id, label, root_path,
                device_id, inode, stable_identity, access_mode, status,
                created_at_ms, revoked_at_ms
         FROM app_folder_grants
         WHERE grant_id = ?1",
        params![grant_id],
        parse_row,
    )
    .optional()?
    .ok_or(FolderGrantError::GrantNotFound)
}

pub(super) fn require_active_for(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
    grant_id: &str,
) -> Result<FolderGrantRecord> {
    let record = conn
        .query_row(
            "SELECT grant_id, owner_id, installation_id, label, root_path,
                    device_id, inode, stable_identity, access_mode, status,
                    created_at_ms, revoked_at_ms
             FROM app_folder_grants
             WHERE grant_id = ?1 AND owner_id = ?2 AND installation_id = ?3",
            params![grant_id, owner_id, installation_id],
            parse_row,
        )
        .optional()?
        .ok_or(FolderGrantError::GrantNotFound)?;
    if record.status != FolderGrantStatus::Active {
        return Err(FolderGrantError::GrantRevoked);
    }
    Ok(record)
}

pub(super) fn revoke(
    conn: &Connection,
    owner_id: &str,
    grant_id: &str,
) -> Result<FolderGrantRecord> {
    let existing = conn
        .query_row(
            "SELECT grant_id, owner_id, installation_id, label, root_path,
                    device_id, inode, stable_identity, access_mode, status,
                    created_at_ms, revoked_at_ms
             FROM app_folder_grants
             WHERE grant_id = ?1 AND owner_id = ?2",
            params![grant_id, owner_id],
            parse_row,
        )
        .optional()?
        .ok_or(FolderGrantError::GrantNotFound)?;
    if existing.status == FolderGrantStatus::Revoked {
        return Ok(existing);
    }
    let revoked_at_ms = now_ms();
    conn.execute(
        "UPDATE app_folder_grants
         SET status = 'revoked', revoked_at_ms = ?1
         WHERE grant_id = ?2 AND owner_id = ?3 AND status = 'active'",
        params![revoked_at_ms, grant_id, owner_id],
    )?;
    get_by_id(conn, grant_id)
}

pub(super) fn revoke_for_installation(
    conn: &Connection,
    owner_id: &str,
    installation_id: &str,
) -> Result<usize> {
    let revoked_at_ms = now_ms();
    let changed = conn.execute(
        "UPDATE app_folder_grants
         SET status = 'revoked', revoked_at_ms = ?1
         WHERE owner_id = ?2 AND installation_id = ?3 AND status = 'active'",
        params![revoked_at_ms, owner_id, installation_id],
    )?;
    Ok(changed)
}

pub(super) fn has_owner_grants(conn: &Connection, owner_id: &str) -> Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM app_folder_grants WHERE owner_id = ?1 LIMIT 1",
            params![owner_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

pub(super) fn enroll_owner(
    conn: &mut Connection,
    old_owner: &str,
    new_owner: &str,
) -> Result<usize> {
    if old_owner == new_owner {
        return Ok(0);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = tx.execute(
        "UPDATE app_folder_grants SET owner_id = ?1 WHERE owner_id = ?2",
        params![new_owner, old_owner],
    )?;
    tx.commit()?;
    Ok(changed)
}

pub(super) fn active_grant_installations(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT owner_id, installation_id
         FROM app_folder_grants
         WHERE status = 'active'
         ORDER BY owner_id ASC, installation_id ASC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit as i64], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn parse_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FolderGrantRecord> {
    let access_mode_str: String = row.get(8)?;
    let status_str: String = row.get(9)?;
    let access_mode = FolderAccessMode::parse(&access_mode_str).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let status = FolderGrantStatus::parse(&status_str).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(FolderGrantRecord {
        grant_id: row.get(0)?,
        owner_id: row.get(1)?,
        installation_id: row.get(2)?,
        label: row.get(3)?,
        root_path: PathBuf::from(row.get::<_, String>(4)?),
        device_id: row.get::<_, i64>(5)? as u64,
        inode: row.get::<_, i64>(6)? as u64,
        stable_identity: row.get(7)?,
        access_mode,
        status,
        created_at_ms: row.get(10)?,
        revoked_at_ms: row.get(11)?,
    })
}

fn generate_grant_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(3 + bytes.len() * 2);
    out.push_str("fg_");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
