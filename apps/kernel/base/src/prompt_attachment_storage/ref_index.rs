// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Indexed managed prompt-attachment reference table, crash-safe pending-deletion queue,
//! and chunked pre-index backfill helpers for `operational.db` and `state.db` (Row 3100).
//!
//! All DDL is purely additive (no `PRAGMA user_version` bump, no altered columns, and only
//! standard built-in SQLite `AFTER DELETE` triggers) so both pre-index state and `v0.1.3`
//! kernels open the databases cleanly.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Transaction};

thread_local! {
    static SCOPED_ATTACHMENT_ROOTS: RefCell<Option<ManagedAttachmentRoots>> =
        const { RefCell::new(None) };
}

pub fn active_attachment_roots() -> ManagedAttachmentRoots {
    SCOPED_ATTACHMENT_ROOTS.with(|slot| {
        slot.borrow()
            .clone()
            .unwrap_or_else(ManagedAttachmentRoots::current)
    })
}

pub fn with_attachment_roots_scope<R>(
    override_roots: Option<&ManagedAttachmentRoots>,
    f: impl FnOnce() -> R,
) -> R {
    struct Guard(Option<ManagedAttachmentRoots>);
    impl Drop for Guard {
        fn drop(&mut self) {
            SCOPED_ATTACHMENT_ROOTS.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }
    let previous = SCOPED_ATTACHMENT_ROOTS.with(|slot| {
        let prev = slot.borrow().clone();
        *slot.borrow_mut() = override_roots.cloned();
        prev
    });
    let _guard = Guard(previous);
    f()
}

use super::{
    collect_managed_attachment_paths_from_json, collect_managed_attachment_paths_from_text,
    json_may_reference_managed_attachment, ManagedAttachmentRoots, INLINE_PROMPT_ATTACHMENT_DIR,
};
use crate::provider::prompt_attachments::PROMPT_UPLOAD_CACHE_RELATIVE_DIR;

pub const BACKFILL_STATE_KEY: &str = "backfill_state";
pub const BACKFILL_COMPLETE: &str = "complete";
pub const BACKFILL_PENDING: &str = "pending";

pub const OWNER_HISTORY_EVENT: &str = "history_event";
pub const OWNER_ARCHIVE_OUTBOX: &str = "archive_outbox";
pub const OWNER_HANDOFF_BRIEF: &str = "handoff_brief";

pub const OWNER_DURABLE_EVENT: &str = "durable_event";
pub const OWNER_OWNER_CHECKPOINT: &str = "owner_checkpoint";
pub const OWNER_CHECKPOINT_ENTITY: &str = "checkpoint_entity";
pub const OWNER_SNAPSHOT: &str = "snapshot";
pub const OWNER_AGENT_TASK: &str = "agent_task";
pub const OWNER_AGENT_INBOX: &str = "agent_inbox";

pub const OPERATIONAL_ATTACHMENT_REF_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS managed_attachment_refs (
    attachment_path TEXT NOT NULL,
    owner_kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    session_id TEXT,
    agent_id TEXT,
    PRIMARY KEY (attachment_path, owner_kind, owner_id)
);
CREATE INDEX IF NOT EXISTS idx_managed_attachment_refs_owner
    ON managed_attachment_refs(owner_kind, owner_id);
CREATE INDEX IF NOT EXISTS idx_managed_attachment_refs_session
    ON managed_attachment_refs(session_id)
    WHERE session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_managed_attachment_refs_agent
    ON managed_attachment_refs(agent_id)
    WHERE agent_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS managed_attachment_index_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_managed_attachment_deletes (
    attachment_path TEXT PRIMARY KEY,
    enqueued_at_ms INTEGER NOT NULL
);

CREATE TRIGGER IF NOT EXISTS trg_history_events_managed_attachment_refs_delete
AFTER DELETE ON history_events
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'history_event' AND owner_id = OLD.event_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_history_archive_outbox_managed_attachment_refs_delete
AFTER DELETE ON history_archive_outbox
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'archive_outbox' AND owner_id = OLD.event_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_history_handoff_briefs_managed_attachment_refs_delete
AFTER DELETE ON history_agent_handoff_briefs
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'handoff_brief'
      AND owner_id = OLD.session_id || ':' || OLD.agent_id;
END;
"#;

pub const DURABLE_ATTACHMENT_REF_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS managed_attachment_refs (
    attachment_path TEXT NOT NULL,
    owner_kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    session_id TEXT,
    agent_id TEXT,
    PRIMARY KEY (attachment_path, owner_kind, owner_id)
);
CREATE INDEX IF NOT EXISTS idx_durable_managed_attachment_refs_owner
    ON managed_attachment_refs(owner_kind, owner_id);
CREATE INDEX IF NOT EXISTS idx_durable_managed_attachment_refs_session
    ON managed_attachment_refs(session_id)
    WHERE session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_durable_managed_attachment_refs_agent
    ON managed_attachment_refs(agent_id)
    WHERE agent_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS managed_attachment_index_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_managed_attachment_deletes (
    attachment_path TEXT PRIMARY KEY,
    enqueued_at_ms INTEGER NOT NULL
);

CREATE TRIGGER IF NOT EXISTS trg_durable_events_managed_attachment_refs_delete
AFTER DELETE ON durable_state_events
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'durable_event' AND owner_id = OLD.event_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_owner_checkpoint_managed_attachment_refs_delete
AFTER DELETE ON durable_state_owner_checkpoint_entities
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'owner_checkpoint'
      AND owner_id = OLD.owner_id || ':' || OLD.entity_kind || ':' || OLD.entity_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_checkpoint_entity_managed_attachment_refs_delete
AFTER DELETE ON durable_state_checkpoint_entities
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'checkpoint_entity'
      AND owner_id = OLD.entity_kind || ':' || OLD.entity_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_snapshots_managed_attachment_refs_delete
AFTER DELETE ON durable_state_snapshots
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'snapshot'
      AND owner_id >= CAST(OLD.snapshot_id AS TEXT) || ':'
      AND owner_id < CAST(OLD.snapshot_id AS TEXT) || ';';
END;
"#;

pub const AGENT_LIFECYCLE_ATTACHMENT_REF_TRIGGERS: &str = r#"
CREATE TRIGGER IF NOT EXISTS trg_agent_tasks_managed_attachment_refs_delete
AFTER DELETE ON agent_tasks
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'agent_task' AND owner_id = OLD.task_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_agent_inbox_managed_attachment_refs_delete
AFTER DELETE ON agent_inbox
BEGIN
    DELETE FROM managed_attachment_refs
    WHERE owner_kind = 'agent_inbox' AND owner_id = CAST(OLD.sequence AS TEXT);
END;
"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackfillChunkProgress {
    pub complete: bool,
    pub rows_scanned: usize,
    pub refs_indexed: usize,
}

pub fn init_backfill_meta_if_absent(
    connection: &Connection,
    has_existing_rows: bool,
) -> rusqlite::Result<()> {
    let existing: Option<String> = connection
        .query_row(
            "SELECT value FROM managed_attachment_index_meta WHERE key = ?1",
            [BACKFILL_STATE_KEY],
            |row| row.get(0),
        )
        .optional()?;
    if existing.is_none() {
        let initial = if has_existing_rows {
            BACKFILL_PENDING
        } else {
            BACKFILL_COMPLETE
        };
        connection.execute(
            "INSERT OR IGNORE INTO managed_attachment_index_meta (key, value) VALUES (?1, ?2)",
            params![BACKFILL_STATE_KEY, initial],
        )?;
    }
    Ok(())
}

pub fn is_backfill_complete(connection: &Connection) -> rusqlite::Result<bool> {
    let value: Option<String> = connection
        .query_row(
            "SELECT value FROM managed_attachment_index_meta WHERE key = ?1",
            [BACKFILL_STATE_KEY],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.as_deref() == Some(BACKFILL_COMPLETE))
}

pub fn mark_backfill_complete(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO managed_attachment_index_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![BACKFILL_STATE_KEY, BACKFILL_COMPLETE],
    )?;
    Ok(())
}

pub fn read_backfill_cursor(connection: &Connection, key: &str) -> rusqlite::Result<i64> {
    let value: Option<String> = connection
        .query_row(
            "SELECT value FROM managed_attachment_index_meta WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value
        .and_then(|raw| raw.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0))
}

pub fn write_backfill_cursor(
    connection: &Connection,
    key: &str,
    cursor: i64,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO managed_attachment_index_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, cursor.to_string()],
    )?;
    Ok(())
}

pub fn read_backfill_text_cursor(
    connection: &Connection,
    key: &str,
) -> rusqlite::Result<Option<String>> {
    connection
        .query_row(
            "SELECT value FROM managed_attachment_index_meta WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
}

pub fn write_backfill_text_cursor(
    connection: &Connection,
    key: &str,
    cursor: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO managed_attachment_index_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, cursor],
    )?;
    Ok(())
}

pub fn insert_refs_for_paths(
    connection: &Connection,
    owner_kind: &str,
    owner_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    paths: &BTreeSet<PathBuf>,
) -> rusqlite::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let mut stmt = connection.prepare_cached(
        "INSERT OR IGNORE INTO managed_attachment_refs (
            attachment_path, owner_kind, owner_id, session_id, agent_id
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut inserted = 0usize;
    for path in paths {
        if let Some(raw) = path.to_str() {
            inserted += stmt.execute(params![raw, owner_kind, owner_id, session_id, agent_id])?;
        }
    }
    Ok(inserted)
}

pub fn delete_refs_for_owner(
    connection: &Connection,
    owner_kind: &str,
    owner_id: &str,
) -> rusqlite::Result<usize> {
    let mut stmt = connection.prepare_cached(
        "DELETE FROM managed_attachment_refs WHERE owner_kind = ?1 AND owner_id = ?2",
    )?;
    stmt.execute(params![owner_kind, owner_id])
}

pub fn index_refs_from_json(
    connection: &Connection,
    owner_kind: &str,
    owner_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    json: &str,
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<usize> {
    if !json_may_reference_managed_attachment(json) {
        return Ok(0);
    }
    let mut paths = BTreeSet::new();
    collect_managed_attachment_paths_from_json(json, roots, &mut paths);
    insert_refs_for_paths(
        connection, owner_kind, owner_id, session_id, agent_id, &paths,
    )
}

pub fn replace_refs_from_json(
    connection: &Connection,
    owner_kind: &str,
    owner_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    json: &str,
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<usize> {
    delete_refs_for_owner(connection, owner_kind, owner_id)?;
    index_refs_from_json(
        connection, owner_kind, owner_id, session_id, agent_id, json, roots,
    )
}

pub fn replace_refs_from_text(
    connection: &Connection,
    owner_kind: &str,
    owner_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    text: &str,
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<usize> {
    delete_refs_for_owner(connection, owner_kind, owner_id)?;
    if !json_may_reference_managed_attachment(text) {
        return Ok(0);
    }
    let mut paths = BTreeSet::new();
    collect_managed_attachment_paths_from_text(text, roots, &mut paths);
    insert_refs_for_paths(
        connection, owner_kind, owner_id, session_id, agent_id, &paths,
    )
}

/// Extracts `(session_id, agent_id)` hints from a durable JSON object when the caller
/// does not already carry both columns directly.
pub fn extract_scope_from_durable_json(
    kind_or_entity: &str,
    subject_or_entity_id: Option<&str>,
    json: &str,
) -> (Option<String>, Option<String>) {
    let mut session_id = None;
    let mut agent_id = None;
    if kind_or_entity == "sessions" || kind_or_entity.starts_with("session.") {
        session_id = subject_or_entity_id.map(str::to_string);
    } else if kind_or_entity == "agents" || kind_or_entity.starts_with("agent.") {
        agent_id = subject_or_entity_id.map(str::to_string);
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json) {
        if session_id.is_none() {
            session_id = value
                .get("session_id")
                .or_else(|| value.get("room_id"))
                .or_else(|| value.get("session").and_then(|s| s.get("id")))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        if agent_id.is_none() {
            agent_id = value
                .get("agent_id")
                .or_else(|| value.get("agent").and_then(|a| a.get("id")))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
    (session_id, agent_id)
}

/// Indexes a `durable_state_snapshots` payload per embedded session/agent item so
/// `session_id` lookup works even when a snapshot contains multiple Rooms.
pub fn replace_snapshot_refs_from_json(
    connection: &Connection,
    snapshot_id: i64,
    payload_json: &str,
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<usize> {
    let prefix_lo = format!("{snapshot_id}:");
    let prefix_hi = format!("{snapshot_id};");
    connection.execute(
        "DELETE FROM managed_attachment_refs
         WHERE owner_kind = ?1 AND owner_id >= ?2 AND owner_id < ?3",
        params![OWNER_SNAPSHOT, prefix_lo, prefix_hi],
    )?;
    if !json_may_reference_managed_attachment(payload_json) {
        return Ok(0);
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_json) else {
        return Ok(0);
    };
    let mut inserted = 0usize;
    let mut covered_paths = BTreeSet::new();
    let mut item_seq = 0usize;
    if let Some(obj) = value.as_object() {
        for (key, id_field, is_agent) in [
            ("sessions", "id", false),
            ("agents", "session_id", true),
            ("held_ended_turns", "session_id", false),
        ] {
            if let Some(arr) = obj.get(key).and_then(serde_json::Value::as_array) {
                for item in arr {
                    let Ok(item_json) = serde_json::to_string(item) else {
                        continue;
                    };
                    if !json_may_reference_managed_attachment(&item_json) {
                        continue;
                    }
                    let mut paths = BTreeSet::new();
                    collect_managed_attachment_paths_from_json(&item_json, roots, &mut paths);
                    if paths.is_empty() {
                        continue;
                    }
                    let session_id = item
                        .get(id_field)
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty());
                    let agent_id = if is_agent {
                        item.get("id").and_then(serde_json::Value::as_str)
                    } else {
                        item.get("agent_id").and_then(serde_json::Value::as_str)
                    }
                    .filter(|s| !s.is_empty());
                    item_seq += 1;
                    let item_owner = format!("{snapshot_id}:{key}:{item_seq}");
                    covered_paths.extend(paths.iter().cloned());
                    inserted += insert_refs_for_paths(
                        connection,
                        OWNER_SNAPSHOT,
                        &item_owner,
                        session_id,
                        agent_id,
                        &paths,
                    )?;
                }
            }
        }
    }
    // Capture any remaining attachment reference outside those three arrays.
    let mut all_paths = BTreeSet::new();
    collect_managed_attachment_paths_from_json(payload_json, roots, &mut all_paths);
    let remainder: BTreeSet<PathBuf> = all_paths
        .into_iter()
        .filter(|path| !covered_paths.contains(path))
        .collect();
    if !remainder.is_empty() {
        let global_owner = format!("{snapshot_id}:other");
        inserted += insert_refs_for_paths(
            connection,
            OWNER_SNAPSHOT,
            &global_owner,
            None,
            None,
            &remainder,
        )?;
    }
    Ok(inserted)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PendingAttachmentDelete {
    pub path: PathBuf,
    pub enqueued_at_ms: i64,
}

/// Atomically copies every attachment path currently indexed for `session_id` or `agent_ids`
/// into `pending_managed_attachment_deletes` BEFORE the session's rows are deleted.
/// On conflict, monotonically bumps `enqueued_at_ms` so an in-flight reaper holding an older
/// version cannot wipe this newer pending deletion (CAS clear prevents ABA leaks).
pub fn enqueue_session_pending_deletes_in(
    tx: &Transaction<'_>,
    session_id: &str,
    agent_ids: &[String],
    now_ms: u64,
) -> rusqlite::Result<usize> {
    let mut enqueued = tx.execute(
        "INSERT INTO pending_managed_attachment_deletes (attachment_path, enqueued_at_ms)
         SELECT DISTINCT attachment_path, ?1
         FROM managed_attachment_refs
         WHERE session_id = ?2
         ON CONFLICT(attachment_path) DO UPDATE
         SET enqueued_at_ms = MAX(enqueued_at_ms + 1, excluded.enqueued_at_ms)",
        params![now_ms as i64, session_id],
    )?;
    for agent_id in agent_ids {
        enqueued += tx.execute(
            "INSERT INTO pending_managed_attachment_deletes (attachment_path, enqueued_at_ms)
             SELECT DISTINCT attachment_path, ?1
             FROM managed_attachment_refs
             WHERE agent_id = ?2
             ON CONFLICT(attachment_path) DO UPDATE
             SET enqueued_at_ms = MAX(enqueued_at_ms + 1, excluded.enqueued_at_ms)",
            params![now_ms as i64, agent_id.as_str()],
        )?;
    }
    Ok(enqueued)
}

pub fn enqueue_pending_delete_paths(
    connection: &Connection,
    paths: &BTreeSet<PathBuf>,
    now_ms: u64,
) -> rusqlite::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let mut stmt = connection.prepare_cached(
        "INSERT INTO pending_managed_attachment_deletes (attachment_path, enqueued_at_ms)
         VALUES (?1, ?2)
         ON CONFLICT(attachment_path) DO UPDATE
         SET enqueued_at_ms = MAX(enqueued_at_ms + 1, excluded.enqueued_at_ms)",
    )?;
    let mut enqueued = 0usize;
    for path in paths {
        if let Some(raw) = path.to_str() {
            enqueued += stmt.execute(params![raw, now_ms as i64])?;
        }
    }
    Ok(enqueued)
}

pub fn list_pending_delete_paths(
    connection: &Connection,
    limit: usize,
) -> rusqlite::Result<Vec<PendingAttachmentDelete>> {
    let mut stmt = connection.prepare_cached(
        "SELECT attachment_path, enqueued_at_ms
         FROM pending_managed_attachment_deletes
         ORDER BY enqueued_at_ms ASC, attachment_path ASC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit.clamp(1, 512) as i64], |row| {
        Ok(PendingAttachmentDelete {
            path: PathBuf::from(row.get::<_, String>(0)?),
            enqueued_at_ms: row.get::<_, i64>(1)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn clear_pending_delete_paths(
    connection: &Connection,
    entries: &[PendingAttachmentDelete],
) -> rusqlite::Result<usize> {
    if entries.is_empty() {
        return Ok(0);
    }
    let mut stmt = connection.prepare_cached(
        "DELETE FROM pending_managed_attachment_deletes
         WHERE attachment_path = ?1 AND enqueued_at_ms = ?2",
    )?;
    let mut removed = 0usize;
    for entry in entries {
        if let Some(raw) = entry.path.to_str() {
            removed += stmt.execute(params![raw, entry.enqueued_at_ms])?;
        }
    }
    Ok(removed)
}

/// Single-key indexed lookup on `managed_attachment_refs(attachment_path, ...)`.
/// Never scans `history_events` or `durable_state_events`.
pub fn is_attachment_referenced(connection: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let Some(raw) = path.to_str() else {
        return Ok(false);
    };
    let mut stmt = connection.prepare_cached(
        "SELECT EXISTS(
            SELECT 1 FROM managed_attachment_refs WHERE attachment_path = ?1 LIMIT 1
         )",
    )?;
    stmt.query_row([raw], |row| row.get(0))
}

pub fn collect_session_indexed_paths(
    connection: &Connection,
    session_id: &str,
    agent_ids: &[String],
) -> rusqlite::Result<BTreeSet<PathBuf>> {
    let mut out = BTreeSet::new();
    {
        let mut stmt = connection.prepare_cached(
            "SELECT DISTINCT attachment_path FROM managed_attachment_refs WHERE session_id = ?1",
        )?;
        let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
        for row in rows {
            out.insert(PathBuf::from(row?));
        }
    }
    for agent_id in agent_ids {
        let mut stmt = connection.prepare_cached(
            "SELECT DISTINCT attachment_path FROM managed_attachment_refs WHERE agent_id = ?1",
        )?;
        let rows = stmt.query_map([agent_id.as_str()], |row| row.get::<_, String>(0))?;
        for row in rows {
            out.insert(PathBuf::from(row?));
        }
    }
    Ok(out)
}

pub fn attachment_marker_needles() -> (&'static str, &'static str) {
    (
        INLINE_PROMPT_ATTACHMENT_DIR,
        PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
    )
}
