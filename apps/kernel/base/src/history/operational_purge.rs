// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540) + Rows 3105/3146: deletes all operational history rows, search-index
//! entries, archive outbox copies, handoff briefs, and leased projection tool state belonging to
//! one deleted conversation, and truncates `operational.db-wal`.
//!
//! Purging runs in bounded chunks (`HISTORY_PURGE_CHUNK_ROWS`) with `PRAGMA secure_delete=ON`
//! kept enabled, holding `public_history` and `connection` locks for under 20 ms even on a
//! 3+ GiB database with 10,000+ large rows, and yielding between chunks whenever a concurrent
//! agent append is waiting.
//!
//! Only tables that hold conversation words (or derived FTS/projection state for those
//! deleted rows) are touched. Accounting tables such as `pending_leased_accounting`
//! and lease/compaction IDs are never deleted here.
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use super::OperationalHistoryStore;
use crate::error::DaemonError;

/// Maximum primary/auxiliary rows removed per SQLite transaction in one purge step.
/// Sized so even 24 KB rows with `PRAGMA secure_delete=ON` commit well within 20 ms on a 3+ GiB DB.
pub const HISTORY_PURGE_CHUNK_ROWS: usize = 20;

const WAL_TRUNCATE_STRICT_BUSY_TIMEOUT: Duration = Duration::from_millis(250);
const WAL_TRUNCATE_BACKGROUND_BUSY_TIMEOUT: Duration = Duration::from_millis(10);
const OPERATIONAL_SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalTruncateMode {
    /// Foreground small-Room delete or explicit re-delete by ID: wait up to 250 ms and return an
    /// explicit error naming `operational.db-wal` if a reader still holds it.
    StrictForeground,
    /// Background drainer: never block writers; if a writer is waiting or a reader holds the WAL
    /// beyond 10 ms, leave `more_remaining = true` so the drainer yields and retries cleanly.
    BackgroundNonBlocking,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryPurgeStats {
    pub deleted_events: usize,
    pub deleted_auxiliary_rows: usize,
}

impl HistoryPurgeStats {
    pub fn total_rows(&self) -> usize {
        self.deleted_events + self.deleted_auxiliary_rows
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryPurgeStep {
    pub stats: HistoryPurgeStats,
    pub more_remaining: bool,
    pub wal_busy: bool,
    pub lock_held_ms: u64,
}

fn table_exists(tx: &Transaction<'_>, name: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn table_has_any_row(tx: &Transaction<'_>, name: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {name} LIMIT 1)"),
        [],
        |row| row.get(0),
    )
}

fn projection_prefix_bounds(session_id: &str) -> (String, String) {
    // ':' is ASCII 0x3A; ';' is ASCII 0x3B, giving an exact primary-key range scan on projection_id.
    (format!("{session_id}:"), format!("{session_id};"))
}

fn purge_error(session_id: Option<&str>, operation: &'static str, message: String) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: session_id.map(str::to_string),
        operation,
        message,
    }
}

fn checkpoint_wal_passive_nonblocking(connection: &Connection) -> Option<(i64, i64, i64)> {
    // Never wait on any active reader or writer: drains completed WAL frames in small pieces
    // between purge chunks so the final TRUNCATE stays tiny and fast.
    let _ = connection.busy_timeout(Duration::from_millis(0));
    let status = connection
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .ok();
    let _ = connection.busy_timeout(OPERATIONAL_SQLITE_BUSY_TIMEOUT);
    status
}

fn truncate_wal(
    connection: &Connection,
    session_id: Option<&str>,
    busy_timeout: Duration,
) -> Result<bool, DaemonError> {
    let _ = connection.busy_timeout(busy_timeout);
    let checkpoint = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    });
    let _ = connection.busy_timeout(OPERATIONAL_SQLITE_BUSY_TIMEOUT);
    let (busy, _log, _checkpointed) = checkpoint.map_err(|error| {
        purge_error(
            session_id,
            "truncate operational history write-ahead file",
            error.to_string(),
        )
    })?;
    Ok(busy == 0)
}

fn truncate_wal_strict(
    connection: &Connection,
    session_id: Option<&str>,
) -> Result<(), DaemonError> {
    if truncate_wal(connection, session_id, WAL_TRUNCATE_STRICT_BUSY_TIMEOUT)? {
        return Ok(());
    }
    Err(purge_error(
        session_id,
        "truncate operational history write-ahead file",
        "operational.db-wal could not be truncated while another reader held it (busy=1); delete it again once no reader is active".to_string(),
    ))
}

/// Deletes up to `budget` rows from `history_events` matching `column = value`, first clearing
/// any `history_archive_outbox` entries linked by those exact `event_id`s when the outbox is
/// non-empty. Deleting from `history_events` fires `public_history_source_delete` ->
/// `public_history_delete`, which removes matching `public_history`, `public_history_fts`,
/// and `public_history_member` rows automatically.
fn delete_history_events_chunk(
    tx: &Transaction<'_>,
    session_id: &str,
    column: &str,
    value: &str,
    has_outbox: bool,
    budget: usize,
) -> Result<(usize, usize), DaemonError> {
    let limit = i64::try_from(budget).unwrap_or(i64::MAX);
    let mut deleted_aux = 0usize;
    if has_outbox {
        deleted_aux += tx
            .execute(
                &format!(
                    "DELETE FROM history_archive_outbox
                     WHERE event_id IN (
                         SELECT event_id FROM history_events
                         WHERE {column} = ?1
                         ORDER BY sequence ASC
                         LIMIT ?2
                     )"
                ),
                params![value, limit],
            )
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete history archive outbox chunk",
                    error.to_string(),
                )
            })?;
    }
    let deleted_events = tx
        .execute(
            &format!(
                "DELETE FROM history_events
                 WHERE rowid IN (
                     SELECT rowid FROM history_events
                     WHERE {column} = ?1
                     ORDER BY sequence ASC
                     LIMIT ?2
                 )"
            ),
            params![value, limit],
        )
        .map_err(|error| {
            purge_error(
                Some(session_id),
                "delete session history events chunk",
                error.to_string(),
            )
        })?;
    Ok((deleted_events, deleted_aux))
}

impl OperationalHistoryStore {
    /// Executes one bounded purge chunk (at most `chunk_limit` rows) for `session_id` and
    /// `agent_ids`. Releases `public_history` and the SQLite connection after committing the
    /// chunk. Runs `PRAGMA wal_checkpoint(PASSIVE)` non-blockingly between chunks when no writer
    /// waits, and runs `PRAGMA wal_checkpoint(TRUNCATE)` only on the final chunk according to
    /// `wal_mode`.
    pub fn purge_session_history_step(
        &self,
        session_id: &str,
        agent_ids: &[String],
        chunk_limit: usize,
        wal_mode: WalTruncateMode,
    ) -> Result<HistoryPurgeStep, DaemonError> {
        let chunk_limit = chunk_limit.max(1);
        let public_guard = self.lock_public_history()?;
        let lock_started = Instant::now();
        self.flush_public_history_appends_locked()?;
        let mut connection = self.connection.lock().map_err(|error| {
            purge_error(
                Some(session_id),
                "lock operational history store",
                error.to_string(),
            )
        })?;
        // Guarantee secure_delete=ON on every purge write so freed cells and pages are zeroed.
        connection
            .execute_batch("PRAGMA secure_delete = ON;")
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "enable secure_delete for operational history purge",
                    error.to_string(),
                )
            })?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "begin operational history purge",
                    error.to_string(),
                )
            })?;

        let mut remaining_budget = chunk_limit;
        let mut deleted_events = 0usize;
        let mut deleted_auxiliary_rows = 0usize;
        let mut hit_budget = false;

        // 1. Clear leased_projection_* rows for this session BEFORE deleting history_events so
        //    the `history_projection_prune` trigger cannot repopulate pending keys/tools.
        let (proj_start, proj_end) = projection_prefix_bounds(session_id);
        for table in [
            "leased_projection_cursors",
            "leased_projection_pending_keys",
            "leased_projection_tools",
        ] {
            if table_exists(&tx, table).map_err(|error| {
                purge_error(
                    Some(session_id),
                    "inspect projection table",
                    error.to_string(),
                )
            })? {
                let removed = tx
                    .execute(
                        &format!(
                            "DELETE FROM {table}
                             WHERE rowid IN (
                                 SELECT rowid FROM {table}
                                 WHERE projection_id >= ?1 AND projection_id < ?2
                                 LIMIT ?3
                             )"
                        ),
                        params![
                            proj_start.as_str(),
                            proj_end.as_str(),
                            i64::try_from(remaining_budget).unwrap_or(i64::MAX),
                        ],
                    )
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete leased projection rows",
                            error.to_string(),
                        )
                    })?;
                deleted_auxiliary_rows += removed;
                remaining_budget = remaining_budget.saturating_sub(removed);
                if remaining_budget == 0 {
                    hit_budget = true;
                    break;
                }
            }
        }

        let has_outbox = if !hit_budget {
            table_has_any_row(&tx, "history_archive_outbox").map_err(|error| {
                purge_error(
                    Some(session_id),
                    "inspect history archive outbox",
                    error.to_string(),
                )
            })?
        } else {
            false
        };

        // 2. Delete primary history_events rows in bounded chunks (triggers cascade to
        //    public_history, public_history_fts, and public_history_member).
        if !hit_budget {
            let (ev, aux) = delete_history_events_chunk(
                &tx,
                session_id,
                "session_id",
                session_id,
                has_outbox,
                remaining_budget,
            )?;
            deleted_events += ev;
            deleted_auxiliary_rows += aux;
            remaining_budget = remaining_budget.saturating_sub(ev);
            if remaining_budget == 0 {
                hit_budget = true;
            }
        }

        if !hit_budget {
            for agent_id in agent_ids {
                let (ev, aux) = delete_history_events_chunk(
                    &tx,
                    session_id,
                    "agent_id",
                    agent_id,
                    has_outbox,
                    remaining_budget,
                )?;
                deleted_events += ev;
                deleted_auxiliary_rows += aux;
                remaining_budget = remaining_budget.saturating_sub(ev);
                if remaining_budget == 0 {
                    hit_budget = true;
                    break;
                }
            }
        }

        // 3. Once history_events is drained for this session and its agents, clear any remaining
        //    outbox rows, unreferenced public_history rows (and FTS/member via triggers),
        //    retention/revision rows, and handoff briefs.
        if !hit_budget && has_outbox {
            let removed = tx
                .execute(
                    "DELETE FROM history_archive_outbox
                     WHERE rowid IN (
                         SELECT rowid FROM history_archive_outbox
                         WHERE json_valid(event_json)
                           AND json_extract(event_json, '$.session_id') = ?1
                         LIMIT ?2
                     )",
                    params![
                        session_id,
                        i64::try_from(remaining_budget).unwrap_or(i64::MAX),
                    ],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete history archive outbox by session",
                        error.to_string(),
                    )
                })?;
            deleted_auxiliary_rows += removed;
            remaining_budget = remaining_budget.saturating_sub(removed);
            if remaining_budget == 0 {
                hit_budget = true;
            }
            if !hit_budget {
                for agent_id in agent_ids {
                    let removed = tx
                        .execute(
                            "DELETE FROM history_archive_outbox
                             WHERE rowid IN (
                                 SELECT rowid FROM history_archive_outbox
                                 WHERE json_valid(event_json)
                                   AND json_extract(event_json, '$.agent_id') = ?1
                                 LIMIT ?2
                             )",
                            params![
                                agent_id.as_str(),
                                i64::try_from(remaining_budget).unwrap_or(i64::MAX),
                            ],
                        )
                        .map_err(|error| {
                            purge_error(
                                Some(session_id),
                                "delete history archive outbox by agent",
                                error.to_string(),
                            )
                        })?;
                    deleted_auxiliary_rows += removed;
                    remaining_budget = remaining_budget.saturating_sub(removed);
                    if remaining_budget == 0 {
                        hit_budget = true;
                        break;
                    }
                }
            }
        }

        if !hit_budget {
            let removed = tx
                .execute(
                    "DELETE FROM public_history
                     WHERE sequence IN (
                         SELECT sequence FROM public_history
                         WHERE session_id = ?1
                         LIMIT ?2
                     )",
                    params![
                        session_id,
                        i64::try_from(remaining_budget).unwrap_or(i64::MAX),
                    ],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete public history by session",
                        error.to_string(),
                    )
                })?;
            deleted_auxiliary_rows += removed;
            remaining_budget = remaining_budget.saturating_sub(removed);
            if remaining_budget == 0 {
                hit_budget = true;
            }
        }

        if !hit_budget {
            for agent_id in agent_ids {
                let removed = tx
                    .execute(
                        "DELETE FROM public_history
                         WHERE sequence IN (
                             SELECT sequence FROM public_history
                             WHERE agent_id = ?1
                             LIMIT ?2
                         )",
                        params![
                            agent_id.as_str(),
                            i64::try_from(remaining_budget).unwrap_or(i64::MAX),
                        ],
                    )
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete public history by agent",
                            error.to_string(),
                        )
                    })?;
                deleted_auxiliary_rows += removed;
                remaining_budget = remaining_budget.saturating_sub(removed);
                if remaining_budget == 0 {
                    hit_budget = true;
                    break;
                }
            }
        }

        if !hit_budget {
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM public_history_retention WHERE session_id = ?1",
                    [session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete public history retention",
                        error.to_string(),
                    )
                })?;
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM public_history_revision WHERE session_id = ?1",
                    [session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete public history revision",
                        error.to_string(),
                    )
                })?;
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM history_agent_handoff_briefs WHERE session_id = ?1",
                    [session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete handoff briefs by session",
                        error.to_string(),
                    )
                })?;
            for agent_id in agent_ids {
                deleted_auxiliary_rows += tx
                    .execute(
                        "DELETE FROM history_agent_handoff_briefs WHERE agent_id = ?1",
                        [agent_id.as_str()],
                    )
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete handoff briefs by agent",
                            error.to_string(),
                        )
                    })?;
            }
        }

        tx.commit().map_err(|error| {
            purge_error(
                Some(session_id),
                "commit operational history purge",
                error.to_string(),
            )
        })?;
        self.rows_rewritten();
        let mut lock_held_ms = lock_started.elapsed().as_millis() as u64;
        // Drop `public_history` BEFORE any WAL checkpoint so waiting appends can enqueue at once.
        drop(public_guard);

        let mut more_remaining = hit_budget;
        let mut wal_busy = false;
        if hit_budget {
            // Drain completed WAL frames in small non-blocking pieces only when no writer waits.
            if !self.has_waiting_appends() {
                let _ = checkpoint_wal_passive_nonblocking(&connection);
            }
        } else {
            match wal_mode {
                WalTruncateMode::StrictForeground => {
                    truncate_wal_strict(&connection, Some(session_id))?;
                }
                WalTruncateMode::BackgroundNonBlocking => {
                    if self.has_waiting_appends() {
                        more_remaining = true;
                        wal_busy = true;
                    } else {
                        // First copy WAL frames with PASSIVE (never takes SQLite writer lock) so
                        // TRUNCATE only resets the already-checkpointed WAL in < 1 ms, and skip
                        // TRUNCATE altogether if an active reader currently holds an older frame.
                        let passive = checkpoint_wal_passive_nonblocking(&connection);
                        let reader_holding_frames =
                            passive.is_some_and(|(busy, log, checkpointed)| {
                                busy != 0 || (log > 0 && checkpointed < log)
                            });
                        if reader_holding_frames || self.has_waiting_appends() {
                            more_remaining = true;
                            wal_busy = true;
                        } else {
                            let truncate_started = Instant::now();
                            let truncated = truncate_wal(
                                &connection,
                                Some(session_id),
                                WAL_TRUNCATE_BACKGROUND_BUSY_TIMEOUT,
                            )?;
                            lock_held_ms =
                                lock_held_ms.max(truncate_started.elapsed().as_millis() as u64);
                            if !truncated {
                                more_remaining = true;
                                wal_busy = true;
                            }
                        }
                    }
                }
            }
        }

        Ok(HistoryPurgeStep {
            stats: HistoryPurgeStats {
                deleted_events,
                deleted_auxiliary_rows,
            },
            more_remaining,
            wal_busy,
            lock_held_ms,
        })
    }

    /// Strict foreground WAL truncation for a small deleted Room whose rows are already drained.
    pub fn truncate_wal_strict_for_session(&self, session_id: &str) -> Result<(), DaemonError> {
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                Some(session_id),
                "lock operational history store",
                error.to_string(),
            )
        })?;
        truncate_wal_strict(&connection, Some(session_id))
    }

    /// Deletes every word-bearing operational history row, FTS search entry, archive outbox
    /// entry, handoff brief, and leased projection tool/cursor row for `session_id` (and
    /// `agent_ids`), zeroes freed pages via `PRAGMA secure_delete=ON`, invalidates cached
    /// ranges for that Room, and truncates `operational.db-wal`.
    pub fn purge_session_history(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<HistoryPurgeStats, DaemonError> {
        let mut total = HistoryPurgeStats::default();
        loop {
            while self.has_waiting_appends() {
                std::thread::yield_now();
            }
            let step = self.purge_session_history_step(
                session_id,
                agent_ids,
                HISTORY_PURGE_CHUNK_ROWS,
                WalTruncateMode::StrictForeground,
            )?;
            total.deleted_events += step.stats.deleted_events;
            total.deleted_auxiliary_rows += step.stats.deleted_auxiliary_rows;
            if !step.more_remaining {
                return Ok(total);
            }
            std::thread::yield_now();
        }
    }
}
