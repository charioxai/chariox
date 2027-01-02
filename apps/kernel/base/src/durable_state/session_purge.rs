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

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::session::RuntimeSession;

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

/// Durable `session.deleted` reason written when deleting a hidden deployment copy session.
/// Used on startup to finish any copy purge that was interrupted or failed before completing.
pub const DEPLOYMENT_COPY_DELETE_REASON: &str = "runtime_delete_deployment_copy";

/// Durable event kind recording opaque `(owner_id, publication_id)` pairs removed by an explicit
/// `WorkflowRemove` so deployment-copy deletion can finish cleanly after a failure or hard stop.
pub const WORKFLOW_PUBLICATIONS_DELETED_EVENT_KIND: &str = "workflow.publications_deleted";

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
    let deleted_publication_ids = payload.get("deleted_publication_ids").cloned();
    let mut new_value = serde_json::json!({
        "session": scrubbed,
        "reason": reason,
    });
    if let Some(obj) = new_value.as_object_mut() {
        if let Some(assistant_id) = assistant_id {
            obj.insert(
                "assistant_id".to_string(),
                serde_json::Value::String(assistant_id),
            );
        }
        if let Some(deleted_publication_ids) = deleted_publication_ids {
            obj.insert(
                "deleted_publication_ids".to_string(),
                deleted_publication_ids,
            );
        }
    }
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

    /// Positive proof lookup of every `(owner_id, publication_id)` explicitly marked deleted by a
    /// stored `session.deleted` tombstone or `workflow.publications_deleted` event. Never reads or
    /// decodes `retired_sessions`.
    pub fn deleted_publication_marks(&self) -> Result<Vec<(String, String)>, DaemonError> {
        let connection = self.lock_connection("durable_state.deleted_publication_marks")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.deleted_publication_marks",
            message: error.to_string(),
        };
        let mut stmt = connection
            .prepare(
                "SELECT json_extract(payload_json, '$.deleted_publication_ids')
                 FROM durable_state_events
                 WHERE kind IN ('session.deleted', ?1)
                   AND json_valid(payload_json)
                   AND json_extract(payload_json, '$.deleted_publication_ids') IS NOT NULL",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([WORKFLOW_PUBLICATIONS_DELETED_EVENT_KIND], |row| {
                row.get::<_, String>(0)
            })
            .map_err(read_err)?;
        let mut marks = BTreeSet::new();
        for row in rows {
            let raw = row.map_err(read_err)?;
            let pairs: Vec<(String, String)> =
                serde_json::from_str(&raw).map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.deleted_publication_marks",
                    message: error.to_string(),
                })?;
            for pair in pairs {
                marks.insert(pair);
            }
        }
        Ok(marks.into_iter().collect())
    }

    /// Reads opaque `(owner_id, publication_id)` deletion marks recorded on `session_id`'s latest
    /// `session.deleted` tombstone (empty if none were recorded).
    pub fn deleted_session_publication_marks(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, String)>, DaemonError> {
        let connection = self.lock_connection("durable_state.deleted_session_publication_marks")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.deleted_session_publication_marks",
            message: error.to_string(),
        };
        let raw: Option<String> = connection
            .query_row(
                "SELECT json_extract(payload_json, '$.deleted_publication_ids')
                 FROM durable_state_events
                 WHERE kind = 'session.deleted'
                   AND subject_id = ?1
                   AND json_valid(payload_json)
                   AND json_extract(payload_json, '$.deleted_publication_ids') IS NOT NULL
                 ORDER BY sequence DESC LIMIT 1",
                [session_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_err)?;
        let Some(raw) = raw else {
            return Ok(Vec::new());
        };
        serde_json::from_str(&raw).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.deleted_session_publication_marks",
            message: error.to_string(),
        })
    }

    /// Positive proof lookup of every deleted deployment copy session whose latest lifecycle event
    /// is `session.deleted` (with `DEPLOYMENT_COPY_DELETE_REASON`) and which is no longer in
    /// `retired_sessions`.
    pub fn deleted_deployment_copy_tombstones(
        &self,
    ) -> Result<Vec<(String, RuntimeSession, Vec<String>)>, DaemonError> {
        let session_ids = {
            let connection =
                self.lock_connection("durable_state.deleted_deployment_copy_tombstones")?;
            let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
                operation: "durable_state.deleted_deployment_copy_tombstones",
                message: error.to_string(),
            };
            let mut stmt = connection
                .prepare(
                    "SELECT DISTINCT subject_id FROM durable_state_events
                     WHERE kind = 'session.deleted'
                       AND subject_id IS NOT NULL
                       AND json_valid(payload_json)
                       AND json_extract(payload_json, '$.reason') = ?1",
                )
                .map_err(read_err)?;
            let rows = stmt
                .query_map([DEPLOYMENT_COPY_DELETE_REASON], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(read_err)?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row.map_err(read_err)?);
            }
            ids
        };
        let mut tombstones = Vec::new();
        for session_id in session_ids {
            if let Some((tombstone, agent_ids)) = self.deleted_session_tombstone(&session_id)? {
                tombstones.push((session_id, tombstone, agent_ids));
            }
        }
        Ok(tombstones)
    }

    /// Returns true if any word-bearing row (other than the scrubbed `session.deleted` tombstone)
    /// still exists in `state.db` for `session_id` or `agent_ids`.
    pub fn has_unpurged_deleted_session_rows(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<bool, DaemonError> {
        let connection = self.lock_connection("durable_state.has_unpurged_deleted_session_rows")?;
        let read_err = |error: rusqlite::Error| DaemonError::LocalTransport {
            operation: "durable_state.has_unpurged_deleted_session_rows",
            message: error.to_string(),
        };
        let has_other_events: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM durable_state_events
                    WHERE subject_id = ?1 AND kind != 'session.deleted'
                    LIMIT 1
                )",
                [session_id],
                |row| row.get(0),
            )
            .map_err(read_err)?;
        if has_other_events {
            return Ok(true);
        }
        for (table, column) in [
            ("agent_tasks", "room_id"),
            ("agent_inbox", "room_id"),
            ("person_inbox_notices", "session_id"),
            ("retired_sessions", "session_id"),
        ] {
            if connection_table_exists(&connection, table).map_err(read_err)? {
                let exists: bool = connection
                    .query_row(
                        &format!(
                            "SELECT EXISTS(SELECT 1 FROM {table} WHERE {column} = ?1 LIMIT 1)"
                        ),
                        [session_id],
                        |row| row.get(0),
                    )
                    .map_err(read_err)?;
                if exists {
                    return Ok(true);
                }
            }
        }
        for agent_id in agent_ids {
            for (table, column) in [("agent_tasks", "agent_id"), ("agent_inbox", "agent_id")] {
                if connection_table_exists(&connection, table).map_err(read_err)? {
                    let exists: bool = connection
                        .query_row(
                            &format!(
                                "SELECT EXISTS(SELECT 1 FROM {table} WHERE {column} = ?1 LIMIT 1)"
                            ),
                            [agent_id.as_str()],
                            |row| row.get(0),
                        )
                        .map_err(read_err)?;
                    if exists {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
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
}
