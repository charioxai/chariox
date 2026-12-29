// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540): deletes all operational history rows, search-index entries,
//! archive outbox copies, handoff briefs, and leased projection tool state belonging to
//! one deleted conversation, and truncates `operational.db-wal`.
//!
//! Only tables that hold conversation words (or derived FTS/projection state for those
//! deleted rows) are touched. Accounting tables such as `pending_leased_accounting`
//! and lease/compaction IDs are never deleted here.
use std::time::Duration;

use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use super::OperationalHistoryStore;
use crate::error::DaemonError;

const WAL_TRUNCATE_BUSY_TIMEOUT: Duration = Duration::from_millis(250);
const OPERATIONAL_SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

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

fn table_exists(tx: &Transaction<'_>, name: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn escape_like_prefix(session_id: &str) -> String {
    let mut escaped = String::with_capacity(session_id.len() + 2);
    for ch in session_id.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push_str(":%");
    escaped
}

fn purge_error(session_id: Option<&str>, operation: &'static str, message: String) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: session_id.map(str::to_string),
        operation,
        message,
    }
}

fn truncate_wal_strict(
    connection: &Connection,
    session_id: Option<&str>,
) -> Result<(), DaemonError> {
    // Bound the checkpoint wait so a long-lived reader never stalls DeleteSession for tens of
    // seconds; if busy, fail clearly so the caller can delete the conversation ID again.
    let _ = connection.busy_timeout(WAL_TRUNCATE_BUSY_TIMEOUT);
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
    if busy == 0 {
        return Ok(());
    }
    Err(purge_error(
        session_id,
        "truncate operational history write-ahead file",
        format!(
            "operational.db-wal could not be truncated while another reader held it (busy={busy}); delete it again once no reader is active"
        ),
    ))
}

impl OperationalHistoryStore {
    /// Deletes every word-bearing operational history row, FTS search entry, archive outbox
    /// entry, handoff brief, and leased projection tool/cursor row for `session_id` (and
    /// `agent_ids`), zeroes freed pages via `PRAGMA secure_delete=ON`, invalidates cached
    /// ranges, and truncates `operational.db-wal`.
    pub fn purge_session_history(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<HistoryPurgeStats, DaemonError> {
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let mut connection = self.connection.lock().map_err(|error| {
            purge_error(
                Some(session_id),
                "lock operational history store",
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
        let mut deleted_auxiliary_rows = 0usize;

        // 1. Clear leased_projection_cursors / pending_keys / tools (tools.state_json holds tool
        //    call payloads) for this session BEFORE deleting history_events so the
        //    `history_projection_prune` trigger cannot repopulate pending keys/tools.
        let projection_prefix = escape_like_prefix(session_id);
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
                deleted_auxiliary_rows += tx
                    .execute(
                        &format!("DELETE FROM {table} WHERE projection_id LIKE ?1 ESCAPE '\\'"),
                        [projection_prefix.as_str()],
                    )
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete leased projection rows",
                            error.to_string(),
                        )
                    })?;
            }
        }

        // 2. Delete archive outbox rows for this session/agents (holds full event_json copies).
        deleted_auxiliary_rows += tx
            .execute(
                "DELETE FROM history_archive_outbox
                 WHERE event_id IN (SELECT event_id FROM history_events WHERE session_id = ?1)
                    OR (json_valid(event_json) AND json_extract(event_json, '$.session_id') = ?1)",
                [session_id],
            )
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete history archive outbox by session",
                    error.to_string(),
                )
            })?;
        for agent_id in agent_ids {
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM history_archive_outbox
                     WHERE event_id IN (
                         SELECT event_id FROM history_events
                         WHERE agent_id = ?1 AND (session_id IS NULL OR session_id = ?2)
                     )
                        OR (
                            json_valid(event_json)
                            AND json_extract(event_json, '$.agent_id') = ?1
                            AND (
                                json_extract(event_json, '$.session_id') IS NULL
                                OR json_extract(event_json, '$.session_id') = ?2
                            )
                        )",
                    params![agent_id.as_str(), session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete history archive outbox by agent",
                        error.to_string(),
                    )
                })?;
        }

        // 3. Delete public_history_member rows strictly by THIS session's / agents' sequences
        //    and event_refs BEFORE deleting public_history/history_events (no whole-table NOT IN).
        deleted_auxiliary_rows += tx
            .execute(
                "DELETE FROM public_history_member
                 WHERE sequence IN (SELECT sequence FROM public_history WHERE session_id = ?1)
                    OR event_ref IN (SELECT event_id FROM history_events WHERE session_id = ?1)",
                [session_id],
            )
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete public history members by session",
                    error.to_string(),
                )
            })?;
        for agent_id in agent_ids {
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM public_history_member
                     WHERE event_ref IN (
                         SELECT event_id FROM history_events
                         WHERE agent_id = ?1 AND (session_id IS NULL OR session_id = ?2)
                     )",
                    params![agent_id.as_str(), session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete public history members by agent",
                        error.to_string(),
                    )
                })?;
        }

        // 4. Delete primary history_events rows (triggers cascade to public_history & public_history_fts).
        let mut deleted_events = tx
            .execute(
                "DELETE FROM history_events WHERE session_id = ?1",
                [session_id],
            )
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete session history events",
                    error.to_string(),
                )
            })?;
        for agent_id in agent_ids {
            deleted_events += tx
                .execute(
                    "DELETE FROM history_events
                     WHERE agent_id = ?1 AND (session_id IS NULL OR session_id = ?2)",
                    params![agent_id.as_str(), session_id],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete agent history events",
                        error.to_string(),
                    )
                })?;
        }

        // 5. Delete any remaining public_history rows (triggers delete from public_history_fts),
        //    derived retention/revision rows inserted by public_history_source_delete, and
        //    handoff briefs (which hold prose conversation summaries).
        deleted_auxiliary_rows += tx
            .execute(
                "DELETE FROM public_history WHERE session_id = ?1",
                [session_id],
            )
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete public history by session",
                    error.to_string(),
                )
            })?;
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

        tx.commit().map_err(|error| {
            purge_error(
                Some(session_id),
                "commit operational history purge",
                error.to_string(),
            )
        })?;
        self.rows_rewritten();
        truncate_wal_strict(&connection, Some(session_id))?;
        Ok(HistoryPurgeStats {
            deleted_events,
            deleted_auxiliary_rows,
        })
    }

    /// Returns true if any word-bearing row remains in operational history for `session_id` or
    /// `agent_ids`.
    pub fn has_session_history_rows(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<bool, DaemonError> {
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                Some(session_id),
                "lock operational history store",
                error.to_string(),
            )
        })?;
        let query_exists = |sql: &str, param: &str| -> Result<bool, DaemonError> {
            connection
                .query_row(sql, [param], |row| row.get(0))
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "check remaining operational history rows",
                        error.to_string(),
                    )
                })
        };
        for sql in [
            "SELECT EXISTS(SELECT 1 FROM history_events WHERE session_id = ?1 LIMIT 1)",
            "SELECT EXISTS(SELECT 1 FROM public_history WHERE session_id = ?1 LIMIT 1)",
            "SELECT EXISTS(SELECT 1 FROM history_agent_handoff_briefs WHERE session_id = ?1 LIMIT 1)",
        ] {
            if query_exists(sql, session_id)? {
                return Ok(true);
            }
        }
        for agent_id in agent_ids {
            for sql in [
                "SELECT EXISTS(SELECT 1 FROM history_events WHERE agent_id = ?1 LIMIT 1)",
                "SELECT EXISTS(SELECT 1 FROM public_history WHERE agent_id = ?1 LIMIT 1)",
                "SELECT EXISTS(SELECT 1 FROM history_agent_handoff_briefs WHERE agent_id = ?1 LIMIT 1)",
            ] {
                if query_exists(sql, agent_id)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
