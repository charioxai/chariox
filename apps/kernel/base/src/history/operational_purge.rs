// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540): deletes all operational history rows, search-index entries,
//! archive outbox copies, handoff briefs, and leased projection tool state belonging to
//! one deleted conversation, and truncates `operational.db-wal`.
//!
//! Only tables that hold conversation words (or derived FTS/projection state for those
//! deleted rows) are touched. Accounting tables such as `pending_leased_accounting`
//! and lease/compaction IDs are never deleted here.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::OperationalHistoryStore;
use crate::error::DaemonError;
use crate::prompt_attachment_storage::ref_index::{
    self, BackfillChunkProgress, PendingAttachmentDelete, OWNER_ARCHIVE_OUTBOX,
    OWNER_HANDOFF_BRIEF, OWNER_HISTORY_EVENT,
};
use crate::prompt_attachment_storage::{
    collect_managed_attachment_paths_from_json, collect_managed_attachment_paths_from_text,
    ManagedAttachmentRoots,
};

const CURSOR_HISTORY_EVENTS: &str = "cursor_history_events_rowid";
const CURSOR_ARCHIVE_OUTBOX: &str = "cursor_archive_outbox_rowid";
const CURSOR_HANDOFF_BRIEF_SESSION: &str = "cursor_handoff_briefs_session_id";
const CURSOR_HANDOFF_BRIEF_AGENT: &str = "cursor_handoff_briefs_agent_id";
const BACKFILL_STAGE_KEY: &str = "backfill_stage";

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

        // 0. Durably record candidate managed attachment paths BEFORE deleting any rows so a
        //    crash or restart after commit still finishes unlinking unreferenced files.
        let now_ms = super::unix_epoch_ms();
        ref_index::enqueue_session_pending_deletes_in(&tx, session_id, agent_ids, now_ms).map_err(
            |error| {
                purge_error(
                    Some(session_id),
                    "enqueue session attachment cleanup",
                    error.to_string(),
                )
            },
        )?;
        if !ref_index::is_backfill_complete(&tx).map_err(|error| {
            purge_error(
                Some(session_id),
                "check attachment index state",
                error.to_string(),
            )
        })? {
            let roots = self.attachment_roots();
            let preindex = collect_preindex_session_paths_in(&tx, session_id, agent_ids, &roots)
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "collect pre-index session attachments",
                        error.to_string(),
                    )
                })?;
            ref_index::enqueue_pending_delete_paths(&tx, &preindex, now_ms).map_err(|error| {
                purge_error(
                    Some(session_id),
                    "enqueue pre-index session attachment cleanup",
                    error.to_string(),
                )
            })?;
        }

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
                     WHERE event_id IN (SELECT event_id FROM history_events WHERE agent_id = ?1)
                        OR (json_valid(event_json) AND json_extract(event_json, '$.agent_id') = ?1)",
                    [agent_id.as_str()],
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
                     WHERE sequence IN (SELECT sequence FROM public_history WHERE agent_id = ?1)
                        OR event_ref IN (SELECT event_id FROM history_events WHERE agent_id = ?1)",
                    [agent_id.as_str()],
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
                    "DELETE FROM history_events WHERE agent_id = ?1",
                    [agent_id.as_str()],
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
        for agent_id in agent_ids {
            deleted_auxiliary_rows += tx
                .execute(
                    "DELETE FROM public_history WHERE agent_id = ?1",
                    [agent_id.as_str()],
                )
                .map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "delete public history by agent",
                        error.to_string(),
                    )
                })?;
        }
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

    pub fn is_managed_attachment_index_ready(&self) -> Result<bool, DaemonError> {
        let connection = self.lock_read_connection(None)?;
        ref_index::is_backfill_complete(&connection).map_err(|error| {
            purge_error(
                None,
                "read operational history attachment index state",
                error.to_string(),
            )
        })
    }

    /// Single-key indexed check against `managed_attachment_refs` on a read-only connection.
    /// Never scans `history_events` and never takes the writer or `public_history` lock.
    pub fn is_managed_attachment_referenced(&self, path: &Path) -> Result<bool, DaemonError> {
        let connection = self.lock_read_connection(None)?;
        ref_index::is_attachment_referenced(&connection, path).map_err(|error| {
            purge_error(
                None,
                "check operational history attachment reference",
                error.to_string(),
            )
        })
    }

    pub fn list_pending_managed_attachment_deletes(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingAttachmentDelete>, DaemonError> {
        let connection = self.lock_read_connection(None)?;
        ref_index::list_pending_delete_paths(&connection, limit).map_err(|error| {
            purge_error(
                None,
                "list pending operational history attachment deletes",
                error.to_string(),
            )
        })
    }

    pub fn enqueue_pending_managed_attachment_deletes(
        &self,
        paths: &BTreeSet<PathBuf>,
    ) -> Result<usize, DaemonError> {
        if paths.is_empty() {
            return Ok(0);
        }
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                None,
                "lock operational history store for pending attachment deletes",
                error.to_string(),
            )
        })?;
        ref_index::enqueue_pending_delete_paths(&connection, paths, super::unix_epoch_ms()).map_err(
            |error| {
                purge_error(
                    None,
                    "enqueue pending operational history attachment deletes",
                    error.to_string(),
                )
            },
        )
    }

    pub fn clear_pending_managed_attachment_deletes(
        &self,
        entries: &[PendingAttachmentDelete],
    ) -> Result<usize, DaemonError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                None,
                "lock operational history store to clear pending attachment deletes",
                error.to_string(),
            )
        })?;
        ref_index::clear_pending_delete_paths(&connection, entries).map_err(|error| {
            purge_error(
                None,
                "clear pending operational history attachment deletes",
                error.to_string(),
            )
        })
    }

    /// Flushes queued async operational history appends from a background task without
    /// acquiring `public_history_lock`.
    pub fn flush_pending_appends_for_cleanup(&self) -> Result<(), DaemonError> {
        self.await_history_write(self.enqueue_history_records(Vec::new())?)
    }

    /// Advances pre-index backfill by at most `chunk_size` rows, reading via a read-only
    /// connection, parsing outside all SQLite locks, and committing indexed references in
    /// one short write transaction.
    pub fn backfill_managed_attachment_refs_chunk(
        &self,
        chunk_size: usize,
    ) -> Result<BackfillChunkProgress, DaemonError> {
        let limit = chunk_size.clamp(1, 1000) as i64;
        let (needle_a, needle_b) = ref_index::attachment_marker_needles();
        let (stage, cursor) = {
            let reader = self.lock_read_connection(None)?;
            if ref_index::is_backfill_complete(&reader).map_err(|error| {
                purge_error(None, "read attachment backfill state", error.to_string())
            })? {
                return Ok(BackfillChunkProgress {
                    complete: true,
                    rows_scanned: 0,
                    refs_indexed: 0,
                });
            }
            let stage = ref_index::read_backfill_cursor(&reader, BACKFILL_STAGE_KEY)
                .map_err(|error| purge_error(None, "read backfill stage", error.to_string()))?;
            let cursor = match stage {
                0 => ref_index::read_backfill_cursor(&reader, CURSOR_HISTORY_EVENTS).map_err(
                    |error| purge_error(None, "read backfill cursor", error.to_string()),
                )?,
                1 => ref_index::read_backfill_cursor(&reader, CURSOR_ARCHIVE_OUTBOX).map_err(
                    |error| purge_error(None, "read backfill cursor", error.to_string()),
                )?,
                _ => 0,
            };
            (stage, cursor)
        };

        type HistoryEventBackfillRow =
            (i64, String, Option<String>, Option<String>, Option<String>);
        let roots = self.attachment_roots();
        match stage {
            0 => {
                // Stage 0: history_events in bounded rowid order (read-only connection).
                let rows: Vec<HistoryEventBackfillRow> = {
                    let reader = self.lock_read_connection(None)?;
                    let mut stmt = reader
                        .prepare_cached(
                            "SELECT rowid,
                                    event_id,
                                    session_id,
                                    agent_id,
                                    CASE
                                      WHEN instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0
                                      THEN event_json
                                      ELSE NULL
                                    END
                             FROM history_events
                             WHERE rowid > ?1
                             ORDER BY rowid ASC
                             LIMIT ?4",
                        )
                        .map_err(|error| {
                            purge_error(None, "prepare history backfill chunk", error.to_string())
                        })?;
                    let mapped = stmt
                        .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, Option<String>>(2)?,
                                row.get::<_, Option<String>>(3)?,
                                row.get::<_, Option<String>>(4)?,
                            ))
                        })
                        .map_err(|error| {
                            purge_error(None, "query history backfill chunk", error.to_string())
                        })?;
                    mapped
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|error| {
                            purge_error(None, "read history backfill chunk", error.to_string())
                        })?
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut extracted = Vec::new();
                for (_rowid, event_id, session_id, agent_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            extracted.push((event_id, session_id, agent_id, json, paths));
                        }
                    }
                }
                let mut connection = self.connection.lock().map_err(|error| {
                    purge_error(None, "lock history for backfill commit", error.to_string())
                })?;
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|error| {
                        purge_error(None, "begin history backfill commit", error.to_string())
                    })?;
                let mut refs_indexed = 0usize;
                for (event_id, session_id, agent_id, scanned_json, paths) in &extracted {
                    // Re-verify row existence and freshness inside the write tx so a Room delete
                    // or in-place replacement between read and commit cannot leave phantom refs.
                    let current_json: Option<String> = tx
                        .query_row(
                            "SELECT event_json FROM history_events WHERE event_id = ?1",
                            [event_id.as_str()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            purge_error(None, "verify history backfill row", error.to_string())
                        })?;
                    let Some(current_json) = current_json else {
                        continue;
                    };
                    if current_json == *scanned_json {
                        refs_indexed += ref_index::insert_refs_for_paths(
                            &tx,
                            OWNER_HISTORY_EVENT,
                            event_id,
                            session_id.as_deref(),
                            agent_id.as_deref(),
                            paths,
                        )
                        .map_err(|error| {
                            purge_error(None, "insert backfilled history refs", error.to_string())
                        })?;
                    } else {
                        refs_indexed += ref_index::replace_refs_from_json(
                            &tx,
                            OWNER_HISTORY_EVENT,
                            event_id,
                            session_id.as_deref(),
                            agent_id.as_deref(),
                            &current_json,
                            &roots,
                        )
                        .map_err(|error| {
                            purge_error(None, "sync backfilled history refs", error.to_string())
                        })?;
                    }
                }
                ref_index::write_backfill_cursor(&tx, CURSOR_HISTORY_EVENTS, next_cursor).map_err(
                    |error| purge_error(None, "save history backfill cursor", error.to_string()),
                )?;
                if (rows_scanned as i64) < limit {
                    ref_index::write_backfill_cursor(&tx, BACKFILL_STAGE_KEY, 1).map_err(
                        |error| purge_error(None, "advance backfill stage", error.to_string()),
                    )?;
                }
                tx.commit().map_err(|error| {
                    purge_error(None, "commit history backfill chunk", error.to_string())
                })?;
                Ok(BackfillChunkProgress {
                    complete: false,
                    rows_scanned,
                    refs_indexed,
                })
            }
            1 => {
                // Stage 1: history_archive_outbox in bounded rowid order.
                let rows: Vec<(i64, String, Option<String>)> = {
                    let reader = self.lock_read_connection(None)?;
                    let mut stmt = reader
                        .prepare_cached(
                            "SELECT rowid,
                                    event_id,
                                    CASE
                                      WHEN instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0
                                      THEN event_json
                                      ELSE NULL
                                    END
                             FROM history_archive_outbox
                             WHERE rowid > ?1
                             ORDER BY rowid ASC
                             LIMIT ?4",
                        )
                        .map_err(|error| {
                            purge_error(None, "prepare outbox backfill chunk", error.to_string())
                        })?;
                    let mapped = stmt
                        .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, Option<String>>(2)?,
                            ))
                        })
                        .map_err(|error| {
                            purge_error(None, "query outbox backfill chunk", error.to_string())
                        })?;
                    mapped
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|error| {
                            purge_error(None, "read outbox backfill chunk", error.to_string())
                        })?
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut extracted = Vec::new();
                for (_rowid, event_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            let (session_id, agent_id) =
                                ref_index::extract_scope_from_durable_json("", None, &json);
                            extracted.push((event_id, session_id, agent_id, json, paths));
                        }
                    }
                }
                let mut connection = self.connection.lock().map_err(|error| {
                    purge_error(None, "lock outbox for backfill commit", error.to_string())
                })?;
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|error| {
                        purge_error(None, "begin outbox backfill commit", error.to_string())
                    })?;
                let mut refs_indexed = 0usize;
                for (event_id, session_id, agent_id, scanned_json, paths) in &extracted {
                    let current_json: Option<String> = tx
                        .query_row(
                            "SELECT event_json FROM history_archive_outbox WHERE event_id = ?1",
                            [event_id.as_str()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            purge_error(None, "verify outbox backfill row", error.to_string())
                        })?;
                    let Some(current_json) = current_json else {
                        continue;
                    };
                    if current_json == *scanned_json {
                        refs_indexed += ref_index::insert_refs_for_paths(
                            &tx,
                            OWNER_ARCHIVE_OUTBOX,
                            event_id,
                            session_id.as_deref(),
                            agent_id.as_deref(),
                            paths,
                        )
                        .map_err(|error| {
                            purge_error(None, "insert backfilled outbox refs", error.to_string())
                        })?;
                    } else {
                        refs_indexed += ref_index::replace_refs_from_json(
                            &tx,
                            OWNER_ARCHIVE_OUTBOX,
                            event_id,
                            session_id.as_deref(),
                            agent_id.as_deref(),
                            &current_json,
                            &roots,
                        )
                        .map_err(|error| {
                            purge_error(None, "sync backfilled outbox refs", error.to_string())
                        })?;
                    }
                }
                ref_index::write_backfill_cursor(&tx, CURSOR_ARCHIVE_OUTBOX, next_cursor).map_err(
                    |error| purge_error(None, "save outbox backfill cursor", error.to_string()),
                )?;
                if (rows_scanned as i64) < limit {
                    ref_index::write_backfill_cursor(&tx, BACKFILL_STAGE_KEY, 2).map_err(
                        |error| purge_error(None, "advance backfill stage", error.to_string()),
                    )?;
                }
                tx.commit().map_err(|error| {
                    purge_error(None, "commit outbox backfill chunk", error.to_string())
                })?;
                Ok(BackfillChunkProgress {
                    complete: false,
                    rows_scanned,
                    refs_indexed,
                })
            }
            _ => {
                // Stage 2: history_agent_handoff_briefs (WITHOUT ROWID) in PRIMARY KEY (session_id, agent_id) order.
                let rows: Vec<(String, String, Option<String>)> = {
                    let reader = self.lock_read_connection(None)?;
                    let last_session =
                        ref_index::read_backfill_text_cursor(&reader, CURSOR_HANDOFF_BRIEF_SESSION)
                            .map_err(|error| {
                                purge_error(None, "read brief session cursor", error.to_string())
                            })?;
                    let last_agent =
                        ref_index::read_backfill_text_cursor(&reader, CURSOR_HANDOFF_BRIEF_AGENT)
                            .map_err(|error| {
                            purge_error(None, "read brief agent cursor", error.to_string())
                        })?;
                    let has_cursor = if last_session.is_some() && last_agent.is_some() {
                        1i64
                    } else {
                        0i64
                    };
                    let cursor_session = last_session.unwrap_or_default();
                    let cursor_agent = last_agent.unwrap_or_default();
                    let mut stmt = reader
                        .prepare_cached(
                            "SELECT session_id,
                                    agent_id,
                                    CASE
                                      WHEN instr(brief, ?4) > 0 OR instr(brief, ?5) > 0
                                      THEN brief
                                      ELSE NULL
                                    END
                             FROM history_agent_handoff_briefs
                             WHERE (?1 = 0 OR session_id > ?2 OR (session_id = ?2 AND agent_id > ?3))
                             ORDER BY session_id ASC, agent_id ASC
                             LIMIT ?6",
                        )
                        .map_err(|error| {
                            purge_error(None, "prepare brief backfill chunk", error.to_string())
                        })?;
                    let mapped = stmt
                        .query_map(
                            params![
                                has_cursor,
                                cursor_session,
                                cursor_agent,
                                needle_a,
                                needle_b,
                                limit
                            ],
                            |row| {
                                Ok((
                                    row.get::<_, String>(0)?,
                                    row.get::<_, String>(1)?,
                                    row.get::<_, Option<String>>(2)?,
                                ))
                            },
                        )
                        .map_err(|error| {
                            purge_error(None, "query brief backfill chunk", error.to_string())
                        })?;
                    mapped
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|error| {
                            purge_error(None, "read brief backfill chunk", error.to_string())
                        })?
                };
                let rows_scanned = rows.len();
                let next_key = rows.last().map(|r| (r.0.clone(), r.1.clone()));
                let mut extracted = Vec::new();
                for (session_id, agent_id, maybe_brief) in rows {
                    if let Some(brief) = maybe_brief {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_text(&brief, &roots, &mut paths);
                        if !paths.is_empty() {
                            extracted.push((session_id, agent_id, brief, paths));
                        }
                    }
                }
                let mut connection = self.connection.lock().map_err(|error| {
                    purge_error(None, "lock briefs for backfill commit", error.to_string())
                })?;
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|error| {
                        purge_error(None, "begin briefs backfill commit", error.to_string())
                    })?;
                let mut refs_indexed = 0usize;
                for (session_id, agent_id, scanned_brief, paths) in &extracted {
                    let current_brief: Option<String> = tx
                        .query_row(
                            "SELECT brief FROM history_agent_handoff_briefs
                             WHERE session_id = ?1 AND agent_id = ?2",
                            params![session_id.as_str(), agent_id.as_str()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            purge_error(None, "verify brief backfill row", error.to_string())
                        })?;
                    let Some(current_brief) = current_brief else {
                        continue;
                    };
                    let owner_id = format!("{session_id}:{agent_id}");
                    if current_brief == *scanned_brief {
                        refs_indexed += ref_index::insert_refs_for_paths(
                            &tx,
                            OWNER_HANDOFF_BRIEF,
                            &owner_id,
                            Some(session_id.as_str()),
                            Some(agent_id.as_str()),
                            paths,
                        )
                        .map_err(|error| {
                            purge_error(None, "insert backfilled brief refs", error.to_string())
                        })?;
                    } else {
                        refs_indexed += ref_index::replace_refs_from_text(
                            &tx,
                            OWNER_HANDOFF_BRIEF,
                            &owner_id,
                            Some(session_id.as_str()),
                            Some(agent_id.as_str()),
                            &current_brief,
                            &roots,
                        )
                        .map_err(|error| {
                            purge_error(None, "sync backfilled brief refs", error.to_string())
                        })?;
                    }
                }
                if let Some((last_session, last_agent)) = next_key {
                    ref_index::write_backfill_text_cursor(
                        &tx,
                        CURSOR_HANDOFF_BRIEF_SESSION,
                        &last_session,
                    )
                    .map_err(|error| {
                        purge_error(None, "save briefs session cursor", error.to_string())
                    })?;
                    ref_index::write_backfill_text_cursor(
                        &tx,
                        CURSOR_HANDOFF_BRIEF_AGENT,
                        &last_agent,
                    )
                    .map_err(|error| {
                        purge_error(None, "save briefs agent cursor", error.to_string())
                    })?;
                }
                let complete = (rows_scanned as i64) < limit;
                if complete {
                    ref_index::mark_backfill_complete(&tx).map_err(|error| {
                        purge_error(None, "mark history backfill complete", error.to_string())
                    })?;
                }
                tx.commit().map_err(|error| {
                    purge_error(None, "commit briefs backfill chunk", error.to_string())
                })?;
                Ok(BackfillChunkProgress {
                    complete,
                    rows_scanned,
                    refs_indexed,
                })
            }
        }
    }
}

/// Session-scoped pre-index fallback used ONLY if a Room is deleted before the one-time
/// background backfill finishes. Uses session_id / agent_id indexes (never a whole-table scan).
fn collect_preindex_session_paths_in(
    tx: &Transaction<'_>,
    session_id: &str,
    agent_ids: &[String],
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<BTreeSet<PathBuf>> {
    let mut out = BTreeSet::new();
    let (needle_a, needle_b) = ref_index::attachment_marker_needles();
    let collect_json =
        |sql: &str, param: &str, out: &mut BTreeSet<PathBuf>| -> rusqlite::Result<()> {
            let mut stmt = tx.prepare(sql)?;
            let rows = stmt.query_map(params![param, needle_a, needle_b], |row| {
                row.get::<_, String>(0)
            })?;
            for row in rows {
                collect_managed_attachment_paths_from_json(&row?, roots, out);
            }
            Ok(())
        };
    collect_json(
        "SELECT event_json FROM history_events
         WHERE session_id = ?1
           AND (instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0)",
        session_id,
        &mut out,
    )?;
    collect_json(
        "SELECT event_json FROM history_archive_outbox
         WHERE event_id IN (SELECT event_id FROM history_events WHERE session_id = ?1)
           AND (instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0)",
        session_id,
        &mut out,
    )?;
    for agent_id in agent_ids {
        collect_json(
            "SELECT event_json FROM history_events
             WHERE agent_id = ?1
               AND (instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0)",
            agent_id,
            &mut out,
        )?;
        collect_json(
            "SELECT event_json FROM history_archive_outbox
             WHERE event_id IN (SELECT event_id FROM history_events WHERE agent_id = ?1)
               AND (instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0)",
            agent_id,
            &mut out,
        )?;
    }
    let mut collect_briefs = |sql: &str, param: &str| -> rusqlite::Result<()> {
        let mut stmt = tx.prepare(sql)?;
        let rows = stmt.query_map(params![param, needle_a, needle_b], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            collect_managed_attachment_paths_from_text(&row?, roots, &mut out);
        }
        Ok(())
    };
    collect_briefs(
        "SELECT brief FROM history_agent_handoff_briefs
         WHERE session_id = ?1
           AND (instr(brief, ?2) > 0 OR instr(brief, ?3) > 0)",
        session_id,
    )?;
    for agent_id in agent_ids {
        collect_briefs(
            "SELECT brief FROM history_agent_handoff_briefs
             WHERE agent_id = ?1
               AND (instr(brief, ?2) > 0 OR instr(brief, ?3) > 0)",
            agent_id,
        )?;
    }
    Ok(out)
}
