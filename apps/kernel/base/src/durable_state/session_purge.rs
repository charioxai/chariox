// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2594 (tracker 1540): erases every durable state row holding conversation words
//! for ONE explicitly deleted conversation (and scrubs words from unsent cross-kernel
//! follower notices without dropping the notices).
//!
//! Only word-bearing tables for the deleted `session_id` are touched:
//! - Machine, limit, and routing tables (`durable_acquired_machines`,
//!   `peer_agent_followers`, `created_peers`, `decision_holders`, `durable_browser_import`,
//!   `durable_room_setups`, `durable_room_environments`) are NEVER deleted here.
//! - Nothing runs on kernel startup or in background sweeps; old leftovers or interrupted
//!   deletes are cleaned by calling delete again with the session/assistant ID, which
//!   requires positive proof via a durable `session.deleted` mark (compaction in
//!   `durable_state.rs::write_entity_checkpoint` never deletes `session.deleted`).
use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::session::RuntimeSession;

/// Maximum rows removed per `state.db` write transaction during a Room purge step.
pub const STATE_PURGE_CHUNK_ROWS: usize = 200;

/// High bit set on the `u64` result of `DurableWriteOperation::PurgeDeletedSessionStep`
/// when additional row chunks remain for this deleted session.
pub(crate) const PURGE_STEP_MORE_REMAINING_BIT: u64 = 1 << 63;

/// Second-highest bit set on the `u64` result of `DurableWriteOperation::PurgeDeletedSessionStep`
/// when all rows are drained but non-blocking `state.db-wal` truncation deferred because a reader
/// held WAL frames.
pub(crate) const PURGE_STEP_WAL_BUSY_BIT: u64 = 1 << 62;

pub(crate) const PURGE_STEP_FLAG_MASK: u64 =
    PURGE_STEP_MORE_REMAINING_BIT | PURGE_STEP_WAL_BUSY_BIT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateWalTruncateMode {
    /// Foreground small-Room delete or explicit re-delete by ID: wait up to 250 ms and return an
    /// explicit error naming `state.db-wal` if a reader still holds it.
    StrictForeground,
    /// Background drainer (or inline probe): never stall the durable writer thread for 250 ms on a
    /// reader; run `PASSIVE` + 10 ms `TRUNCATE` and report `wal_busy = true` so the drainer retries.
    BackgroundNonBlocking,
}

/// Prefix in existing `durable_state_metadata` (`PRIMARY KEY(owner_id, metadata_key)`)
/// storing one row per explicitly deleted Room whose background storage purge is in progress.
/// Never a sweep of "what no longer lives": only Rooms recorded here by `DeleteSession` are
/// resumed on startup or on a database copy made mid-purge.
const PENDING_PURGE_METADATA_PREFIX: &str = "pending_deleted_session_purge:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDeletedSessionPurge {
    pub session_id: String,
    pub owner_id: String,
    pub agent_ids: Vec<String>,
    pub enqueued_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatePurgeStep {
    pub removed: usize,
    pub more_remaining: bool,
    pub wal_busy: bool,
}

fn pending_purge_metadata_key(session_id: &str) -> String {
    format!("{PENDING_PURGE_METADATA_PREFIX}{session_id}")
}

fn collect_session_agent_ids_in(
    tx: &Transaction<'_>,
    session_id: &str,
    agent_ids: &[String],
) -> rusqlite::Result<BTreeSet<String>> {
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
    Ok(all_agents)
}

fn load_pending_agent_ids_in(
    tx: &Transaction<'_>,
    session_id: &str,
) -> rusqlite::Result<Vec<String>> {
    if !table_exists(tx, "durable_state_metadata")? {
        return Ok(Vec::new());
    }
    let key = pending_purge_metadata_key(session_id);
    let mut stmt =
        tx.prepare("SELECT metadata_value FROM durable_state_metadata WHERE metadata_key = ?1")?;
    let rows = stmt.query_map([key.as_str()], |row| row.get::<_, String>(0))?;
    let mut all_agents = BTreeSet::new();
    for row in rows {
        let metadata_value = row?;
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&metadata_value) {
            if let Some(arr) = parsed
                .get("agent_ids")
                .and_then(serde_json::Value::as_array)
            {
                for id in arr.iter().filter_map(serde_json::Value::as_str) {
                    all_agents.insert(id.to_string());
                }
            }
        }
    }
    Ok(all_agents.into_iter().collect())
}

pub(crate) fn write_enqueue_pending_session_purge(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
    enqueued_at_ms: u64,
) -> rusqlite::Result<u64> {
    // Harvest any historical/destroyed agent IDs still referenced in `agent_tasks` or
    // `agent_inbox` (both indexed by `room_id`) BEFORE chunked deletion removes those rows, so
    // their `agent.*` events and checkpoints are always purged on the final chunk.
    let mut merged_agents = collect_session_agent_ids_in(tx, session_id, agent_ids)?;
    for existing in load_pending_agent_ids_in(tx, session_id)? {
        merged_agents.insert(existing);
    }
    let merged_list: Vec<String> = merged_agents.into_iter().collect();
    let key = pending_purge_metadata_key(session_id);
    let metadata_value = serde_json::json!({
        "session_id": session_id,
        "agent_ids": merged_list,
    })
    .to_string();
    let changed = tx.execute(
        "INSERT INTO durable_state_metadata (
             owner_id, metadata_key, metadata_value, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(owner_id, metadata_key) DO UPDATE SET
             metadata_value = excluded.metadata_value,
             updated_at_ms = MIN(durable_state_metadata.updated_at_ms, excluded.updated_at_ms)",
        params![owner_id, key, metadata_value, enqueued_at_ms as i64],
    )?;
    // Scrub unsent cross-kernel follower notices immediately so `spawn_peer_agent_outcome_delivery`
    // can run right after DeleteSession returns even when large-Room storage purge continues behind.
    let _ = exec_if_table(
        tx,
        "peer_agent_outbox",
        "UPDATE peer_agent_outbox SET public_answer = NULL
         WHERE target_room = ?1 AND public_answer IS NOT NULL",
        [session_id],
    )?;
    Ok(changed as u64)
}

pub(crate) fn write_complete_pending_session_purge(
    tx: &Transaction<'_>,
    session_id: &str,
) -> rusqlite::Result<u64> {
    if !table_exists(tx, "durable_state_metadata")? {
        return Ok(0);
    }
    let key = pending_purge_metadata_key(session_id);
    let changed = tx.execute(
        "DELETE FROM durable_state_metadata WHERE metadata_key = ?1",
        [key.as_str()],
    )?;
    Ok(changed as u64)
}

fn table_exists(tx: &Transaction<'_>, name: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn connection_table_exists(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection.query_row(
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

/// Deletes `person_inbox_snoozes` strictly for `session_id`'s notice `card_id`s (no whole-table
/// `NOT IN` sweep). Must be called BEFORE inserting `session.deleted` (which fires the
/// `person_inbox_session_deleted` trigger that deletes `person_inbox_notices`).
pub(crate) fn delete_session_inbox_snoozes_in(
    tx: &Transaction<'_>,
    session_id: &str,
) -> rusqlite::Result<usize> {
    if !table_exists(tx, "person_inbox_snoozes")? || !table_exists(tx, "person_inbox_notices")? {
        return Ok(0);
    }
    tx.execute(
        "DELETE FROM person_inbox_snoozes
         WHERE card_id IN (SELECT card_id FROM person_inbox_notices WHERE session_id = ?1)",
        [session_id],
    )
}

/// Removes all word-bearing rows for `session_id` (and `agent_ids`) from `state.db`, and
/// scrubs conversation words (`public_answer`) from unsent `peer_agent_outbox` rows while
/// preserving the notices themselves for followers on other kernels.
pub(crate) fn purge_session_rows_in(
    tx: &Transaction<'_>,
    _owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
    keep_delete_sequence: Option<i64>,
) -> rusqlite::Result<usize> {
    let mut removed = 0usize;

    // Collect any agent IDs still referenced in word-bearing tables for this session.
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

    // 1. Person inbox snoozes (by THIS session's card_ids only), notices, and mutes.
    removed += delete_session_inbox_snoozes_in(tx, session_id)?;
    removed += exec_if_table(
        tx,
        "person_inbox_notices",
        "DELETE FROM person_inbox_notices WHERE session_id = ?1",
        [session_id],
    )?;
    removed += exec_if_table(
        tx,
        "person_inbox_mutes",
        "DELETE FROM person_inbox_mutes WHERE session_id = ?1",
        [session_id],
    )?;

    // 2. Durable event log: remove prior session events (including `session.prompt_state.updated`
    //    which embeds full prompt text), agent events for this session, and session inbox notices.
    //    The `session.deleted` tombstone itself (at `keep_delete_sequence`) is scrubbed and kept.
    removed += tx.execute(
        "DELETE FROM durable_state_events
         WHERE subject_id = ?1
           AND (?2 IS NULL OR sequence != ?2)",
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

    // 3. Entity checkpoints (owner-scoped and legacy) that embed session/agent/prompt JSON.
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

    // 5. Workflow runs, workflow gate evaluation bodies/summaries, and per-session instructions.
    if table_exists(tx, "workflow_gate_entries")? {
        for sat in ["workflow_gate_decisions", "workflow_gate_members"] {
            removed += exec_if_table(
                tx,
                sat,
                &format!(
                    "DELETE FROM {sat}
                     WHERE entry_id IN (SELECT entry_id FROM workflow_gate_entries WHERE session_id = ?1)"
                ),
                [session_id],
            )?;
        }
    }
    for (table, col) in [
        ("durable_workflow_hot_entities", "session_id"),
        ("durable_workflow_runs", "session_id"),
        ("durable_workflow_dispatch_intents", "session_id"),
        ("durable_event_delivery_receipts", "session_id"),
        ("workflow_gate_lanes", "session_id"),
        ("workflow_gate_state", "session_id"),
        ("workflow_gate_entries", "session_id"),
        ("agent_instructions", "session_id"),
    ] {
        removed += exec_if_table(
            tx,
            table,
            &format!("DELETE FROM {table} WHERE {col} = ?1"),
            [session_id],
        )?;
    }

    // 6. Agent lifecycle task, inbox, wake, occurrence, quarantine, and deadline tables (hold turn
    //    prompts, messages, questions, answers, raw damaged payloads, and labels).
    let has_quarantine = table_exists(tx, "agent_lifecycle_quarantine")?;
    if table_exists(tx, "agent_tasks")? {
        if has_quarantine {
            removed += tx.execute(
                "DELETE FROM agent_lifecycle_quarantine
                 WHERE kind = 'task'
                   AND id IN (SELECT task_id FROM agent_tasks WHERE room_id = ?1)",
                [session_id],
            )?;
            if table_exists(tx, "agent_registrations")? {
                removed += tx.execute(
                    "DELETE FROM agent_lifecycle_quarantine
                     WHERE kind = 'registration'
                       AND id IN (
                           SELECT id FROM agent_registrations
                           WHERE task_id IN (SELECT task_id FROM agent_tasks WHERE room_id = ?1)
                       )",
                    [session_id],
                )?;
            }
        }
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
        if has_quarantine {
            removed += tx.execute(
                "DELETE FROM agent_lifecycle_quarantine
                 WHERE kind = 'wake'
                   AND id IN (SELECT id FROM agent_wakes WHERE room_id = ?1)",
                [session_id],
            )?;
        }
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
        if has_quarantine {
            removed += tx.execute(
                "DELETE FROM agent_lifecycle_quarantine
                 WHERE kind IN ('delivery', 'inbox', 'refusal-clock')
                   AND id IN (SELECT CAST(sequence AS TEXT) FROM agent_inbox WHERE room_id = ?1)",
                [session_id],
            )?;
        }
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
    if has_quarantine {
        removed += tx.execute(
            "DELETE FROM agent_lifecycle_quarantine
             WHERE json_valid(payload)
               AND (json_extract(payload, '$.room_id') = ?1
                    OR json_extract(payload, '$.session_id') = ?1)",
            [session_id],
        )?;
    }

    for (table, col) in [
        ("agent_source_occurrences", "room_id"),
        ("agent_deadlines", "room_id"),
        ("agent_deadline_worker_held", "room_id"),
        ("agent_run_end_wakes", "room_id"),
    ] {
        removed += exec_if_table(
            tx,
            table,
            &format!("DELETE FROM {table} WHERE {col} = ?1"),
            [session_id],
        )?;
    }

    // 7. What was told outside this kernel. The triggers of `session.deleted` take it along with a
    //    Room that a person deletes; a Room that the kernel retired first (`words_kept`) still has it.
    if table_exists(tx, "agent_outside_identity")? {
        const OF_THIS_ROOM: &str = "(SELECT kernel FROM agent_outside_identity WHERE singleton = 1)
               AND json_extract(payload, '$.session_id') = ?1";
        removed += exec_if_table(
            tx,
            "agent_outside_interaction_history",
            &format!(
                "DELETE FROM agent_outside_interaction_history
                 WHERE json_extract(payload, '$.kernel') = {OF_THIS_ROOM}"
            ),
            [session_id],
        )?;
        removed += exec_if_table(
            tx,
            "agent_inbox",
            &format!("DELETE FROM agent_inbox WHERE room_id = '' AND source_id = {OF_THIS_ROOM}"),
            [session_id],
        )?;
    }

    // 8. Cross-kernel follower outbox: remove conversation words (`public_answer`) while keeping
    //    unsent end-notice rows intact so followers on other kernels still receive `source_lost`.
    removed += exec_if_table(
        tx,
        "peer_agent_outbox",
        "UPDATE peer_agent_outbox SET public_answer = NULL
         WHERE target_room = ?1 AND public_answer IS NOT NULL",
        [session_id],
    )?;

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
/// alias, assistant name, or workflow fields (written before Row 2594), keeping only the
/// structural tombstone and opaque `assistant_id` (if any).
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
    let Ok(session) = serde_json::from_value::<RuntimeSession>(session_val) else {
        return Ok((0, Some(seq)));
    };
    let assistant_id = payload
        .get("assistant_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| session.assistant().map(|a| a.assistant_id.clone()));
    let scrubbed = session.durable_deletion_tombstone();
    let reason = payload
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("runtime_delete_session")
        .to_string();
    let new_value = if let Some(assistant_id) = assistant_id {
        serde_json::json!({
            "session": scrubbed,
            "reason": reason,
            "assistant_id": assistant_id,
        })
    } else {
        serde_json::json!({
            "session": scrubbed,
            "reason": reason,
        })
    };
    let Ok(new_json) = serde_json::to_string(&new_value) else {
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

pub(crate) fn write_purge_deleted_session(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
) -> rusqlite::Result<u64> {
    super::overwriting_deleted(tx, || {
        let (scrubbed, keep_seq) = scrub_session_deleted_tombstone_in(tx, session_id)?;
        let removed = purge_session_rows_in(tx, owner_id, session_id, agent_ids, keep_seq)?;
        Ok((scrubbed + removed) as u64)
    })
}

/// Deletes at most `chunk_limit` rows from the largest per-session tables in `state.db`.
/// Returns `(removed, true)` when the chunk budget was exhausted (caller invokes another step),
/// or `(removed, false)` when those tables are drained and the final pass completed.
fn purge_large_state_tables_chunk_in(
    tx: &Transaction<'_>,
    session_id: &str,
    agent_ids: &[String],
    keep_delete_sequence: Option<i64>,
    chunk_limit: usize,
) -> rusqlite::Result<(usize, bool)> {
    let mut budget = chunk_limit.max(1);
    let mut removed = 0usize;

    // 1. durable_state_events by subject_id (uses idx_durable_state_events_subject).
    let n = tx.execute(
        "DELETE FROM durable_state_events
         WHERE sequence IN (
             SELECT sequence FROM durable_state_events
             WHERE subject_id = ?1
               AND (?2 IS NULL OR sequence != ?2)
             LIMIT ?3
         )",
        params![
            session_id,
            keep_delete_sequence,
            i64::try_from(budget).unwrap_or(i64::MAX),
        ],
    )?;
    removed += n;
    budget = budget.saturating_sub(n);
    if budget == 0 {
        return Ok((removed, true));
    }

    for agent_id in agent_ids {
        let n = tx.execute(
            "DELETE FROM durable_state_events
             WHERE sequence IN (
                 SELECT sequence FROM durable_state_events
                 WHERE subject_id = ?1 AND kind LIKE 'agent.%'
                 LIMIT ?2
             )",
            params![agent_id.as_str(), i64::try_from(budget).unwrap_or(i64::MAX)],
        )?;
        removed += n;
        budget = budget.saturating_sub(n);
        if budget == 0 {
            return Ok((removed, true));
        }
    }

    // 2. agent_tasks and its satellite tables in bounded batches of task_ids.
    let has_quarantine = table_exists(tx, "agent_lifecycle_quarantine")?;
    if table_exists(tx, "agent_tasks")? {
        let task_ids: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT task_id FROM agent_tasks WHERE room_id = ?1 LIMIT ?2")?;
            let rows = stmt.query_map(
                params![session_id, i64::try_from(budget).unwrap_or(i64::MAX)],
                |row| row.get::<_, String>(0),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !task_ids.is_empty() {
            let hit_limit = task_ids.len() >= budget;
            let has_regs = table_exists(tx, "agent_registrations")?;
            let has_outcomes = table_exists(tx, "agent_reply_turn_outcomes")?
                && table_exists(tx, "agent_reply_turns")?;
            let mut existing_sats = Vec::new();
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
                if table_exists(tx, sat)? {
                    existing_sats.push(sat);
                }
            }
            for task_id in &task_ids {
                if has_quarantine {
                    removed += tx.execute(
                        "DELETE FROM agent_lifecycle_quarantine WHERE kind = 'task' AND id = ?1",
                        [task_id.as_str()],
                    )?;
                    if has_regs {
                        removed += tx.execute(
                            "DELETE FROM agent_lifecycle_quarantine
                             WHERE kind = 'registration'
                               AND id IN (SELECT id FROM agent_registrations WHERE task_id = ?1)",
                            [task_id.as_str()],
                        )?;
                    }
                }
                if has_outcomes {
                    removed += tx.execute(
                        "DELETE FROM agent_reply_turn_outcomes
                         WHERE sequence IN (SELECT sequence FROM agent_reply_turns WHERE task_id = ?1)",
                        [task_id.as_str()],
                    )?;
                }
                for sat in &existing_sats {
                    removed += tx.execute(
                        &format!("DELETE FROM {sat} WHERE task_id = ?1"),
                        [task_id.as_str()],
                    )?;
                }
                removed += tx.execute(
                    "DELETE FROM agent_tasks WHERE task_id = ?1",
                    [task_id.as_str()],
                )?;
            }
            budget = budget.saturating_sub(task_ids.len());
            if hit_limit || budget == 0 {
                return Ok((removed, true));
            }
        }
    }

    // 3. agent_inbox and its satellite tables in bounded batches of sequences.
    if table_exists(tx, "agent_inbox")? {
        let sequences: Vec<i64> = {
            let mut stmt =
                tx.prepare("SELECT sequence FROM agent_inbox WHERE room_id = ?1 LIMIT ?2")?;
            let rows = stmt.query_map(
                params![session_id, i64::try_from(budget).unwrap_or(i64::MAX)],
                |row| row.get::<_, i64>(0),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !sequences.is_empty() {
            let hit_limit = sequences.len() >= budget;
            let mut existing_sats = Vec::new();
            for sat in [
                "agent_inbox_refusals",
                "agent_inbox_start_failures",
                "agent_inbox_shown",
                "agent_inbox_read",
                "agent_inbox_unread_reverts",
                "agent_inbox_ended_targets",
            ] {
                if table_exists(tx, sat)? {
                    existing_sats.push(sat);
                }
            }
            for seq in &sequences {
                if has_quarantine {
                    removed += tx.execute(
                        "DELETE FROM agent_lifecycle_quarantine
                         WHERE kind IN ('delivery', 'inbox', 'refusal-clock')
                           AND id = CAST(?1 AS TEXT)",
                        [*seq],
                    )?;
                }
                for sat in &existing_sats {
                    removed +=
                        tx.execute(&format!("DELETE FROM {sat} WHERE sequence = ?1"), [*seq])?;
                }
                removed += tx.execute("DELETE FROM agent_inbox WHERE sequence = ?1", [*seq])?;
            }
            budget = budget.saturating_sub(sequences.len());
            if hit_limit || budget == 0 {
                return Ok((removed, true));
            }
        }
    }

    // 4. agent_wakes and its satellite tables in bounded batches of wake ids.
    if table_exists(tx, "agent_wakes")? {
        let wake_ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM agent_wakes WHERE room_id = ?1 LIMIT ?2")?;
            let rows = stmt.query_map(
                params![session_id, i64::try_from(budget).unwrap_or(i64::MAX)],
                |row| row.get::<_, String>(0),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !wake_ids.is_empty() {
            let hit_limit = wake_ids.len() >= budget;
            let mut existing_sats = Vec::new();
            for sat in ["agent_wake_receipts", "agent_wake_prompts"] {
                if table_exists(tx, sat)? {
                    existing_sats.push(sat);
                }
            }
            for wake_id in &wake_ids {
                if has_quarantine {
                    removed += tx.execute(
                        "DELETE FROM agent_lifecycle_quarantine WHERE kind = 'wake' AND id = ?1",
                        [wake_id.as_str()],
                    )?;
                }
                for sat in &existing_sats {
                    removed += tx.execute(
                        &format!("DELETE FROM {sat} WHERE wake_id = ?1"),
                        [wake_id.as_str()],
                    )?;
                }
                removed +=
                    tx.execute("DELETE FROM agent_wakes WHERE id = ?1", [wake_id.as_str()])?;
            }
            budget = budget.saturating_sub(wake_ids.len());
            if hit_limit || budget == 0 {
                return Ok((removed, true));
            }
        }
    }

    // 5. Other potentially large session-keyed tables.
    for (table, col) in [
        ("agent_source_occurrences", "room_id"),
        ("durable_workflow_runs", "session_id"),
        ("durable_workflow_hot_entities", "session_id"),
        ("durable_event_delivery_receipts", "session_id"),
    ] {
        if table_exists(tx, table)? {
            let n = tx.execute(
                &format!(
                    "DELETE FROM {table}
                     WHERE rowid IN (SELECT rowid FROM {table} WHERE {col} = ?1 LIMIT ?2)"
                ),
                params![session_id, i64::try_from(budget).unwrap_or(i64::MAX)],
            )?;
            removed += n;
            budget = budget.saturating_sub(n);
            if budget == 0 {
                return Ok((removed, true));
            }
        }
    }

    Ok((removed, false))
}

pub(crate) fn write_purge_deleted_session_step(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
    chunk_limit: usize,
) -> rusqlite::Result<u64> {
    super::overwriting_deleted(tx, || {
        // Combine caller-supplied agent IDs, any persisted pending-purge agent IDs (which already
        // captured historical/destroyed agents at delete time), and any still-present rows in
        // `agent_tasks` / `agent_inbox` BEFORE chunked deletion removes them.
        let mut all_agent_set = collect_session_agent_ids_in(tx, session_id, agent_ids)?;
        let stored_agents = load_pending_agent_ids_in(tx, session_id)?;
        let had_stored_agents = !stored_agents.is_empty();
        let stored_set: BTreeSet<String> = stored_agents.into_iter().collect();
        for id in &stored_set {
            all_agent_set.insert(id.clone());
        }
        let all_agents: Vec<String> = all_agent_set.iter().cloned().collect();
        // If a pending purge metadata row exists and we discovered additional historical agent IDs,
        // update it so later chunks keep purging their `agent.*` events and checkpoints even after
        // `agent_tasks` and `agent_inbox` are emptied.
        if had_stored_agents && all_agent_set.len() > stored_set.len() {
            let key = pending_purge_metadata_key(session_id);
            let metadata_value = serde_json::json!({
                "session_id": session_id,
                "agent_ids": all_agents,
            })
            .to_string();
            let _ = tx.execute(
                "UPDATE durable_state_metadata SET metadata_value = ?1 WHERE metadata_key = ?2",
                params![metadata_value, key],
            )?;
        }

        let (scrubbed, keep_seq) = scrub_session_deleted_tombstone_in(tx, session_id)?;
        let (chunk_removed, more_remaining) =
            purge_large_state_tables_chunk_in(tx, session_id, &all_agents, keep_seq, chunk_limit)?;
        if more_remaining {
            return Ok(((scrubbed + chunk_removed) as u64) | PURGE_STEP_MORE_REMAINING_BIT);
        }
        let final_removed = purge_session_rows_in(tx, owner_id, session_id, &all_agents, keep_seq)?;
        Ok((scrubbed + chunk_removed + final_removed) as u64)
    })
}

impl DurableKernelStateStore {
    /// Atomically persists `session.deleted` AND records `session_id` (plus all live and
    /// historical/destroyed `agent_ids`) in `pending_deleted_session_purge:<session_id>` and
    /// scrubs `peer_agent_outbox.public_answer` in ONE `state.db` transaction, eliminating any
    /// crash/kill window between deletion and pending purge registration.
    pub fn persist_session_deleted_with_pending_purge(
        &self,
        session: &RuntimeSession,
        reason: &str,
        purge_owner_id: &str,
        agent_ids: &[String],
    ) -> Result<u64, DaemonError> {
        let assistant_id = session.assistant().map(|a| a.assistant_id.clone());
        let tombstone = session.durable_deletion_tombstone();
        let payload_value = if let Some(assistant_id) = assistant_id {
            serde_json::json!({
                "session": tombstone,
                "reason": reason,
                "assistant_id": assistant_id,
            })
        } else {
            serde_json::json!({
                "session": tombstone,
                "reason": reason,
            })
        };
        let timestamp_ms = crate::session::unix_epoch_ms();
        let event_id = format!("state_evt_{timestamp_ms}_{}", super::rand_suffix());
        let payload_json =
            serde_json::to_string(&payload_value).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.encode_session_deleted",
                message: error.to_string(),
            })?;
        self.writer
            .execute(DurableWriteOperation::SessionDeleteWithPendingPurge {
                event_id,
                timestamp_ms,
                payload_json,
                owner_id: session.host_daemon_id().to_string(),
                purge_owner_id: purge_owner_id.to_string(),
                session_id: session.id().to_string(),
                agent_ids: agent_ids.to_vec(),
            })
    }

    /// Reads the merged `agent_ids` recorded in `pending_deleted_session_purge:<session_id>`
    /// (including historical/destroyed agents harvested atomically at delete time).
    pub fn pending_deleted_session_agent_ids(
        &self,
        session_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let connection = self.lock_connection("durable_state.pending_deleted_session_agent_ids")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.pending_deleted_session_agent_ids",
            message: error.to_string(),
        };
        if !connection_table_exists(&connection, "durable_state_metadata").map_err(read_err)? {
            return Ok(Vec::new());
        }
        let key = pending_purge_metadata_key(session_id);
        let mut stmt = connection
            .prepare("SELECT metadata_value FROM durable_state_metadata WHERE metadata_key = ?1")
            .map_err(read_err)?;
        let rows = stmt
            .query_map([key.as_str()], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        let mut all_agents = BTreeSet::new();
        for row in rows {
            let metadata_value = row.map_err(read_err)?;
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&metadata_value) {
                if let Some(arr) = parsed
                    .get("agent_ids")
                    .and_then(serde_json::Value::as_array)
                {
                    for id in arr.iter().filter_map(serde_json::Value::as_str) {
                        all_agents.insert(id.to_string());
                    }
                }
            }
        }
        Ok(all_agents.into_iter().collect())
    }

    /// Records one explicitly deleted `session_id` (and its `agent_ids`) for background
    /// chunked purge so a kernel restart mid-purge finishes deleting ONLY that exact Room.
    pub fn enqueue_pending_deleted_session_purge(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::EnqueuePendingSessionPurge {
                owner_id: owner_id.to_string(),
                session_id: session_id.to_string(),
                agent_ids: agent_ids.to_vec(),
                enqueued_at_ms: crate::session::unix_epoch_ms(),
            })?;
        Ok(())
    }

    /// Removes `session_id` from `pending_deleted_session_purges` once all storage purge
    /// steps (or an explicit inline failure returned to the caller) have settled.
    pub fn complete_pending_deleted_session_purge(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::CompletePendingSessionPurge {
                session_id: session_id.to_string(),
            })?;
        Ok(())
    }

    /// Lists only the explicitly deleted Rooms currently queued in `durable_state_metadata`
    /// for chunked purge.
    pub fn list_pending_deleted_session_purges(
        &self,
    ) -> Result<Vec<PendingDeletedSessionPurge>, DaemonError> {
        let connection =
            self.lock_connection("durable_state.list_pending_deleted_session_purges")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.list_pending_deleted_session_purges",
            message: error.to_string(),
        };
        if !connection_table_exists(&connection, "durable_state_metadata").map_err(read_err)? {
            return Ok(Vec::new());
        }
        let prefix_start = PENDING_PURGE_METADATA_PREFIX;
        let prefix_end = "pending_deleted_session_purge;";
        let mut stmt = connection
            .prepare(
                "SELECT owner_id, metadata_key, metadata_value, updated_at_ms
                 FROM durable_state_metadata
                 WHERE metadata_key >= ?1 AND metadata_key < ?2
                 ORDER BY updated_at_ms ASC, metadata_key ASC",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map(params![prefix_start, prefix_end], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(read_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (owner_id, metadata_key, metadata_value, updated_at_ms) = row.map_err(read_err)?;
            let Some(key_session_id) = metadata_key.strip_prefix(PENDING_PURGE_METADATA_PREFIX)
            else {
                continue;
            };
            let parsed = serde_json::from_str::<serde_json::Value>(&metadata_value).ok();
            let session_id = parsed
                .as_ref()
                .and_then(|v| v.get("session_id").and_then(serde_json::Value::as_str))
                .unwrap_or(key_session_id)
                .to_string();
            let agent_ids = parsed
                .as_ref()
                .and_then(|v| v.get("agent_ids").and_then(serde_json::Value::as_array))
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            out.push(PendingDeletedSessionPurge {
                session_id,
                owner_id,
                agent_ids,
                enqueued_at_ms: updated_at_ms.max(0) as u64,
            });
        }
        Ok(out)
    }

    /// Executes one bounded purge chunk for `session_id` in `state.db`. Truncates `state.db-wal`
    /// only on the final chunk (`more_remaining == false`) according to `wal_mode`.
    pub fn purge_deleted_session_rows_step(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_ids: &[String],
        chunk_limit: usize,
        wal_mode: StateWalTruncateMode,
    ) -> Result<StatePurgeStep, DaemonError> {
        let encoded = self
            .writer
            .execute(DurableWriteOperation::PurgeDeletedSessionStep {
                owner_id: owner_id.to_string(),
                session_id: session_id.to_string(),
                agent_ids: agent_ids.to_vec(),
                chunk_limit: chunk_limit.max(1),
                wal_mode,
            })?;
        let more_remaining = (encoded & PURGE_STEP_MORE_REMAINING_BIT) != 0;
        let wal_busy = (encoded & PURGE_STEP_WAL_BUSY_BIT) != 0;
        let removed = (encoded & !PURGE_STEP_FLAG_MASK) as usize;
        Ok(StatePurgeStep {
            removed,
            more_remaining,
            wal_busy,
        })
    }

    /// Positive proof lookup for deleting an already-deleted conversation again by ID.
    /// Returns `Some((tombstone, agent_ids))` ONLY when `durable_state_events` holds a
    /// `session.deleted` mark as the latest lifecycle event for `session_id` and it is not
    /// in `retired_sessions`. Returns `None` for unknown IDs or unloaded live Rooms.
    pub fn deleted_session_tombstone(
        &self,
        session_id: &str,
    ) -> Result<Option<(RuntimeSession, Vec<String>)>, DaemonError> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(None);
        }
        let connection = self.lock_connection("durable_state.deleted_session_tombstone")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.deleted_session_tombstone",
            message: error.to_string(),
        };
        if connection_table_exists(&connection, "retired_sessions").map_err(read_err)? {
            let retired: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM retired_sessions WHERE session_id = ?1 LIMIT 1)",
                    [session_id],
                    |row| row.get(0),
                )
                .map_err(read_err)?;
            if retired {
                return Ok(None);
            }
        }
        let latest: Option<(String, String)> = connection
            .query_row(
                "SELECT kind, payload_json FROM durable_state_events
                 WHERE subject_id = ?1
                   AND kind IN ('session.created', 'session.ended', 'session.deleted')
                 ORDER BY sequence DESC LIMIT 1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(read_err)?;
        let Some((kind, payload_json)) = latest else {
            return Ok(None);
        };
        if kind != "session.deleted" {
            return Ok(None);
        }
        let payload: serde_json::Value =
            serde_json::from_str(&payload_json).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.deleted_session_tombstone",
                message: error.to_string(),
            })?;
        let Some(session_val) = payload.get("session").cloned() else {
            return Ok(None);
        };
        let session: RuntimeSession =
            serde_json::from_value(session_val).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.deleted_session_tombstone",
                message: error.to_string(),
            })?;
        let mut agent_ids: BTreeSet<String> = session
            .agents()
            .iter()
            .map(|agent| agent.id().to_string())
            .collect();
        for table in ["agent_tasks", "agent_inbox"] {
            if connection_table_exists(&connection, table).map_err(read_err)? {
                let mut stmt = connection
                    .prepare(&format!(
                        "SELECT DISTINCT agent_id FROM {table} WHERE room_id = ?1"
                    ))
                    .map_err(read_err)?;
                let rows = stmt
                    .query_map([session_id], |row| row.get::<_, String>(0))
                    .map_err(read_err)?;
                for row in rows {
                    agent_ids.insert(row.map_err(read_err)?);
                }
            }
        }
        Ok(Some((
            session.durable_deletion_tombstone(),
            agent_ids.into_iter().collect(),
        )))
    }

    /// Finds the deleted conversation `session_id` of an assistant whose Room was already
    /// deleted (supporting re-delete by `assistant_id` for old leftovers or interrupted deletes).
    pub fn deleted_assistant_session_id(
        &self,
        assistant_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let assistant_id = assistant_id.trim();
        if assistant_id.is_empty() {
            return Ok(None);
        }
        let connection = self.lock_connection("durable_state.deleted_assistant_session_id")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.deleted_assistant_session_id",
            message: error.to_string(),
        };
        let session_id: Option<String> = connection
            .query_row(
                "SELECT subject_id FROM durable_state_events
                 WHERE kind = 'session.deleted'
                   AND subject_id IS NOT NULL
                   AND json_valid(payload_json)
                   AND (
                       json_extract(payload_json, '$.assistant_id') = ?1
                       OR json_extract(payload_json, '$.session.assistant.assistant_id') = ?1
                   )
                 ORDER BY sequence DESC LIMIT 1",
                [assistant_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_err)?;
        Ok(session_id)
    }

    /// Purges all word-bearing rows for one deleted conversation in `state.db` in bounded chunks
    /// and truncates `state.db-wal`. Returns the number of rows removed/scrubbed.
    pub fn purge_deleted_session_rows(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<usize, DaemonError> {
        // Harvest historical/destroyed agent IDs once upfront so chunked deletion of
        // `agent_tasks` and `agent_inbox` never drops them before the final pass.
        let mut all_agents: BTreeSet<String> = agent_ids.iter().cloned().collect();
        if let Ok(pending_agents) = self.pending_deleted_session_agent_ids(session_id) {
            all_agents.extend(pending_agents);
        }
        if let Ok(connection) = self.lock_connection("durable_state.purge_deleted_session_agents") {
            for table in ["agent_tasks", "agent_inbox"] {
                if connection_table_exists(&connection, table).unwrap_or(false) {
                    if let Ok(mut stmt) = connection.prepare(&format!(
                        "SELECT DISTINCT agent_id FROM {table} WHERE room_id = ?1"
                    )) {
                        if let Ok(rows) =
                            stmt.query_map([session_id], |row| row.get::<_, String>(0))
                        {
                            for id in rows.flatten() {
                                all_agents.insert(id);
                            }
                        }
                    }
                }
            }
        }
        let all_agent_list: Vec<String> = all_agents.into_iter().collect();
        let mut total = 0usize;
        loop {
            let step = self.purge_deleted_session_rows_step(
                owner_id,
                session_id,
                &all_agent_list,
                STATE_PURGE_CHUNK_ROWS,
                StateWalTruncateMode::StrictForeground,
            )?;
            total += step.removed;
            if !step.more_remaining {
                return Ok(total);
            }
            std::thread::yield_now();
        }
    }
}
