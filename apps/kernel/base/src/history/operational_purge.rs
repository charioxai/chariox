// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540): deletes all operational history rows, search-index entries,
//! archive outbox copies, handoff briefs, projection bookkeeping, and write-ahead frames
//! for a deleted conversation, and cleans leftovers from previously deleted conversations
//! on startup in crash-safe bounded chunks.
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use super::OperationalHistoryStore;
use crate::error::DaemonError;

const ORPHAN_CHUNK_ROWS: usize = 500;
const WAL_TRUNCATE_ATTEMPTS: usize = 20;
const WAL_TRUNCATE_RETRY_DELAY: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryPurgeStats {
    pub deleted_events: usize,
    pub deleted_auxiliary_rows: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryOrphanPurgeOutcome {
    pub purged_sessions: usize,
    pub purged_rows: usize,
    pub has_more: bool,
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
    let mut last_busy = 0i64;
    for attempt in 0..WAL_TRUNCATE_ATTEMPTS {
        let (busy, _log, _checkpointed): (i64, i64, i64) = connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| {
                purge_error(
                    session_id,
                    "truncate operational history write-ahead file",
                    error.to_string(),
                )
            })?;
        if busy == 0 {
            return Ok(());
        }
        last_busy = busy;
        if attempt + 1 < WAL_TRUNCATE_ATTEMPTS {
            std::thread::sleep(WAL_TRUNCATE_RETRY_DELAY);
        }
    }
    Err(purge_error(
        session_id,
        "truncate operational history write-ahead file",
        format!(
            "operational.db-wal could not be truncated while another reader held it (busy={last_busy}); leftover write-ahead frames remain until the next checkpoint or restart"
        ),
    ))
}

fn delete_session_satellite_rows(
    tx: &Transaction<'_>,
    session_id: &str,
    agent_ids: &[String],
) -> rusqlite::Result<usize> {
    let mut removed = 0usize;
    let projection_prefix = escape_like_prefix(session_id);
    for table in [
        "leased_projection_cursors",
        "leased_projection_pending_keys",
        "leased_projection_tools",
    ] {
        if table_exists(tx, table)? {
            removed += tx.execute(
                &format!("DELETE FROM {table} WHERE projection_id LIKE ?1 ESCAPE '\\'"),
                [projection_prefix.as_str()],
            )?;
        }
    }
    removed += tx.execute(
        "DELETE FROM history_archive_outbox
         WHERE json_valid(event_json) AND json_extract(event_json, '$.session_id') = ?1",
        [session_id],
    )?;
    for agent_id in agent_ids {
        removed += tx.execute(
            "DELETE FROM history_archive_outbox
             WHERE json_valid(event_json) AND json_extract(event_json, '$.agent_id') = ?1",
            [agent_id.as_str()],
        )?;
    }
    removed += tx.execute(
        "DELETE FROM public_history WHERE session_id = ?1",
        [session_id],
    )?;
    for agent_id in agent_ids {
        removed += tx.execute(
            "DELETE FROM public_history WHERE agent_id = ?1",
            [agent_id.as_str()],
        )?;
    }
    removed += tx.execute(
        "DELETE FROM public_history_retention WHERE session_id = ?1",
        [session_id],
    )?;
    removed += tx.execute(
        "DELETE FROM public_history_revision WHERE session_id = ?1",
        [session_id],
    )?;
    removed += tx.execute(
        "DELETE FROM public_history_member
         WHERE sequence NOT IN (SELECT sequence FROM public_history)",
        [],
    )?;
    for table in [
        "history_agent_handoff_briefs",
        "history_session_markers",
        "history_answered_provider_sessions",
        "history_agent_compaction_observations",
        "history_agent_compaction_reloads",
        "history_agent_compaction_boundaries",
        "remote_lease_context_pending",
        "remote_lease_recreated",
        "pending_leased_accounting",
    ] {
        if table_exists(tx, table)? {
            removed += tx.execute(
                &format!("DELETE FROM {table} WHERE session_id = ?1"),
                [session_id],
            )?;
        }
    }
    for agent_id in agent_ids {
        for table in [
            "history_agent_handoff_briefs",
            "history_answered_provider_sessions",
            "history_agent_compaction_observations",
            "history_agent_compaction_reloads",
            "history_agent_compaction_boundaries",
            "remote_lease_context_pending",
            "remote_lease_recreated",
            "pending_leased_accounting",
        ] {
            if table_exists(tx, table)? {
                removed += tx.execute(
                    &format!("DELETE FROM {table} WHERE agent_id = ?1"),
                    [agent_id.as_str()],
                )?;
            }
        }
    }
    Ok(removed)
}

/// Loose index skip-scan over `idx_history_events_session_sequence(session_id, sequence)`:
/// touches O(distinct sessions) B-tree pages instead of scanning every event row.
fn distinct_history_event_sessions(connection: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    let mut stmt = connection.prepare(
        "WITH RECURSIVE sessions(sid) AS (
             SELECT MIN(session_id) FROM history_events WHERE session_id IS NOT NULL
             UNION ALL
             SELECT (SELECT MIN(session_id) FROM history_events WHERE session_id > sessions.sid)
             FROM sessions
             WHERE sessions.sid IS NOT NULL
         )
         SELECT sid FROM sessions WHERE sid IS NOT NULL",
    )?;
    let mut result = BTreeSet::new();
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        result.insert(row?);
    }
    Ok(result)
}

impl OperationalHistoryStore {
    pub fn has_pending_orphaned_purge(&self) -> bool {
        self.orphaned_purge_pending.load(Ordering::Acquire)
    }

    pub fn set_pending_orphaned_purge(&self, pending: bool) {
        self.orphaned_purge_pending
            .store(pending, Ordering::Release);
    }

    /// Deletes every event, FTS search entry, archive outbox entry, handoff brief, and
    /// bookkeeping row for `session_id` (and `agent_ids`), zeroes freed pages via
    /// `PRAGMA secure_delete=ON`, invalidates cached ranges, and truncates `operational.db-wal`.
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
        // Clear leased_projection_cursors BEFORE deleting history_events so the
        // `history_projection_prune` trigger does not repopulate pending keys/tools.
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
        // Delete archive outbox rows referencing events we are about to delete.
        deleted_auxiliary_rows += tx
            .execute(
                "DELETE FROM history_archive_outbox
                 WHERE event_id IN (SELECT event_id FROM history_events WHERE session_id = ?1)",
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
                     WHERE event_id IN (SELECT event_id FROM history_events WHERE agent_id = ?1)",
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
        // Delete primary history_events rows (triggers cascade to public_history & public_history_fts).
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
        // Delete any remaining public_history, retention/revision markers (including rows
        // inserted by public_history_source_delete), handoff briefs, compaction metadata, etc.
        deleted_auxiliary_rows += delete_session_satellite_rows(&tx, session_id, agent_ids)
            .map_err(|error| {
                purge_error(
                    Some(session_id),
                    "delete auxiliary history rows",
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

    /// Purges leftovers in `operational.db` belonging to conversations not in `surviving_sessions`
    /// in crash-safe bounded chunks so startup is fast even on large databases and safe if
    /// interrupted and rerun.
    pub fn purge_orphaned_sessions_bounded(
        &self,
        surviving_sessions: &BTreeSet<String>,
        row_budget: usize,
        time_budget: Duration,
    ) -> Result<HistoryOrphanPurgeOutcome, DaemonError> {
        let started = Instant::now();
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let mut connection = self.connection.lock().map_err(|error| {
            purge_error(None, "lock operational history store", error.to_string())
        })?;

        let mut orphan_sessions = BTreeSet::new();
        for sid in distinct_history_event_sessions(&connection)
            .map_err(|error| purge_error(None, "scan history_events sessions", error.to_string()))?
        {
            if !surviving_sessions.contains(&sid) {
                orphan_sessions.insert(sid);
            }
        }
        for table in [
            "public_history",
            "public_history_retention",
            "public_history_revision",
            "history_agent_handoff_briefs",
            "history_session_markers",
            "history_answered_provider_sessions",
            "history_agent_compaction_observations",
            "history_agent_compaction_reloads",
            "history_agent_compaction_boundaries",
            "remote_lease_context_pending",
            "remote_lease_recreated",
        ] {
            let mut stmt = connection
                .prepare(&format!(
                    "SELECT DISTINCT session_id FROM {table} WHERE session_id IS NOT NULL"
                ))
                .map_err(|error| {
                    purge_error(None, "prepare orphan metadata scan", error.to_string())
                })?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|error| purge_error(None, "scan orphan metadata", error.to_string()))?;
            for row in rows {
                let sid = row.map_err(|error| {
                    purge_error(None, "decode orphan metadata", error.to_string())
                })?;
                if !surviving_sessions.contains(&sid) {
                    orphan_sessions.insert(sid);
                }
            }
        }

        if orphan_sessions.is_empty() {
            self.set_pending_orphaned_purge(false);
            return Ok(HistoryOrphanPurgeOutcome::default());
        }

        let mut outcome = HistoryOrphanPurgeOutcome::default();
        let orphan_list: Vec<String> = orphan_sessions.into_iter().collect();
        let mut hit_budget = false;

        'sessions: for session_id in &orphan_list {
            let projection_prefix = escape_like_prefix(session_id);
            loop {
                if outcome.purged_rows >= row_budget
                    || (outcome.purged_rows > 0 && started.elapsed() >= time_budget)
                {
                    hit_budget = true;
                    break 'sessions;
                }
                let remaining_budget = row_budget.saturating_sub(outcome.purged_rows).max(1);
                let chunk_limit = remaining_budget.min(ORPHAN_CHUNK_ROWS) as i64;
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "begin orphan history purge chunk",
                            error.to_string(),
                        )
                    })?;
                // Clear projection cursors before deleting events so trigger won't repopulate.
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
                        let _ = tx.execute(
                            &format!("DELETE FROM {table} WHERE projection_id LIKE ?1 ESCAPE '\\'"),
                            [projection_prefix.as_str()],
                        );
                    }
                }
                let event_ids: Vec<String> = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT event_id FROM history_events
                             WHERE session_id = ?1
                             ORDER BY sequence ASC
                             LIMIT ?2",
                        )
                        .map_err(|error| {
                            purge_error(
                                Some(session_id),
                                "prepare orphan history chunk",
                                error.to_string(),
                            )
                        })?;
                    let rows = stmt
                        .query_map(params![session_id.as_str(), chunk_limit], |r| {
                            r.get::<_, String>(0)
                        })
                        .map_err(|error| {
                            purge_error(
                                Some(session_id),
                                "query orphan history chunk",
                                error.to_string(),
                            )
                        })?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|error| {
                            purge_error(
                                Some(session_id),
                                "read orphan history chunk",
                                error.to_string(),
                            )
                        })?
                };
                if event_ids.is_empty() {
                    let aux =
                        delete_session_satellite_rows(&tx, session_id, &[]).map_err(|error| {
                            purge_error(
                                Some(session_id),
                                "delete orphan satellite history rows",
                                error.to_string(),
                            )
                        })?;
                    tx.commit().map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "commit orphan satellite history purge",
                            error.to_string(),
                        )
                    })?;
                    outcome.purged_rows += aux;
                    outcome.purged_sessions += 1;
                    break;
                }
                let mut del_outbox = tx
                    .prepare_cached("DELETE FROM history_archive_outbox WHERE event_id = ?1")
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "prepare orphan outbox delete",
                            error.to_string(),
                        )
                    })?;
                let mut del_event = tx
                    .prepare_cached("DELETE FROM history_events WHERE event_id = ?1")
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "prepare orphan event delete",
                            error.to_string(),
                        )
                    })?;
                for event_id in &event_ids {
                    del_outbox.execute([event_id.as_str()]).map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete orphan outbox row",
                            error.to_string(),
                        )
                    })?;
                    del_event.execute([event_id.as_str()]).map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete orphan event row",
                            error.to_string(),
                        )
                    })?;
                }
                drop(del_outbox);
                drop(del_event);
                let still_has_events: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM history_events WHERE session_id = ?1 LIMIT 1)",
                        [session_id.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "check remaining orphan history events",
                            error.to_string(),
                        )
                    })?;
                let mut aux = 0usize;
                if !still_has_events {
                    aux = delete_session_satellite_rows(&tx, session_id, &[]).map_err(|error| {
                        purge_error(
                            Some(session_id),
                            "delete orphan satellite history rows",
                            error.to_string(),
                        )
                    })?;
                }
                tx.commit().map_err(|error| {
                    purge_error(
                        Some(session_id),
                        "commit orphan history chunk",
                        error.to_string(),
                    )
                })?;
                outcome.purged_rows += event_ids.len() + aux;
                if !still_has_events {
                    outcome.purged_sessions += 1;
                    break;
                }
            }
        }

        if outcome.purged_rows > 0 {
            self.rows_rewritten();
            // Best-effort WAL truncate during startup/background sweep; any busy reader
            // simply defers truncation to the next pass without blocking kernel boot.
            let _ = truncate_wal_strict(&connection, None);
        }
        outcome.has_more = hit_budget;
        self.set_pending_orphaned_purge(hit_budget);
        Ok(outcome)
    }
}
