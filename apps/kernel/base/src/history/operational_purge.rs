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
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::OperationalHistoryStore;
use crate::error::DaemonError;
use crate::prompt_attachment_storage::{
    collect_managed_attachment_paths_from_json, collect_managed_attachment_paths_from_text,
    ManagedAttachmentRoots, INLINE_PROMPT_ATTACHMENT_DIR,
};
use crate::provider::prompt_attachments::PROMPT_UPLOAD_CACHE_RELATIVE_DIR;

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

    /// Collects exact managed prompt-attachment paths referenced by rows belonging to
    /// `session_id` (or `agent_ids`) in `operational.db`, prior to deleting those rows.
    pub fn collect_session_managed_attachment_paths(
        &self,
        session_id: &str,
        agent_ids: &[String],
        roots: &ManagedAttachmentRoots,
    ) -> Result<BTreeSet<PathBuf>, DaemonError> {
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                Some(session_id),
                "lock operational history store for attachment lookup",
                error.to_string(),
            )
        })?;
        let mut out = BTreeSet::new();
        let read_err = |op: &'static str, error: rusqlite::Error| {
            purge_error(Some(session_id), op, error.to_string())
        };
        let collect_json =
            |sql: &str, param: &str, out: &mut BTreeSet<PathBuf>| -> Result<(), DaemonError> {
                let mut stmt = connection
                    .prepare(sql)
                    .map_err(|error| read_err("prepare history attachment query", error))?;
                let rows = stmt
                    .query_map(
                        rusqlite::params![
                            param,
                            INLINE_PROMPT_ATTACHMENT_DIR,
                            PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
                        ],
                        |row| row.get::<_, String>(0),
                    )
                    .map_err(|error| read_err("query history attachment rows", error))?;
                for row in rows {
                    let blob =
                        row.map_err(|error| read_err("read history attachment row", error))?;
                    collect_managed_attachment_paths_from_json(&blob, roots, out);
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
             WHERE (event_id IN (SELECT event_id FROM history_events WHERE session_id = ?1)
                    OR (json_valid(event_json) AND json_extract(event_json, '$.session_id') = ?1))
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
                 WHERE (event_id IN (SELECT event_id FROM history_events WHERE agent_id = ?1)
                        OR (json_valid(event_json) AND json_extract(event_json, '$.agent_id') = ?1))
                   AND (instr(event_json, ?2) > 0 OR instr(event_json, ?3) > 0)",
                agent_id,
                &mut out,
            )?;
        }

        let mut collect_briefs = |sql: &str, param: &str| -> Result<(), DaemonError> {
            let mut stmt = connection
                .prepare(sql)
                .map_err(|error| read_err("prepare handoff brief attachment query", error))?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        param,
                        INLINE_PROMPT_ATTACHMENT_DIR,
                        PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
                    ],
                    |row| row.get::<_, String>(0),
                )
                .map_err(|error| read_err("query handoff brief attachment rows", error))?;
            for row in rows {
                let text = row.map_err(|error| read_err("read handoff brief row", error))?;
                collect_managed_attachment_paths_from_text(&text, roots, &mut out);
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

    /// Collects exact managed prompt-attachment paths still referenced by ANY remaining row
    /// in `operational.db` (other Rooms, forwarded messages, handoff briefs).
    pub fn collect_remaining_managed_attachment_paths(
        &self,
        roots: &ManagedAttachmentRoots,
    ) -> Result<BTreeSet<PathBuf>, DaemonError> {
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let connection = self.connection.lock().map_err(|error| {
            purge_error(
                None,
                "lock operational history store for remaining attachments",
                error.to_string(),
            )
        })?;
        let mut out = BTreeSet::new();
        let read_err =
            |op: &'static str, error: rusqlite::Error| purge_error(None, op, error.to_string());
        for sql in [
            "SELECT event_json FROM history_events
             WHERE instr(event_json, ?1) > 0 OR instr(event_json, ?2) > 0",
            "SELECT event_json FROM history_archive_outbox
             WHERE instr(event_json, ?1) > 0 OR instr(event_json, ?2) > 0",
        ] {
            let mut stmt = connection
                .prepare(sql)
                .map_err(|error| read_err("prepare remaining history attachment query", error))?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        INLINE_PROMPT_ATTACHMENT_DIR,
                        PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
                    ],
                    |row| row.get::<_, String>(0),
                )
                .map_err(|error| read_err("query remaining history attachments", error))?;
            for row in rows {
                let blob =
                    row.map_err(|error| read_err("read remaining history attachment row", error))?;
                collect_managed_attachment_paths_from_json(&blob, roots, &mut out);
            }
        }
        let mut stmt = connection
            .prepare(
                "SELECT brief FROM history_agent_handoff_briefs
                 WHERE instr(brief, ?1) > 0 OR instr(brief, ?2) > 0",
            )
            .map_err(|error| read_err("prepare remaining brief attachment query", error))?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    INLINE_PROMPT_ATTACHMENT_DIR,
                    PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
                ],
                |row| row.get::<_, String>(0),
            )
            .map_err(|error| read_err("query remaining brief attachments", error))?;
        for row in rows {
            let text =
                row.map_err(|error| read_err("read remaining brief attachment row", error))?;
            collect_managed_attachment_paths_from_text(&text, roots, &mut out);
        }
        Ok(out)
    }
}
