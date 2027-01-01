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
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{
    DurableKernelStateStore, DurableWriteOperation, DurableWriterCustomOp, DurableWriterHealth,
};
use crate::error::DaemonError;
use crate::prompt_attachment_storage::ref_index::{
    self, BackfillChunkProgress, PendingAttachmentDelete, OWNER_AGENT_INBOX, OWNER_AGENT_TASK,
    OWNER_CHECKPOINT_ENTITY, OWNER_DURABLE_EVENT, OWNER_OWNER_CHECKPOINT,
};
use crate::prompt_attachment_storage::{
    collect_managed_attachment_paths_from_json, ManagedAttachmentRoots,
};
use crate::session::RuntimeSession;

const DURABLE_BACKFILL_STAGE_KEY: &str = "durable_backfill_stage";
const DURABLE_BACKFILL_CURSOR_KEYS: [&str; 6] = [
    "cursor_durable_events_rowid",
    "cursor_owner_checkpoints_rowid",
    "cursor_checkpoint_entities_rowid",
    "cursor_snapshots_rowid",
    "cursor_agent_tasks_rowid",
    "cursor_agent_inbox_rowid",
];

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

const SQL_IN_CHUNK_SIZE: usize = 400;

fn placeholders(offset: usize, count: usize) -> String {
    (0..count)
        .map(|index| format!("?{}", offset + index))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Discovers every distinct `agent.*` event kind currently present in `durable_state_events`
/// using the covering range scan `kind >= 'agent.' AND kind < 'agent/'` on the kind index,
/// avoiding both full-table `LIKE` scans and any hard-coded allow-list of `agent.*` kinds.
fn distinct_agent_event_kinds(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = connection.prepare(
        "SELECT DISTINCT kind FROM durable_state_events
         WHERE kind >= 'agent.' AND kind < 'agent/'",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// Discovers distinct `owner_id` keys in `durable_state_owner_checkpoint_entities` via its
/// covering primary key index so subsequent lookups seek `(owner_id, entity_kind, entity_id)`.
fn distinct_owner_checkpoint_owners(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = connection
        .prepare("SELECT DISTINCT owner_id FROM durable_state_owner_checkpoint_entities")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// Resolves the set of agent IDs owned by `session_id` in one batched pass per table:
/// - Excludes any candidate in `foreign_live_agents` (currently living in another Room).
/// - Combines `initial` agents from the session record with `agent_tasks` / `agent_inbox`
///   candidates for `session_id`.
/// - Checks owner and legacy checkpoint tables in one indexed pass across all candidates
///   (any checkpoint pointing to another Room vetoes ownership).
/// - Checks `durable_state_events` in one indexed pass across all non-vetoed candidates using
///   dynamically discovered `agent.*` kinds (`kind >= 'agent.' AND kind < 'agent/'`, then
///   `kind IN (...) AND subject_id IN (...)` via `idx_durable_state_events_kind_subject`).
/// - Applies `unknown = keep`: a candidate seen only in `agent_tasks` or `agent_inbox` with
///   no durable ownership record proving `session_id` counts as NOT owned.
fn collect_owned_session_agents(
    connection: &Connection,
    session_id: &str,
    initial: impl IntoIterator<Item = String>,
    foreign_live_agents: &BTreeSet<String>,
) -> rusqlite::Result<BTreeSet<String>> {
    let initial_set: BTreeSet<String> = initial
        .into_iter()
        .filter(|id| !foreign_live_agents.contains(id))
        .collect();
    let mut candidates = initial_set.clone();
    for table in ["agent_tasks", "agent_inbox"] {
        if connection_table_exists(connection, table)? {
            let mut stmt = connection.prepare(&format!(
                "SELECT DISTINCT agent_id FROM {table} WHERE room_id = ?1"
            ))?;
            for id in stmt.query_map([session_id], |row| row.get::<_, String>(0))? {
                let id = id?;
                if !foreign_live_agents.contains(&id) {
                    candidates.insert(id);
                }
            }
        }
    }
    if candidates.is_empty() {
        return Ok(BTreeSet::new());
    }

    let candidate_list: Vec<String> = candidates.into_iter().collect();
    let mut vetoed = BTreeSet::<String>::new();
    let mut proven_in_deleted = initial_set;

    if connection_table_exists(connection, "durable_state_owner_checkpoint_entities")? {
        let owners = distinct_owner_checkpoint_owners(connection)?;
        if !owners.is_empty() {
            let owner_ph = placeholders(1, owners.len());
            for chunk in candidate_list.chunks(SQL_IN_CHUNK_SIZE) {
                let id_ph = placeholders(1 + owners.len(), chunk.len());
                let sql = format!(
                    "SELECT entity_id, json_extract(payload_json, '$.session_id')
                     FROM durable_state_owner_checkpoint_entities
                     WHERE owner_id IN ({owner_ph})
                       AND entity_kind = 'agents'
                       AND entity_id IN ({id_ph})
                       AND json_valid(payload_json)
                       AND json_extract(payload_json, '$.session_id') IS NOT NULL"
                );
                let mut params_vec: Vec<&dyn rusqlite::ToSql> =
                    Vec::with_capacity(owners.len() + chunk.len());
                for owner in &owners {
                    params_vec.push(owner);
                }
                for id in chunk {
                    params_vec.push(id);
                }
                let mut stmt = connection.prepare(&sql)?;
                let rows = stmt.query_map(params_vec.as_slice(), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (id, ckpt_session) = row?;
                    if ckpt_session != session_id {
                        vetoed.insert(id);
                    } else {
                        proven_in_deleted.insert(id);
                    }
                }
            }
        }
    }

    if connection_table_exists(connection, "durable_state_checkpoint_entities")? {
        let remaining: Vec<&String> = candidate_list
            .iter()
            .filter(|id| !vetoed.contains(id.as_str()))
            .collect();
        for chunk in remaining.chunks(SQL_IN_CHUNK_SIZE) {
            let id_ph = placeholders(1, chunk.len());
            let sql = format!(
                "SELECT entity_id, json_extract(payload_json, '$.session_id')
                 FROM durable_state_checkpoint_entities
                 WHERE entity_kind = 'agents'
                   AND entity_id IN ({id_ph})
                   AND json_valid(payload_json)
                   AND json_extract(payload_json, '$.session_id') IS NOT NULL"
            );
            let params_vec: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| *id as &dyn rusqlite::ToSql).collect();
            let mut stmt = connection.prepare(&sql)?;
            let rows = stmt.query_map(params_vec.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, ckpt_session) = row?;
                if ckpt_session != session_id {
                    vetoed.insert(id);
                } else {
                    proven_in_deleted.insert(id);
                }
            }
        }
    }

    let mut latest_event_session = HashMap::<String, (i64, String)>::new();
    let remaining: Vec<&String> = candidate_list
        .iter()
        .filter(|id| !vetoed.contains(id.as_str()))
        .collect();
    if !remaining.is_empty() {
        let agent_kinds = distinct_agent_event_kinds(connection)?;
        if !agent_kinds.is_empty() {
            let kind_ph = placeholders(1, agent_kinds.len());
            for chunk in remaining.chunks(SQL_IN_CHUNK_SIZE) {
                let id_ph = placeholders(1 + agent_kinds.len(), chunk.len());
                let sql = format!(
                    "SELECT subject_id, sequence,
                            COALESCE(json_extract(payload_json, '$.agent.session_id'), json_extract(payload_json, '$.session_id'))
                     FROM durable_state_events
                     WHERE kind IN ({kind_ph})
                       AND subject_id IN ({id_ph})
                       AND json_valid(payload_json)
                       AND COALESCE(json_extract(payload_json, '$.agent.session_id'), json_extract(payload_json, '$.session_id')) IS NOT NULL"
                );
                let mut params_vec: Vec<&dyn rusqlite::ToSql> =
                    Vec::with_capacity(agent_kinds.len() + chunk.len());
                for kind in &agent_kinds {
                    params_vec.push(kind);
                }
                for id in chunk {
                    params_vec.push(*id);
                }
                let mut stmt = connection.prepare(&sql)?;
                let rows = stmt.query_map(params_vec.as_slice(), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows {
                    let (id, seq, ev_session) = row?;
                    let replace = latest_event_session
                        .get(&id)
                        .is_none_or(|(prev_seq, _)| seq > *prev_seq);
                    if replace {
                        latest_event_session.insert(id, (seq, ev_session));
                    }
                }
            }
        }
    }

    let mut owned = BTreeSet::new();
    for id in candidate_list {
        if vetoed.contains(&id) {
            continue;
        }
        let is_owned = match latest_event_session.get(&id) {
            Some((_, ev_session)) => ev_session == session_id,
            None => proven_in_deleted.contains(&id),
        };
        if is_owned {
            owned.insert(id);
        }
    }
    Ok(owned)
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
    let all_agents: Vec<String> = agent_ids
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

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
    if !all_agents.is_empty() {
        let agent_kinds = distinct_agent_event_kinds(tx)?;
        if !agent_kinds.is_empty() {
            let kind_ph = placeholders(1, agent_kinds.len());
            for chunk in all_agents.chunks(SQL_IN_CHUNK_SIZE) {
                let id_ph = placeholders(1 + agent_kinds.len(), chunk.len());
                let sess_param = 1 + agent_kinds.len() + chunk.len();
                let sql = format!(
                    "DELETE FROM durable_state_events
                     WHERE kind IN ({kind_ph})
                       AND subject_id IN ({id_ph})
                       AND (
                           NOT json_valid(payload_json)
                           OR COALESCE(json_extract(payload_json, '$.agent.session_id'), json_extract(payload_json, '$.session_id')) IS NULL
                           OR COALESCE(json_extract(payload_json, '$.agent.session_id'), json_extract(payload_json, '$.session_id')) = ?{sess_param}
                       )"
                );
                let mut params_vec: Vec<&dyn rusqlite::ToSql> =
                    Vec::with_capacity(agent_kinds.len() + chunk.len() + 1);
                for kind in &agent_kinds {
                    params_vec.push(kind);
                }
                for id in chunk {
                    params_vec.push(id);
                }
                params_vec.push(&session_id);
                removed += tx.execute(&sql, params_vec.as_slice())?;
            }
        }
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
    if !all_agents.is_empty() {
        if table_exists(tx, "durable_state_owner_checkpoint_entities")? {
            let owners = distinct_owner_checkpoint_owners(tx)?;
            if !owners.is_empty() {
                let owner_ph = placeholders(1, owners.len());
                for chunk in all_agents.chunks(SQL_IN_CHUNK_SIZE) {
                    let id_ph = placeholders(1 + owners.len(), chunk.len());
                    let sess_param = 1 + owners.len() + chunk.len();
                    let sql = format!(
                        "DELETE FROM durable_state_owner_checkpoint_entities
                         WHERE owner_id IN ({owner_ph})
                           AND entity_kind = 'agents'
                           AND entity_id IN ({id_ph})
                           AND (
                               NOT json_valid(payload_json)
                               OR json_extract(payload_json, '$.session_id') IS NULL
                               OR json_extract(payload_json, '$.session_id') = ?{sess_param}
                           )"
                    );
                    let mut params_vec: Vec<&dyn rusqlite::ToSql> =
                        Vec::with_capacity(owners.len() + chunk.len() + 1);
                    for owner in &owners {
                        params_vec.push(owner);
                    }
                    for id in chunk {
                        params_vec.push(id);
                    }
                    params_vec.push(&session_id);
                    removed += tx.execute(&sql, params_vec.as_slice())?;
                }
            }
        }
        if table_exists(tx, "durable_state_checkpoint_entities")? {
            for chunk in all_agents.chunks(SQL_IN_CHUNK_SIZE) {
                let id_ph = placeholders(1, chunk.len());
                let sess_param = 1 + chunk.len();
                let sql = format!(
                    "DELETE FROM durable_state_checkpoint_entities
                     WHERE entity_kind = 'agents'
                       AND entity_id IN ({id_ph})
                       AND (
                           NOT json_valid(payload_json)
                           OR json_extract(payload_json, '$.session_id') IS NULL
                           OR json_extract(payload_json, '$.session_id') = ?{sess_param}
                       )"
                );
                let mut params_vec: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
                for id in chunk {
                    params_vec.push(id);
                }
                params_vec.push(&session_id);
                removed += tx.execute(&sql, params_vec.as_slice())?;
            }
        }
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
        if table_exists(tx, "agent_registration_labels")?
            && table_exists(tx, "agent_registrations")?
        {
            removed += tx.execute(
                "DELETE FROM agent_registration_labels
                 WHERE registration_id IN (
                     SELECT id FROM agent_registrations
                     WHERE task_id IN (SELECT task_id FROM agent_tasks WHERE room_id = ?1)
                 )",
                [session_id],
            )?;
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
            let roots = ref_index::active_attachment_roots();
            ref_index::replace_snapshot_refs_from_json(tx, snapshot_id, &encoded, &roots)?;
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
    let latest: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT sequence, event_id, payload_json FROM durable_state_events
             WHERE kind = 'session.deleted' AND subject_id = ?1
             ORDER BY sequence DESC LIMIT 1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((seq, event_id, payload_json)) = latest else {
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
    if updated > 0 {
        ref_index::delete_refs_for_owner(tx, OWNER_DURABLE_EVENT, &event_id)?;
    }
    Ok((updated, Some(seq)))
}

pub(crate) fn write_purge_deleted_session(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    agent_ids: &[String],
) -> rusqlite::Result<u64> {
    super::overwriting_deleted(tx, || {
        // Durably record candidate managed attachment paths BEFORE deleting any rows so a
        // crash or restart after commit still finishes unlinking unreferenced files.
        let now_ms = crate::session::unix_epoch_ms();
        ref_index::enqueue_session_pending_deletes_in(tx, session_id, agent_ids, now_ms)?;
        if !ref_index::is_backfill_complete(tx)? {
            let roots = ref_index::active_attachment_roots();
            let preindex =
                collect_preindex_durable_session_paths_in(tx, session_id, agent_ids, &roots)?;
            ref_index::enqueue_pending_delete_paths(tx, &preindex, now_ms)?;
        }
        let (scrubbed, keep_seq) = scrub_session_deleted_tombstone_in(tx, session_id)?;
        let removed = purge_session_rows_in(tx, owner_id, session_id, agent_ids, keep_seq)?;
        Ok((scrubbed + removed) as u64)
    })
}

impl DurableKernelStateStore {
    /// Whether `session_id` has a durable `session.deleted` mark as its latest lifecycle event
    /// and is not in `retired_sessions`. Returns `false` for live Rooms, closed/archived (retired)
    /// Rooms, and Rooms belonging to other kernels.
    pub fn session_deletion_recorded(&self, session_id: &str) -> Result<bool, DaemonError> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(false);
        }
        let connection = self.lock_connection("durable_state.session_deletion_recorded")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.session_deletion_recorded",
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
                return Ok(false);
            }
        }
        let latest_kind: Option<String> = connection
            .query_row(
                "SELECT kind FROM durable_state_events
                 WHERE subject_id = ?1
                   AND kind IN ('session.created', 'session.ended', 'session.deleted')
                 ORDER BY sequence DESC LIMIT 1",
                [session_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_err)?;
        Ok(latest_kind.as_deref() == Some("session.deleted"))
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
        let agent_ids = collect_owned_session_agents(
            &connection,
            session_id,
            session.agents().iter().map(|agent| agent.id().to_string()),
            &BTreeSet::new(),
        )
        .map_err(read_err)?;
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

    /// Resolves the single authoritative list of agent IDs owned by `session_id` before any
    /// store deletes rows, excluding any agent currently living in another Room
    /// (`foreign_live_agents`) and applying positive-proof ownership (`unknown = keep`).
    pub fn resolve_owned_session_agents(
        &self,
        session_id: &str,
        initial_agent_ids: &[String],
        foreign_live_agents: &BTreeSet<String>,
    ) -> Result<Vec<String>, DaemonError> {
        let connection = self.lock_connection("durable_state.resolve_owned_session_agents")?;
        let owned = collect_owned_session_agents(
            &connection,
            session_id,
            initial_agent_ids.iter().cloned(),
            foreign_live_agents,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.resolve_owned_session_agents",
            message: error.to_string(),
        })?;
        Ok(owned.into_iter().collect())
    }

    /// Purges all word-bearing rows for one deleted conversation in `state.db` and truncates
    /// `state.db-wal`. Returns the number of rows removed/scrubbed.
    pub fn purge_deleted_session_rows(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<usize, DaemonError> {
        let count = self
            .writer
            .execute(DurableWriteOperation::PurgeDeletedSession {
                owner_id: owner_id.to_string(),
                session_id: session_id.to_string(),
                agent_ids: agent_ids.to_vec(),
            })?;
        Ok(count as usize)
    }

    pub fn attachment_roots(&self) -> ManagedAttachmentRoots {
        self.attachment_roots_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(ManagedAttachmentRoots::current)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_attachment_roots_for_tests(&self, roots: ManagedAttachmentRoots) {
        *self
            .attachment_roots_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(roots);
    }

    pub fn is_managed_attachment_index_ready(&self) -> Result<bool, DaemonError> {
        let connection = self.lock_connection("durable_state.attachment_index_ready")?;
        ref_index::is_backfill_complete(&connection).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.attachment_index_ready",
            message: error.to_string(),
        })
    }

    /// Single-key indexed lookup on `managed_attachment_refs(attachment_path, ...)`.
    /// Runs on the read-only connection and never scans `durable_state_events`.
    pub fn is_managed_attachment_referenced(&self, path: &Path) -> Result<bool, DaemonError> {
        let connection = self.lock_connection("durable_state.is_attachment_referenced")?;
        ref_index::is_attachment_referenced(&connection, path).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.is_attachment_referenced",
                message: error.to_string(),
            }
        })
    }

    pub fn list_pending_managed_attachment_deletes(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingAttachmentDelete>, DaemonError> {
        let connection = self.lock_connection("durable_state.list_pending_attachment_deletes")?;
        ref_index::list_pending_delete_paths(&connection, limit).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.list_pending_attachment_deletes",
                message: error.to_string(),
            }
        })
    }

    pub fn enqueue_pending_managed_attachment_deletes(
        &self,
        paths: &BTreeSet<PathBuf>,
    ) -> Result<usize, DaemonError> {
        if paths.is_empty() {
            return Ok(0);
        }
        let paths_owned = paths.clone();
        let now_ms = crate::session::unix_epoch_ms();
        self.run_attachment_custom_write(
            "durable_state.enqueue_pending_attachment_deletes",
            move |conn| ref_index::enqueue_pending_delete_paths(conn, &paths_owned, now_ms),
        )
    }

    pub fn clear_pending_managed_attachment_deletes(
        &self,
        entries: &[PendingAttachmentDelete],
    ) -> Result<usize, DaemonError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let entries_owned = entries.to_vec();
        self.run_attachment_custom_write(
            "durable_state.clear_pending_attachment_deletes",
            move |conn| ref_index::clear_pending_delete_paths(conn, &entries_owned),
        )
    }

    fn run_attachment_custom_write<T, F>(
        &self,
        operation: &'static str,
        f: F,
    ) -> Result<T, DaemonError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        struct FnOp<T, F> {
            f: Option<F>,
            reply: mpsc::Sender<Result<T, String>>,
        }
        impl<T, F> std::fmt::Debug for FnOp<T, F> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("AttachmentRefCustomWrite")
            }
        }
        impl<
                T: Send + 'static,
                F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
            > DurableWriterCustomOp for FnOp<T, F>
        {
            fn execute(
                mut self: Box<Self>,
                connection: &mut Connection,
                _health: &DurableWriterHealth,
            ) -> bool {
                let Some(f) = self.f.take() else {
                    return false;
                };
                let result = f(connection).map_err(|error| error.to_string());
                let _ = self.reply.send(result);
                false
            }
        }
        let (tx, rx) = mpsc::channel();
        self.enqueue_custom_write(Box::new(FnOp {
            f: Some(f),
            reply: tx,
        }))
        .map_err(|_| DaemonError::LocalTransport {
            operation,
            message: "durable state writer closed".to_string(),
        })?;
        rx.recv()
            .map_err(|_| DaemonError::LocalTransport {
                operation,
                message: "durable state writer dropped response".to_string(),
            })?
            .map_err(|message| DaemonError::LocalTransport { operation, message })
    }

    /// Advances pre-index backfill by at most `chunk_size` rows on `state.db`, reading
    /// on the read-only connection, parsing outside all SQLite locks, and committing the
    /// indexed references and cursor through the serialized writer.
    pub fn backfill_managed_attachment_refs_chunk(
        &self,
        chunk_size: usize,
    ) -> Result<BackfillChunkProgress, DaemonError> {
        let limit = chunk_size.clamp(1, 1000) as i64;
        let (needle_a, needle_b) = ref_index::attachment_marker_needles();
        let (stage, cursor) = {
            let connection = self.lock_connection("durable_state.attachment_backfill_state")?;
            let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                operation: "durable_state.attachment_backfill_state",
                message: error.to_string(),
            };
            if ref_index::is_backfill_complete(&connection).map_err(read_err)? {
                return Ok(BackfillChunkProgress {
                    complete: true,
                    rows_scanned: 0,
                    refs_indexed: 0,
                });
            }
            let stage = ref_index::read_backfill_cursor(&connection, DURABLE_BACKFILL_STAGE_KEY)
                .map_err(read_err)?
                .clamp(0, (DURABLE_BACKFILL_CURSOR_KEYS.len() - 1) as i64)
                as usize;
            let cursor =
                ref_index::read_backfill_cursor(&connection, DURABLE_BACKFILL_CURSOR_KEYS[stage])
                    .map_err(read_err)?;
            (stage, cursor)
        };

        enum BackfillSourceKey {
            DurableEvent(String),
            OwnerCheckpoint(String, String, String),
            CheckpointEntity(String, String),
            AgentTask(String),
            AgentInbox(i64),
        }
        struct BackfillRefEntry {
            source_key: BackfillSourceKey,
            owner_id: String,
            session_id: Option<String>,
            agent_id: Option<String>,
            scanned_payload: String,
            paths: BTreeSet<PathBuf>,
        }
        type DurableEventBackfillRow = (i64, String, String, Option<String>, Option<String>);
        let roots = self.attachment_roots();
        enum ExtractedStage {
            Standard {
                owner_kind: &'static str,
                rows_scanned: usize,
                next_cursor: i64,
                entries: Vec<BackfillRefEntry>,
            },
            Snapshots {
                rows_scanned: usize,
                next_cursor: i64,
                snapshot_ids: Vec<i64>,
            },
        }

        let extracted = match stage {
            0 => {
                // durable_state_events
                let rows: Vec<DurableEventBackfillRow> = {
                    let conn = self.lock_connection("durable_state.backfill_events")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_events",
                        message: error.to_string(),
                    };
                    let mut stmt = conn
                        .prepare_cached(
                            "SELECT rowid, event_id, kind, subject_id,
                                    CASE
                                      WHEN instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0
                                      THEN payload_json ELSE NULL
                                    END
                             FROM durable_state_events
                             WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                        )
                        .map_err(read_err)?;
                    let mapped = stmt
                        .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                            ))
                        })
                        .map_err(read_err)?;
                    mapped
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(read_err)?
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut entries = Vec::new();
                for (_rowid, event_id, kind, subject_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            let (session_id, agent_id) = ref_index::extract_scope_from_durable_json(
                                &kind,
                                subject_id.as_deref(),
                                &json,
                            );
                            entries.push(BackfillRefEntry {
                                source_key: BackfillSourceKey::DurableEvent(event_id.clone()),
                                owner_id: event_id,
                                session_id,
                                agent_id,
                                scanned_payload: json,
                                paths,
                            });
                        }
                    }
                }
                ExtractedStage::Standard {
                    owner_kind: OWNER_DURABLE_EVENT,
                    rows_scanned,
                    next_cursor,
                    entries,
                }
            }
            1 => {
                // durable_state_owner_checkpoint_entities
                let rows: Vec<(i64, String, String, String, Option<String>)> = {
                    let conn = self.lock_connection("durable_state.backfill_owner_checkpoints")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_owner_checkpoints",
                        message: error.to_string(),
                    };
                    if !connection_table_exists(&conn, "durable_state_owner_checkpoint_entities")
                        .map_err(read_err)?
                    {
                        Vec::new()
                    } else {
                        let mut stmt = conn
                            .prepare_cached(
                                "SELECT rowid, owner_id, entity_kind, entity_id,
                                        CASE
                                          WHEN instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0
                                          THEN payload_json ELSE NULL
                                        END
                                 FROM durable_state_owner_checkpoint_entities
                                 WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                            )
                            .map_err(read_err)?;
                        let mapped = stmt
                            .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                                Ok((
                                    row.get(0)?,
                                    row.get(1)?,
                                    row.get(2)?,
                                    row.get(3)?,
                                    row.get(4)?,
                                ))
                            })
                            .map_err(read_err)?;
                        mapped
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(read_err)?
                    }
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut entries = Vec::new();
                for (_rowid, owner_id, entity_kind, entity_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            let (session_id, agent_id) = ref_index::extract_scope_from_durable_json(
                                &entity_kind,
                                Some(entity_id.as_str()),
                                &json,
                            );
                            entries.push(BackfillRefEntry {
                                owner_id: format!("{owner_id}:{entity_kind}:{entity_id}"),
                                source_key: BackfillSourceKey::OwnerCheckpoint(
                                    owner_id,
                                    entity_kind,
                                    entity_id,
                                ),
                                session_id,
                                agent_id,
                                scanned_payload: json,
                                paths,
                            });
                        }
                    }
                }
                ExtractedStage::Standard {
                    owner_kind: OWNER_OWNER_CHECKPOINT,
                    rows_scanned,
                    next_cursor,
                    entries,
                }
            }
            2 => {
                // durable_state_checkpoint_entities (legacy)
                let rows: Vec<(i64, String, String, Option<String>)> = {
                    let conn =
                        self.lock_connection("durable_state.backfill_checkpoint_entities")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_checkpoint_entities",
                        message: error.to_string(),
                    };
                    if !connection_table_exists(&conn, "durable_state_checkpoint_entities")
                        .map_err(read_err)?
                    {
                        Vec::new()
                    } else {
                        let mut stmt = conn
                            .prepare_cached(
                                "SELECT rowid, entity_kind, entity_id,
                                        CASE
                                          WHEN instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0
                                          THEN payload_json ELSE NULL
                                        END
                                 FROM durable_state_checkpoint_entities
                                 WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                            )
                            .map_err(read_err)?;
                        let mapped = stmt
                            .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                            })
                            .map_err(read_err)?;
                        mapped
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(read_err)?
                    }
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut entries = Vec::new();
                for (_rowid, entity_kind, entity_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            let (session_id, agent_id) = ref_index::extract_scope_from_durable_json(
                                &entity_kind,
                                Some(entity_id.as_str()),
                                &json,
                            );
                            entries.push(BackfillRefEntry {
                                owner_id: format!("{entity_kind}:{entity_id}"),
                                source_key: BackfillSourceKey::CheckpointEntity(
                                    entity_kind,
                                    entity_id,
                                ),
                                session_id,
                                agent_id,
                                scanned_payload: json,
                                paths,
                            });
                        }
                    }
                }
                ExtractedStage::Standard {
                    owner_kind: OWNER_CHECKPOINT_ENTITY,
                    rows_scanned,
                    next_cursor,
                    entries,
                }
            }
            3 => {
                // durable_state_snapshots
                let rows: Vec<(i64, i64, Option<String>)> = {
                    let conn = self.lock_connection("durable_state.backfill_snapshots")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_snapshots",
                        message: error.to_string(),
                    };
                    if !connection_table_exists(&conn, "durable_state_snapshots")
                        .map_err(read_err)?
                    {
                        Vec::new()
                    } else {
                        let mut stmt = conn
                            .prepare_cached(
                                "SELECT rowid, snapshot_id,
                                        CASE
                                          WHEN instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0
                                          THEN payload_json ELSE NULL
                                        END
                                 FROM durable_state_snapshots
                                 WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                            )
                            .map_err(read_err)?;
                        let mapped = stmt
                            .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                            })
                            .map_err(read_err)?;
                        mapped
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(read_err)?
                    }
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let snapshot_ids = rows
                    .into_iter()
                    .filter_map(|(_rowid, sid, maybe_json)| maybe_json.map(|_| sid))
                    .collect();
                ExtractedStage::Snapshots {
                    rows_scanned,
                    next_cursor,
                    snapshot_ids,
                }
            }
            4 => {
                // agent_tasks
                let rows: Vec<(i64, String, String, String, Option<String>)> = {
                    let conn = self.lock_connection("durable_state.backfill_agent_tasks")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_agent_tasks",
                        message: error.to_string(),
                    };
                    if !connection_table_exists(&conn, "agent_tasks").map_err(read_err)? {
                        Vec::new()
                    } else {
                        let mut stmt = conn
                            .prepare_cached(
                                "SELECT rowid, task_id, room_id, agent_id,
                                        CASE
                                          WHEN instr(payload, ?2) > 0 OR instr(payload, ?3) > 0
                                          THEN payload ELSE NULL
                                        END
                                 FROM agent_tasks
                                 WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                            )
                            .map_err(read_err)?;
                        let mapped = stmt
                            .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                                Ok((
                                    row.get(0)?,
                                    row.get(1)?,
                                    row.get(2)?,
                                    row.get(3)?,
                                    row.get(4)?,
                                ))
                            })
                            .map_err(read_err)?;
                        mapped
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(read_err)?
                    }
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut entries = Vec::new();
                for (_rowid, task_id, room_id, agent_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            entries.push(BackfillRefEntry {
                                source_key: BackfillSourceKey::AgentTask(task_id.clone()),
                                owner_id: task_id,
                                session_id: (!room_id.is_empty()).then_some(room_id),
                                agent_id: (!agent_id.is_empty()).then_some(agent_id),
                                scanned_payload: json,
                                paths,
                            });
                        }
                    }
                }
                ExtractedStage::Standard {
                    owner_kind: OWNER_AGENT_TASK,
                    rows_scanned,
                    next_cursor,
                    entries,
                }
            }
            _ => {
                // agent_inbox
                let rows: Vec<(i64, i64, String, String, Option<String>)> = {
                    let conn = self.lock_connection("durable_state.backfill_agent_inbox")?;
                    let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                        operation: "durable_state.backfill_agent_inbox",
                        message: error.to_string(),
                    };
                    if !connection_table_exists(&conn, "agent_inbox").map_err(read_err)? {
                        Vec::new()
                    } else {
                        let mut stmt = conn
                            .prepare_cached(
                                "SELECT rowid, sequence, room_id, agent_id,
                                        CASE
                                          WHEN instr(payload, ?2) > 0 OR instr(payload, ?3) > 0
                                          THEN payload ELSE NULL
                                        END
                                 FROM agent_inbox
                                 WHERE rowid > ?1 ORDER BY rowid ASC LIMIT ?4",
                            )
                            .map_err(read_err)?;
                        let mapped = stmt
                            .query_map(params![cursor, needle_a, needle_b, limit], |row| {
                                Ok((
                                    row.get(0)?,
                                    row.get(1)?,
                                    row.get(2)?,
                                    row.get(3)?,
                                    row.get(4)?,
                                ))
                            })
                            .map_err(read_err)?;
                        mapped
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(read_err)?
                    }
                };
                let rows_scanned = rows.len();
                let next_cursor = rows.last().map(|r| r.0).unwrap_or(cursor);
                let mut entries = Vec::new();
                for (_rowid, seq, room_id, agent_id, maybe_json) in rows {
                    if let Some(json) = maybe_json {
                        let mut paths = BTreeSet::new();
                        collect_managed_attachment_paths_from_json(&json, &roots, &mut paths);
                        if !paths.is_empty() {
                            entries.push(BackfillRefEntry {
                                source_key: BackfillSourceKey::AgentInbox(seq),
                                owner_id: seq.to_string(),
                                session_id: (!room_id.is_empty()).then_some(room_id),
                                agent_id: (!agent_id.is_empty()).then_some(agent_id),
                                scanned_payload: json,
                                paths,
                            });
                        }
                    }
                }
                ExtractedStage::Standard {
                    owner_kind: OWNER_AGENT_INBOX,
                    rows_scanned,
                    next_cursor,
                    entries,
                }
            }
        };

        let cursor_key = DURABLE_BACKFILL_CURSOR_KEYS[stage];
        let is_last_stage = stage + 1 >= DURABLE_BACKFILL_CURSOR_KEYS.len();
        self.run_attachment_custom_write(
            "durable_state.commit_attachment_backfill_chunk",
            move |conn| {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (rows_scanned, next_cursor, refs_indexed) = match extracted {
                    ExtractedStage::Standard {
                        owner_kind,
                        rows_scanned,
                        next_cursor,
                        entries,
                    } => {
                        let mut refs_indexed = 0usize;
                        for entry in &entries {
                            // Re-verify row existence and freshness inside the write tx so a
                            // Room delete or in-place scrub between read and commit cannot
                            // insert phantom refs.
                            let current_payload: Option<String> = match &entry.source_key {
                                BackfillSourceKey::DurableEvent(event_id) => tx
                                    .query_row(
                                        "SELECT payload_json FROM durable_state_events
                                         WHERE event_id = ?1",
                                        [event_id.as_str()],
                                        |row| row.get(0),
                                    )
                                    .optional()?,
                                BackfillSourceKey::OwnerCheckpoint(
                                    owner_id,
                                    entity_kind,
                                    entity_id,
                                ) => tx
                                    .query_row(
                                        "SELECT payload_json
                                         FROM durable_state_owner_checkpoint_entities
                                         WHERE owner_id = ?1 AND entity_kind = ?2 AND entity_id = ?3",
                                        params![
                                            owner_id.as_str(),
                                            entity_kind.as_str(),
                                            entity_id.as_str()
                                        ],
                                        |row| row.get(0),
                                    )
                                    .optional()?,
                                BackfillSourceKey::CheckpointEntity(entity_kind, entity_id) => tx
                                    .query_row(
                                        "SELECT payload_json
                                         FROM durable_state_checkpoint_entities
                                         WHERE entity_kind = ?1 AND entity_id = ?2",
                                        params![entity_kind.as_str(), entity_id.as_str()],
                                        |row| row.get(0),
                                    )
                                    .optional()?,
                                BackfillSourceKey::AgentTask(task_id) => tx
                                    .query_row(
                                        "SELECT payload FROM agent_tasks WHERE task_id = ?1",
                                        [task_id.as_str()],
                                        |row| row.get(0),
                                    )
                                    .optional()?,
                                BackfillSourceKey::AgentInbox(sequence) => tx
                                    .query_row(
                                        "SELECT payload FROM agent_inbox WHERE sequence = ?1",
                                        [*sequence],
                                        |row| row.get(0),
                                    )
                                    .optional()?,
                            };
                            let Some(current_payload) = current_payload else {
                                continue;
                            };
                            if current_payload == entry.scanned_payload {
                                refs_indexed += ref_index::insert_refs_for_paths(
                                    &tx,
                                    owner_kind,
                                    &entry.owner_id,
                                    entry.session_id.as_deref(),
                                    entry.agent_id.as_deref(),
                                    &entry.paths,
                                )?;
                            } else {
                                refs_indexed += ref_index::replace_refs_from_json(
                                    &tx,
                                    owner_kind,
                                    &entry.owner_id,
                                    entry.session_id.as_deref(),
                                    entry.agent_id.as_deref(),
                                    &current_payload,
                                    &roots,
                                )?;
                            }
                        }
                        (rows_scanned, next_cursor, refs_indexed)
                    }
                    ExtractedStage::Snapshots {
                        rows_scanned,
                        next_cursor,
                        snapshot_ids,
                    } => {
                        let mut refs_indexed = 0usize;
                        for snapshot_id in &snapshot_ids {
                            let current_json: Option<String> = tx
                                .query_row(
                                    "SELECT payload_json FROM durable_state_snapshots
                                     WHERE snapshot_id = ?1",
                                    [*snapshot_id],
                                    |row| row.get(0),
                                )
                                .optional()?;
                            let Some(current_json) = current_json else {
                                continue;
                            };
                            refs_indexed += ref_index::replace_snapshot_refs_from_json(
                                &tx,
                                *snapshot_id,
                                &current_json,
                                &roots,
                            )?;
                        }
                        (rows_scanned, next_cursor, refs_indexed)
                    }
                };
                ref_index::write_backfill_cursor(&tx, cursor_key, next_cursor)?;
                let stage_exhausted = (rows_scanned as i64) < limit;
                let complete = stage_exhausted && is_last_stage;
                if stage_exhausted {
                    if is_last_stage {
                        ref_index::mark_backfill_complete(&tx)?;
                    } else {
                        ref_index::write_backfill_cursor(
                            &tx,
                            DURABLE_BACKFILL_STAGE_KEY,
                            (stage + 1) as i64,
                        )?;
                    }
                }
                tx.commit()?;
                Ok(BackfillChunkProgress {
                    complete,
                    rows_scanned,
                    refs_indexed,
                })
            },
        )
    }
}

/// Session-scoped pre-index fallback used ONLY if a Room is deleted before one-time
/// background backfill completes on `state.db`.
fn collect_preindex_durable_session_paths_in(
    tx: &Transaction<'_>,
    session_id: &str,
    all_agents: &[String],
    roots: &ManagedAttachmentRoots,
) -> rusqlite::Result<BTreeSet<PathBuf>> {
    let mut out = BTreeSet::new();
    let (needle_a, needle_b) = ref_index::attachment_marker_needles();
    let collect_param =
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
    collect_param(
        "SELECT payload_json FROM durable_state_events
         WHERE subject_id = ?1
           AND (instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0)",
        session_id,
        &mut out,
    )?;
    for agent_id in all_agents {
        collect_param(
            "SELECT payload_json FROM durable_state_events
             WHERE subject_id = ?1 AND kind LIKE 'agent.%'
               AND (instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0)",
            agent_id,
            &mut out,
        )?;
    }
    for table in [
        "durable_state_owner_checkpoint_entities",
        "durable_state_checkpoint_entities",
    ] {
        if table_exists(tx, table)? {
            collect_param(
                &format!(
                    "SELECT payload_json FROM {table}
                     WHERE entity_kind = 'sessions' AND entity_id = ?1
                       AND (instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0)"
                ),
                session_id,
                &mut out,
            )?;
            for agent_id in all_agents {
                collect_param(
                    &format!(
                        "SELECT payload_json FROM {table}
                         WHERE entity_kind = 'agents' AND entity_id = ?1
                           AND (instr(payload_json, ?2) > 0 OR instr(payload_json, ?3) > 0)"
                    ),
                    agent_id,
                    &mut out,
                )?;
            }
        }
    }
    for table in ["agent_tasks", "agent_inbox"] {
        if table_exists(tx, table)? {
            collect_param(
                &format!(
                    "SELECT payload FROM {table}
                     WHERE room_id = ?1
                       AND (instr(payload, ?2) > 0 OR instr(payload, ?3) > 0)"
                ),
                session_id,
                &mut out,
            )?;
        }
    }
    Ok(out)
}
