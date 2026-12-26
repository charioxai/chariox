// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540): erases every durable state row that can hold words of a
//! deleted conversation (prompts, queued prompts, inbox messages, task answers, notices,
//! checkpoints, and workflow state) in the same atomic transaction as `session.deleted`,
//! and cleans leftovers from conversations deleted under older kernels on startup.
use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StateSessionPurgeOutcome {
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

fn exec_if_table(
    tx: &Transaction<'_>,
    table: &str,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<usize> {
    if !table_exists(tx, table)? {
        return Ok(0);
    }
    tx.execute(sql, params)
}

/// Removes all conversation-bearing rows for `session_id` (and `agent_ids`) from `state.db`.
/// Caller must wrap this in `overwriting_deleted` (`PRAGMA secure_delete=ON`) and follow commit
/// with `empty_write_ahead_log` so neither freed pages nor `state.db-wal` keep deleted words.
pub(crate) fn purge_session_rows_in(
    tx: &Transaction<'_>,
    _owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
    keep_delete_sequence: Option<i64>,
) -> rusqlite::Result<usize> {
    let mut removed = 0usize;

    // Collect any agent IDs still referenced in state tables for this session so rows keyed only by
    // agent_id are purged too.
    let mut all_agents: BTreeSet<String> = agent_ids.iter().cloned().collect();
    if table_exists(tx, "agent_tasks")? {
        let mut stmt =
            tx.prepare("SELECT DISTINCT agent_id FROM agent_tasks WHERE room_id = ?1")?;
        for id in stmt.query_map([session_id], |row| row.get::<_, String>(0))? {
            all_agents.insert(id?);
        }
    }
    if table_exists(tx, "agent_inbox")? {
        let mut stmt =
            tx.prepare("SELECT DISTINCT agent_id FROM agent_inbox WHERE room_id = ?1")?;
        for id in stmt.query_map([session_id], |row| row.get::<_, String>(0))? {
            all_agents.insert(id?);
        }
    }

    // 1. Person inbox notices, mutes, and any snoozes whose notice was removed.
    removed += exec_if_table(
        tx,
        "person_inbox_notices",
        "DELETE FROM person_inbox_notices WHERE session_id = ?1",
        [session_id],
    )?;
    if table_exists(tx, "person_inbox_snoozes")? && table_exists(tx, "person_inbox_notices")? {
        removed += tx.execute(
            "DELETE FROM person_inbox_snoozes
             WHERE card_id NOT IN (SELECT card_id FROM person_inbox_notices)",
            [],
        )?;
    }
    removed += exec_if_table(
        tx,
        "person_inbox_mutes",
        "DELETE FROM person_inbox_mutes WHERE session_id = ?1",
        [session_id],
    )?;

    // 2. Durable event log: remove all prior session events (including `session.prompt_state.updated`
    // which embeds full prompt text), agent events for this session, and session notices.
    removed += tx.execute(
        "DELETE FROM durable_state_events
         WHERE subject_id = ?1
           AND (?2 IS NULL OR sequence < ?2)",
        params![session_id, keep_delete_sequence],
    )?;
    for agent_id in &all_agents {
        removed += tx.execute(
            "DELETE FROM durable_state_events
             WHERE subject_id = ?1 AND kind LIKE 'agent.%'",
            [agent_id.as_str()],
        )?;
    }
    removed += tx.execute(
        "DELETE FROM durable_state_events
         WHERE kind IN (
             'agent.created', 'agent.updated', 'agent.deleted',
             'agent.mcp_granted', 'agent.mcp_revoked',
             'agent.skill_granted', 'agent.skill_revoked',
             'agent.extension_granted', 'agent.extension_revoked',
             'agent.runtime_profile_updated'
         )
           AND json_valid(payload_json)
           AND json_extract(payload_json, '$.agent.session_id') = ?1",
        [session_id],
    )?;
    removed += tx.execute(
        "DELETE FROM durable_state_events
         WHERE kind IN ('person_inbox.notice', 'person_inbox.replace_notice')
           AND json_valid(payload_json)
           AND json_extract(payload_json, '$.session_id') = ?1",
        [session_id],
    )?;

    // 3. Entity checkpoints (owner-scoped and legacy).
    removed += exec_if_table(
        tx,
        "durable_state_owner_checkpoint_entities",
        "DELETE FROM durable_state_owner_checkpoint_entities
         WHERE (entity_kind = 'sessions' AND entity_id = ?1)
            OR (entity_kind IN ('agents', 'held_ended_turns')
                AND json_valid(payload_json)
                AND json_extract(payload_json, '$.session_id') = ?1)",
        [session_id],
    )?;
    removed += exec_if_table(
        tx,
        "durable_state_checkpoint_entities",
        "DELETE FROM durable_state_checkpoint_entities
         WHERE (entity_kind = 'sessions' AND entity_id = ?1)
            OR (entity_kind IN ('agents', 'held_ended_turns')
                AND json_valid(payload_json)
                AND json_extract(payload_json, '$.session_id') = ?1)",
        [session_id],
    )?;
    for agent_id in &all_agents {
        removed += exec_if_table(
            tx,
            "durable_state_owner_checkpoint_entities",
            "DELETE FROM durable_state_owner_checkpoint_entities
             WHERE entity_kind = 'agents' AND entity_id = ?1",
            [agent_id.as_str()],
        )?;
        removed += exec_if_table(
            tx,
            "durable_state_checkpoint_entities",
            "DELETE FROM durable_state_checkpoint_entities
             WHERE entity_kind = 'agents' AND entity_id = ?1",
            [agent_id.as_str()],
        )?;
    }

    // 4. Legacy monolithic snapshots, if any still reference this session.
    removed += scrub_session_from_snapshots(tx, session_id)?;

    // 5. Workflow, gate, setup, environment, browser-import, decision, acquired-machine, instructions.
    for (table, col) in [
        ("durable_workflow_hot_entities", "session_id"),
        ("durable_workflow_runs", "session_id"),
        ("durable_workflow_dispatch_intents", "session_id"),
        ("durable_event_delivery_receipts", "session_id"),
        ("workflow_gate_lanes", "session_id"),
        ("workflow_gate_state", "session_id"),
        ("workflow_gate_entries", "session_id"),
        ("durable_room_setups", "session_id"),
        ("durable_room_setup_storage_failures", "session_id"),
        ("durable_room_environments", "session_id"),
        ("durable_browser_import", "room_id"),
        ("decision_holders", "room_id"),
        ("durable_acquired_machines", "room_id"),
        ("agent_instructions", "session_id"),
    ] {
        removed += exec_if_table(
            tx,
            table,
            &format!("DELETE FROM {table} WHERE {col} = ?1"),
            [session_id],
        )?;
    }

    // 6. Agent lifecycle task, inbox, wake, occurrence, deadline, and peer-outbox tables.
    if table_exists(tx, "agent_tasks")? {
        if table_exists(tx, "agent_reply_turn_outcomes")? && table_exists(tx, "agent_reply_turns")?
        {
            removed += tx.execute(
                "DELETE FROM agent_reply_turn_outcomes
                 WHERE sequence IN (
                     SELECT sequence FROM agent_reply_turns
                     WHERE task_id IN (SELECT task_id FROM agent_tasks WHERE room_id = ?1)
                 )",
                [session_id],
            )?;
        }
        for sat in [
            "agent_reply_turns",
            "agent_registrations",
            "agent_progress_receipts",
            "agent_delegation_messages",
            "agent_held_turn_ends",
            "agent_wait_takeovers",
            "agent_wait_takeover_ends",
            "agent_interrupted_blocks",
            "agent_working_questions",
            "agent_question_blocks",
            "agent_task_workflows",
        ] {
            removed += exec_if_table(
                tx,
                sat,
                &format!(
                    "DELETE FROM {sat}
                     WHERE task_id IN (SELECT task_id FROM agent_tasks WHERE room_id = ?1)"
                ),
                [session_id],
            )?;
        }
        removed += tx.execute("DELETE FROM agent_tasks WHERE room_id = ?1", [session_id])?;
    }

    if table_exists(tx, "agent_wakes")? {
        for sat in ["agent_wake_receipts", "agent_wake_prompts"] {
            removed += exec_if_table(
                tx,
                sat,
                &format!(
                    "DELETE FROM {sat}
                     WHERE wake_id IN (SELECT id FROM agent_wakes WHERE room_id = ?1)"
                ),
                [session_id],
            )?;
        }
        removed += tx.execute("DELETE FROM agent_wakes WHERE room_id = ?1", [session_id])?;
    }

    if table_exists(tx, "agent_inbox")? {
        for sat in [
            "agent_inbox_refusals",
            "agent_inbox_start_failures",
            "agent_inbox_shown",
            "agent_inbox_read",
            "agent_inbox_unread_reverts",
            "agent_inbox_ended_targets",
        ] {
            removed += exec_if_table(
                tx,
                sat,
                &format!(
                    "DELETE FROM {sat}
                     WHERE sequence IN (SELECT sequence FROM agent_inbox WHERE room_id = ?1)"
                ),
                [session_id],
            )?;
        }
        for sat in [
            "agent_inbox_ordinals",
            "agent_inbox_work_ordinals",
            "agent_inbox_plain_acked_timers",
        ] {
            removed += exec_if_table(
                tx,
                sat,
                &format!("DELETE FROM {sat} WHERE room_id = ?1"),
                [session_id],
            )?;
        }
        removed += tx.execute("DELETE FROM agent_inbox WHERE room_id = ?1", [session_id])?;
    }

    for (table, col) in [
        ("agent_source_occurrences", "room_id"),
        ("agent_deadlines", "room_id"),
        ("agent_deadline_worker_held", "room_id"),
        ("agent_run_end_wakes", "room_id"),
        ("peer_agent_followers", "target_room"),
        ("peer_agent_outbox", "target_room"),
        ("created_peers", "creator_room"),
    ] {
        removed += exec_if_table(
            tx,
            table,
            &format!("DELETE FROM {table} WHERE {col} = ?1"),
            [session_id],
        )?;
    }

    Ok(removed)
}

fn scrub_session_from_snapshots(tx: &Transaction<'_>, session_id: &str) -> rusqlite::Result<usize> {
    if !table_exists(tx, "durable_state_snapshots")? {
        return Ok(0);
    }
    let matching: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT snapshot_id, payload_json FROM durable_state_snapshots
             WHERE instr(payload_json, ?1) > 0",
        )?;
        let rows = stmt.query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut updated = 0usize;
    for (snapshot_id, payload_json) in matching {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&payload_json) else {
            continue;
        };
        let Some(obj) = value.as_object_mut() else {
            continue;
        };
        let mut changed = false;
        for (key, id_field) in [
            ("sessions", "id"),
            ("agents", "session_id"),
            ("held_ended_turns", "session_id"),
        ] {
            if let Some(arr) = obj.get_mut(key).and_then(serde_json::Value::as_array_mut) {
                let before = arr.len();
                arr.retain(|item| {
                    item.get(id_field).and_then(serde_json::Value::as_str) != Some(session_id)
                });
                if arr.len() != before {
                    changed = true;
                }
            }
        }
        if !changed {
            continue;
        }
        if let Ok(encoded) = serde_json::to_string(&value) {
            updated += tx.execute(
                "UPDATE durable_state_snapshots SET payload_json = ?1 WHERE snapshot_id = ?2",
                params![encoded, snapshot_id],
            )?;
        }
    }
    Ok(updated)
}

/// Scrubs any legacy `session.deleted` tombstone event whose payload still carries prompt,
/// alias, assistant name, or workflow fields (written before Row 2594).
fn scrub_session_deleted_tombstone_in(
    tx: &Transaction<'_>,
    session_id: &str,
) -> rusqlite::Result<(usize, Option<i64>)> {
    let latest: Option<(i64, String)> = tx
        .query_row(
            "SELECT sequence, payload_json FROM durable_state_events
             WHERE kind = 'session.deleted' AND subject_id = ?1
             ORDER BY sequence DESC LIMIT 1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((seq, payload_json)) = latest else {
        return Ok((0, None));
    };
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&payload_json) else {
        return Ok((0, Some(seq)));
    };
    let Some(session_val) = payload.get("session").cloned() else {
        return Ok((0, Some(seq)));
    };
    let Ok(session) = serde_json::from_value::<crate::session::RuntimeSession>(session_val) else {
        return Ok((0, Some(seq)));
    };
    let scrubbed = session.durable_deletion_tombstone();
    let reason = payload
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("runtime_delete_session")
        .to_string();
    let Ok(new_json) = serde_json::to_string(&serde_json::json!({
        "session": scrubbed,
        "reason": reason,
    })) else {
        return Ok((0, Some(seq)));
    };
    if new_json == payload_json {
        return Ok((0, Some(seq)));
    }
    let updated = tx.execute(
        "UPDATE durable_state_events SET payload_json = ?1 WHERE sequence = ?2",
        params![new_json, seq],
    )?;
    Ok((updated, Some(seq)))
}

pub(crate) fn write_purge_deleted_sessions(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_ids: &[String],
) -> rusqlite::Result<u64> {
    super::overwriting_deleted(tx, || {
        let mut total = 0usize;
        for session_id in session_ids {
            let (scrubbed, keep_seq) = scrub_session_deleted_tombstone_in(tx, session_id)?;
            total += scrubbed;
            total += purge_session_rows_in(tx, owner_id, session_id, &[], keep_seq)?;
        }
        Ok(total as u64)
    })
}

/// Above this size `state.db` is not rewritten synchronously on startup so startup stays fast.
const REWRITE_STATE_UP_TO_BYTES: i64 = 128 * 1024 * 1024;

/// Rewrites `state.db` with `VACUUM` after cleaning leftovers of conversations deleted under
/// older kernels (which ran with `secure_delete=OFF` and could leave deleted bytes in freed
/// pages or B-tree slack). Bounded by file size and available disk space.
pub(crate) fn rewrite_file_if_safe(connection: &Connection) {
    let rewrite = || -> rusqlite::Result<Option<i64>> {
        let bytes: i64 = connection.query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| row.get(0),
        )?;
        if bytes <= 0 || bytes > REWRITE_STATE_UP_TO_BYTES {
            return Ok(None);
        }
        let db_path: Option<String> = connection
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(path_str) = db_path.filter(|s| !s.is_empty()) {
            let needed = (bytes as u64).saturating_mul(2);
            let db_dir = std::path::Path::new(&path_str)
                .parent()
                .map(std::path::Path::to_path_buf);
            let tmp_dir = ["SQLITE_TMPDIR", "TMPDIR"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(std::path::PathBuf::from)
                .chain(["/var/tmp", "/usr/tmp", "/tmp"].map(std::path::PathBuf::from))
                .find(|folder| folder.is_dir());
            let short = db_dir
                .into_iter()
                .chain(tmp_dir)
                .any(|folder| fs2::available_space(&folder).is_ok_and(|room| room < needed));
            if short {
                return Ok(None);
            }
        }
        connection.execute_batch("VACUUM;")?;
        Ok(Some(bytes))
    };
    let started = std::time::Instant::now();
    if let Err(error) = rewrite() {
        crate::logging::warn_with_fields(
            "durable_state.session_purge",
            "deferred state.db rewrite after legacy conversation cleanup",
            serde_json::json!({
                "took_ms": started.elapsed().as_millis() as u64,
                "error": error.to_string(),
            }),
        );
    }
}

fn collect_distinct_strings(
    connection: &Connection,
    sql: &str,
    out: &mut BTreeSet<String>,
) -> rusqlite::Result<()> {
    let mut stmt = connection.prepare(sql)?;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        out.insert(row?);
    }
    Ok(())
}

fn connection_table_exists(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

impl DurableKernelStateStore {
    /// Returns every session ID that must NOT be purged: active/live sessions in memory,
    /// archived/ended sessions in `retired_sessions`, and any other kernel owner's live
    /// sessions stored in the same `state.db`.
    pub fn surviving_session_ids(
        &self,
        owner_id: &str,
        current_live_sessions: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, DaemonError> {
        let connection = self.lock_connection("durable_state.surviving_session_ids")?;
        let mut surviving = current_live_sessions.clone();
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.surviving_session_ids",
            message: error.to_string(),
        };
        if connection_table_exists(&connection, "retired_sessions").map_err(read_err)? {
            collect_distinct_strings(
                &connection,
                "SELECT DISTINCT session_id FROM retired_sessions",
                &mut surviving,
            )
            .map_err(read_err)?;
        }
        // Only preserve checkpointed sessions belonging to OTHER kernel owners sharing state.db;
        // for our own `owner_id`, `current_live_sessions` is already authoritative after replay.
        if connection_table_exists(&connection, "durable_state_owner_checkpoint_entities")
            .map_err(read_err)?
        {
            let mut stmt = connection
                .prepare(
                    "SELECT DISTINCT entity_id FROM durable_state_owner_checkpoint_entities
                     WHERE entity_kind = 'sessions' AND owner_id != ?1",
                )
                .map_err(read_err)?;
            let rows = stmt
                .query_map([owner_id], |r| r.get::<_, String>(0))
                .map_err(read_err)?;
            for row in rows {
                surviving.insert(row.map_err(read_err)?);
            }
        }
        // Any legacy checkpointed or created session whose latest lifecycle event is not
        // `session.deleted` must also be preserved.
        let mut candidate_live = BTreeSet::new();
        if connection_table_exists(&connection, "durable_state_checkpoint_entities")
            .map_err(read_err)?
        {
            collect_distinct_strings(
                &connection,
                "SELECT DISTINCT entity_id FROM durable_state_checkpoint_entities
                 WHERE entity_kind = 'sessions'",
                &mut candidate_live,
            )
            .map_err(read_err)?;
        }
        collect_distinct_strings(
            &connection,
            "SELECT DISTINCT subject_id FROM durable_state_events
             WHERE kind = 'session.created' AND subject_id IS NOT NULL",
            &mut candidate_live,
        )
        .map_err(read_err)?;
        for session_id in candidate_live {
            if surviving.contains(&session_id) {
                continue;
            }
            let latest_kind: Option<String> = connection
                .query_row(
                    "SELECT kind FROM durable_state_events
                     WHERE subject_id = ?1 AND kind IN ('session.created', 'session.ended', 'session.deleted')
                     ORDER BY sequence DESC LIMIT 1",
                    [session_id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(read_err)?;
            if latest_kind.as_deref() != Some("session.deleted") {
                surviving.insert(session_id);
            }
        }
        Ok(surviving)
    }

    /// Purges leftovers in `state.db` belonging to conversations deleted earlier (outside
    /// `surviving_sessions`), bounded to at most `max_sessions` per call so startup never stalls.
    pub fn purge_deleted_sessions_leftovers(
        &self,
        owner_id: &str,
        surviving_sessions: &BTreeSet<String>,
        max_sessions: usize,
    ) -> Result<StateSessionPurgeOutcome, DaemonError> {
        let candidates = self.find_deleted_session_leftover_ids(surviving_sessions)?;
        if candidates.is_empty() || max_sessions == 0 {
            return Ok(StateSessionPurgeOutcome {
                purged_sessions: 0,
                purged_rows: 0,
                has_more: !candidates.is_empty(),
            });
        }
        let has_more = candidates.len() > max_sessions;
        let batch: Vec<String> = candidates.into_iter().take(max_sessions).collect();
        let purged_sessions = batch.len();
        let purged_rows = self
            .writer
            .execute(DurableWriteOperation::PurgeDeletedSessions {
                owner_id: owner_id.to_string(),
                session_ids: batch,
            })? as usize;
        Ok(StateSessionPurgeOutcome {
            purged_sessions,
            purged_rows,
            has_more,
        })
    }

    fn find_deleted_session_leftover_ids(
        &self,
        surviving_sessions: &BTreeSet<String>,
    ) -> Result<Vec<String>, DaemonError> {
        let connection = self.lock_connection("durable_state.find_deleted_session_leftovers")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.find_deleted_session_leftovers",
            message: error.to_string(),
        };
        let mut candidates = BTreeSet::new();
        // 1. Deleted sessions that still have prior events or unscrubbed tombstones.
        let mut deleted_ids = BTreeSet::new();
        collect_distinct_strings(
            &connection,
            "SELECT DISTINCT subject_id FROM durable_state_events
             WHERE kind = 'session.deleted' AND subject_id IS NOT NULL",
            &mut deleted_ids,
        )
        .map_err(read_err)?;
        for session_id in deleted_ids {
            if surviving_sessions.contains(&session_id) {
                continue;
            }
            let has_prior: bool = connection
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM durable_state_events
                        WHERE subject_id = ?1 AND kind != 'session.deleted'
                        LIMIT 1
                    )",
                    [session_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(read_err)?;
            let needs_scrub: bool = if has_prior {
                true
            } else {
                connection
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM durable_state_events
                            WHERE subject_id = ?1 AND kind = 'session.deleted'
                              AND json_valid(payload_json)
                              AND (
                                  json_extract(payload_json, '$.session.alias') IS NOT NULL
                                  OR json_extract(payload_json, '$.session.assistant') IS NOT NULL
                                  OR json_array_length(json_extract(payload_json, '$.session.agents')) > 0
                                  OR json_extract(payload_json, '$.session.active_prompt') IS NOT NULL
                                  OR json_array_length(json_extract(payload_json, '$.session.queued_prompts')) > 0
                                  OR json_extract(payload_json, '$.session.prompt_states') IS NOT NULL
                              )
                            LIMIT 1
                        )",
                        [session_id.as_str()],
                        |row| row.get(0),
                    )
                    .unwrap_or(false)
            };
            if needs_scrub {
                candidates.insert(session_id);
            }
        }
        // 2. Orphaned session/room rows in agent lifecycle, inbox, workflow, and checkpoint tables.
        for (table, col) in [
            ("agent_tasks", "room_id"),
            ("agent_inbox", "room_id"),
            ("agent_source_occurrences", "room_id"),
            ("agent_wakes", "room_id"),
            ("agent_deadlines", "room_id"),
            ("peer_agent_outbox", "target_room"),
            ("person_inbox_notices", "session_id"),
            ("durable_workflow_runs", "session_id"),
            ("durable_room_setups", "session_id"),
        ] {
            if !connection_table_exists(&connection, table).map_err(read_err)? {
                continue;
            }
            let mut found = BTreeSet::new();
            collect_distinct_strings(
                &connection,
                &format!("SELECT DISTINCT {col} FROM {table} WHERE {col} > ''"),
                &mut found,
            )
            .map_err(read_err)?;
            for room_id in found {
                if !surviving_sessions.contains(&room_id) {
                    candidates.insert(room_id);
                }
            }
        }
        Ok(candidates.into_iter().collect())
    }
}
