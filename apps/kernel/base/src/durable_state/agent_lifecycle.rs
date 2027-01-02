// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A02: home-owned task/inbox transactions.
//! No provider I/O occurs here. Intent commits precede every dispatch.
pub const ROOM_ENDED_OR_AGENT_REMOVED_REASON: &str = "Room ended or agent removed";
/// Single-query snapshot of a Room's open inbox rows needed for status and queue projection.
#[derive(Debug, Default)]
pub struct RoomInboxSnapshot {
    pub queued_messages: Vec<InboxEvent>,
    /// Agents with a pending non-quiet wake/urgent inbox row that will start a turn.
    pub agents_with_pending_wakes: std::collections::BTreeSet<String>,
    /// Agents with an in-flight `submitting` inbox delivery whose turn start is underway.
    pub agents_with_submitting_inbox: std::collections::BTreeSet<String>,
}

fn room_inbox_snapshot_in(
    db: &Connection,
    room: &str,
    current_submit_epoch: u64,
    kernel_started_at_ms: u64,
) -> Result<RoomInboxSnapshot, DaemonError> {
    let mut q = db
        .prepare_cached(&format!(
            "SELECT sequence,agent_id,source_id,occurrence_id,payload,
                CASE
                    WHEN json_extract(payload,'$.state')='submitting' AND json_extract(payload,'$.target_prompt_id') IS NULL THEN 1
                    WHEN json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND NOT ({QUEUED_MESSAGE}) THEN 2
                    WHEN {QUEUED_MESSAGE} AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence) THEN 3
                    ELSE 0
                END AS bucket
             FROM agent_inbox
             WHERE room_id=?1
               AND {OPEN_INBOX_PREDICATE}
               AND json_valid(payload)
               AND (
                   (json_extract(payload,'$.state')='submitting' AND json_extract(payload,'$.target_prompt_id') IS NULL)
                   OR (json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND NOT ({QUEUED_MESSAGE}))
                   OR ({QUEUED_MESSAGE} AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence))
               )
             ORDER BY sequence"
        ))
        .map_err(sql)?;
    let rows = q
        .query_map(params![room], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(sql)?;
    let mut snapshot = RoomInboxSnapshot::default();
    for row in rows {
        let (seq, agent_id, source, id, payload, bucket) = row.map_err(sql)?;
        match bucket {
            1 => {
                let event = decode_inbox(seq, room, &agent_id, &source, &id, &payload)?;
                let in_current_run = match event.submit_epoch {
                    Some(epoch) if epoch != 0 => epoch == current_submit_epoch,
                    _ => event
                        .attempted_at_ms
                        .is_some_and(|at| at >= kernel_started_at_ms),
                };
                if in_current_run {
                    snapshot.agents_with_submitting_inbox.insert(agent_id);
                } else {
                    snapshot.agents_with_pending_wakes.insert(agent_id);
                }
            }
            2 => {
                let event = decode_inbox(seq, room, &agent_id, &source, &id, &payload)?;
                // A brand-new urgent message or after-turn detached wake starts a turn
                // immediately rather than waiting on an external event; classifying it as
                // `submitting` avoids a brief `Waiting` flash (or `Inactive` behind an older
                // Blocked task) between admission and `Operation::TryAttempt`.
                let fresh_turn_starting_wake = ((event.kind == "message" && event.urgent)
                    || event.payload["after_turn"] == true)
                    && event.target_prompt_id.is_none()
                    && event.attempted_at_ms.is_none()
                    && event
                        .arrived_at_ms
                        .is_some_and(|at| at >= kernel_started_at_ms);
                if fresh_turn_starting_wake {
                    snapshot.agents_with_submitting_inbox.insert(agent_id);
                } else {
                    snapshot.agents_with_pending_wakes.insert(agent_id);
                }
            }
            3 if snapshot.queued_messages.len() < INBOX_PAGE => {
                snapshot
                    .queued_messages
                    .push(decode_inbox(seq, room, &agent_id, &source, &id, &payload)?);
            }
            _ => {}
        }
    }
    if !snapshot.agents_with_pending_wakes.is_empty()
        || !snapshot.agents_with_submitting_inbox.is_empty()
    {
        let mut latest_task = db
            .prepare_cached(
                "SELECT task_id,prompt_id,payload FROM agent_tasks \
                 WHERE room_id=?1 AND agent_id=?2 \
                 ORDER BY rowid DESC LIMIT 1",
            )
            .map_err(sql)?;
        let candidates: Vec<String> = snapshot
            .agents_with_pending_wakes
            .union(&snapshot.agents_with_submitting_inbox)
            .cloned()
            .collect();
        for agent_id in candidates {
            let is_owner_stopped = latest_task
                .query_row(params![room, &agent_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .optional()
                .map_err(sql)?
                .and_then(|(task_id, prompt_id, payload)| {
                    decode_task(&task_id, room, &agent_id, &prompt_id, &payload).ok()
                })
                .is_some_and(|task| task.stopped_by_owner());
            if is_owner_stopped {
                snapshot.agents_with_pending_wakes.remove(&agent_id);
                snapshot.agents_with_submitting_inbox.remove(&agent_id);
            }
        }
    }
    Ok(snapshot)
}

/// The inbox kind a sender gets when an urgent message that had to wait finally arrives.
pub const MESSAGE_DELIVERED: &str = "message_delivered";
/// Internal payload flag on a delayed urgent message requesting a `MESSAGE_DELIVERED` notice.
pub const NOTIFY_SENDER_ON_DELIVERY: &str = "notify_sender_on_delivery";

pub mod answer_excerpt;
#[cfg(test)]
mod batch_task_tests;
#[cfg(test)]
mod batch_tests;
#[cfg(test)]
mod catalog_continuation_tests;
#[cfg(test)]
mod child_decision_migration_tests;
pub mod completion;
mod continuations;
mod deadline_clock;
#[cfg(test)]
mod deadline_tests;
mod deadlines;
mod delegation;
mod delivery;
mod delivery_failure;
#[cfg(test)]
mod delivery_failure_tests;
mod leased_processes;
#[cfg(test)]
mod live_wait_tests;
#[cfg(test)]
mod start_failure_tests;
pub mod start_failures;
pub use deadline_clock::WorkerHeldDeadline;
pub use deadlines::DeadlineClockState;
pub use leased_processes::LeasedProcessMutation;
#[cfg(test)]
mod cancelled_delegate_wait_tests;
#[cfg(test)]
mod inbox_lookup_tests;
#[cfg(test)]
mod unread_steer_tests;
mod unread_steers;
#[cfg(test)]
mod unread_work_tests;
mod worker_stops;
pub use leased_processes::{LeasedJobStatus, LeasedProcessBinding, LeasedProcessReceipt};
pub use worker_stops::{UnstoppedWorkerRun, WorkerStopMutation};
mod audit;
#[cfg(test)]
mod blocked_intent_tests;
#[cfg(test)]
mod child_end_receipt_tests;
pub mod created_peers;
#[cfg(test)]
mod done_parent_binding_tests;
#[cfg(test)]
mod fault_tests;
pub mod faults;
mod folded_waits;
mod goal_evidence;
#[cfg(test)]
mod goal_tests;
pub mod goals;
#[cfg(test)]
mod message_reply_tests;
pub mod outside;
#[cfg(test)]
mod outside_tests;
pub mod owner_enrollment;
pub mod peer_follows;
#[cfg(test)]
mod peer_room_reply_tests;
#[cfg(test)]
mod peer_task_follow_tests;
#[cfg(test)]
mod plain_tests;
mod quarantine;
#[cfg(test)]
mod queued_message_tests;
pub mod replies;
#[cfg(test)]
mod reply_terminal_tests;
mod settled_waits;
#[cfg(test)]
mod steered_turn_tests;
mod subscriptions;
mod supervision;
pub use supervision::HANDING_OVER_REASON;
#[cfg(test)]
mod sweep_set_retirement_tests;
#[cfg(test)]
mod tests;
mod told_answers;
mod transition_log;
mod transitions;
mod types;
pub use delivery::{batch_woken_task, woken_task};
pub use types::{DelegateGoneReason, ReplyOutcome};
#[cfg(test)]
mod wait_recheck_tests;
mod wait_takeovers;
#[cfg(test)]
mod wake_tests;
mod wakeable;
mod wakes;
pub use wakes::{owner_wait_closed, WAIT_ALREADY_ENDED_CODE, WAIT_HAS_OTHER_OPEN_WORK_CODE};
mod watch_adoption;
mod workflow_tasks;
mod working_questions;
pub use working_questions::WorkingQuestion;
#[cfg(test)]
mod yield_settled_tests;
use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use std::ops::ControlFlow;
use std::sync::mpsc;
use transitions::apply;
pub use types::Request;
pub use types::{
    AgentObligation, AgentTaskExecution, AgentWait, AgentWake, AgentWork, ExecutionState,
    QuestionReply, TaskOwnerAction, TaskUnblock,
};
use types::{REQUEST_GATE_CANCELLED, REQUEST_GATE_RUNNING, REQUEST_GATE_WAITING};
mod wake_receipts;
pub use types::{
    unresolved_source_outcome, work_obligation, work_one, work_payload, work_row, work_rows,
    work_state, work_state_wire, AttemptOutcome, CancelInitiator, CutBatch, InboxEvent,
    InboxReader, Operation, Outcome, PublicationDelivery, Registration, ReturnedWorkerTask,
    UndeliveredDelegateEnd, WakeEnd,
};
pub const SWEEP_MS: u64 = 30_000;
pub const DELIVERY_TIMEOUT_MS: u64 = 120_000;
/// Bytes of an event's payload as JSON: a message between agents is carried whole up to here.
pub const MESSAGE_LIMIT: usize = 32_768;
/// Every wait ends: one without its own deadline times out after 30 minutes, so an agent whose
/// sources never report still wakes and can tell it is stuck.
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30 * 60 * 1_000;
pub const RESOLVED_WAIT_REASON: &str = "All obligations handled and wait sources resolved";
pub const EXPIRED_WAIT_DEADLINE_REASON: &str = "Wait ended: deadline passed";
pub const EXPIRED_WAIT_WATCH_GONE_REASON: &str = "Wait ended: watched sources are no longer live";
pub const EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON: &str =
    "Wait ended: deadline passed and watched sources are no longer live";
pub const CANCELLED_WAIT_REASON: &str = "Wait cancelled";
pub const INBOX_RENAME_MIGRATION_OWNER: &str = "agent_lifecycle";
pub const INBOX_RENAME_MIGRATION_KEY: &str = "row816_inbox_rename_migration";
const INBOX_INDEX_BACKFILL_KEY: &str = "row780_inbox_index_backfill";
/// Exact predicate of `agent_inbox_unsettled`: matches every non-terminal row (plus corrupt JSON
/// rows so quarantine queries still surface them) while skipping handled/expired/failed history.
const UNSETTLED_INBOX_PREDICATE: &str = "(NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('handled','expired','failed'))";
/// Exact predicate of `agent_inbox_open`: excludes ordinary `acknowledged` history too so inbox
/// reads, delivery sweeps, and range ACKs skip settled non-timer acknowledged rows (row 780).
const OPEN_INBOX_PREDICATE: &str = "(NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed'))";

fn sql_integer(value: u64) -> Result<i64, DaemonError> {
    i64::try_from(value).map_err(|_| error("integer exceeds durable storage bound"))
}
pub fn error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "agent.lifecycle",
        message: message.into(),
    }
}
pub fn accepted_wait_error(reason: &str) -> DaemonError {
    error(format!(
        "This turn already accepted the wait `{reason}`. End the turn so the kernel can deliver its wake."
    ))
}
fn sql(e: rusqlite::Error) -> DaemonError {
    super::storage_full::daemon_error("agent.lifecycle", &e)
}
fn encode(v: &impl Serialize) -> Result<String, DaemonError> {
    serde_json::to_string(v).map_err(|_| error("state encoding failed"))
}
fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, DaemonError> {
    serde_json::from_str(s).map_err(|_| error("state corrupt; quarantine required"))
}
pub fn initialize(db: &mut Connection) -> Result<(), DaemonError> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_tasks(task_id TEXT PRIMARY KEY,room_id TEXT NOT NULL,agent_id TEXT NOT NULL,prompt_id TEXT NOT NULL,payload TEXT NOT NULL);
    CREATE INDEX IF NOT EXISTS agent_tasks_room ON agent_tasks(room_id,agent_id);
    CREATE UNIQUE INDEX IF NOT EXISTS agent_task_turn ON agent_tasks(room_id,agent_id,prompt_id);
    CREATE TABLE IF NOT EXISTS agent_progress_receipts(task_id TEXT NOT NULL,receipt_id TEXT NOT NULL,recorded_at_ms INTEGER NOT NULL,PRIMARY KEY(task_id,receipt_id));
    CREATE TABLE IF NOT EXISTS agent_delegation_messages(sequence INTEGER PRIMARY KEY,task_id TEXT NOT NULL,prompt_id TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_reply_turns(sequence INTEGER PRIMARY KEY,task_id TEXT NOT NULL,started_by_request INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS agent_reply_turns_by_task ON agent_reply_turns(task_id);
    CREATE TABLE IF NOT EXISTS agent_reply_turn_outcomes(sequence INTEGER PRIMARY KEY,success INTEGER NOT NULL,public_answer TEXT NOT NULL,seen INTEGER NOT NULL,reread INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_held_turn_ends(task_id TEXT PRIMARY KEY,prompt_id TEXT NOT NULL,through_sequence INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_registrations(id TEXT PRIMARY KEY,task_id TEXT NOT NULL,payload TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_registration_labels(registration_id TEXT PRIMARY KEY,label TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS agent_wait_takeovers(task_id TEXT NOT NULL,registration_id TEXT NOT NULL,PRIMARY KEY(task_id,registration_id)) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS agent_wait_takeovers_registration ON agent_wait_takeovers(registration_id);
    CREATE TABLE IF NOT EXISTS agent_wait_takeover_ends(registration_id TEXT PRIMARY KEY,task_id TEXT NOT NULL) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS agent_wait_takeover_ends_task ON agent_wait_takeover_ends(task_id);
    CREATE TABLE IF NOT EXISTS agent_moved_delegates(delegate_id TEXT PRIMARY KEY) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS agent_interrupted_blocks(task_id TEXT PRIMARY KEY,blocked_revision INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_working_questions(task_id TEXT PRIMARY KEY,reason TEXT NOT NULL,reply TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_question_blocks(task_id TEXT PRIMARY KEY,blocked_revision INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_lifecycle_quarantine(kind TEXT NOT NULL,id TEXT NOT NULL,payload TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(kind,id));
    CREATE TABLE IF NOT EXISTS agent_source_occurrences(sequence INTEGER PRIMARY KEY AUTOINCREMENT,room_id TEXT NOT NULL,source_id TEXT NOT NULL,occurrence_id TEXT NOT NULL,success INTEGER NOT NULL,public_answer TEXT,peer_only INTEGER NOT NULL DEFAULT 0,UNIQUE(room_id,source_id,occurrence_id));
    CREATE TABLE IF NOT EXISTS agent_inbox(sequence INTEGER PRIMARY KEY AUTOINCREMENT,room_id TEXT NOT NULL,agent_id TEXT NOT NULL,source_id TEXT NOT NULL,occurrence_id TEXT NOT NULL,payload TEXT NOT NULL,UNIQUE(room_id,agent_id,source_id,occurrence_id));
    CREATE TABLE IF NOT EXISTS agent_inbox_refusals(sequence INTEGER PRIMARY KEY,first_refused_at_ms INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_inbox_start_failures(sequence INTEGER PRIMARY KEY,attempts INTEGER NOT NULL,last_error TEXT NOT NULL,retry_at_ms INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_inbox_promotions(prompt_id TEXT PRIMARY KEY) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS agent_inbox_shown(sequence INTEGER PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS agent_inbox_read(sequence INTEGER PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS agent_inbox_unread_reverts(sequence INTEGER PRIMARY KEY,count INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_inbox_ended_targets(sequence INTEGER PRIMARY KEY);
    CREATE INDEX IF NOT EXISTS agent_inbox_recipient ON agent_inbox(room_id,agent_id,sequence);
    CREATE INDEX IF NOT EXISTS agent_inbox_occurrence ON agent_inbox(room_id,agent_id,occurrence_id);
    CREATE INDEX IF NOT EXISTS agent_inbox_prompt ON agent_inbox(room_id,agent_id,CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') END);
    CREATE INDEX IF NOT EXISTS agent_inbox_target_prompt ON agent_inbox(room_id,agent_id,CASE WHEN json_valid(payload) THEN json_extract(payload,'$.target_prompt_id') END);
    CREATE INDEX IF NOT EXISTS agent_inbox_unsettled ON agent_inbox(room_id,agent_id,sequence) WHERE NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('handled','expired','failed');
    CREATE INDEX IF NOT EXISTS agent_inbox_open ON agent_inbox(room_id,agent_id,sequence) WHERE NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed');
    CREATE INDEX IF NOT EXISTS agent_inbox_delivered_messages ON agent_inbox(room_id,agent_id,sequence) WHERE json_valid(payload) AND json_extract(payload,'$.kind')='message' AND json_extract(payload,'$.state') IN ('accepted','acknowledged');
    CREATE INDEX IF NOT EXISTS agent_inbox_reply_requested ON agent_inbox(room_id,agent_id,sequence) WHERE room_id>'' AND json_valid(payload) AND json_extract(payload,'$.reply_requested')=1;
    CREATE TABLE IF NOT EXISTS agent_inbox_ordinals(room_id TEXT NOT NULL,agent_id TEXT NOT NULL,sequence INTEGER NOT NULL,ordinal INTEGER NOT NULL,PRIMARY KEY(room_id,agent_id,sequence)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS agent_inbox_work_ordinals(room_id TEXT NOT NULL,agent_id TEXT NOT NULL,work_id TEXT NOT NULL,sequence INTEGER NOT NULL,ordinal INTEGER NOT NULL,PRIMARY KEY(room_id,agent_id,work_id,sequence)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS agent_inbox_plain_acked_timers(room_id TEXT NOT NULL,agent_id TEXT NOT NULL,sequence INTEGER NOT NULL,PRIMARY KEY(room_id,agent_id,sequence)) WITHOUT ROWID;
    CREATE TRIGGER IF NOT EXISTS agent_inbox_ordinals_insert AFTER INSERT ON agent_inbox WHEN NEW.room_id>'' BEGIN
        INSERT OR REPLACE INTO agent_inbox_ordinals(room_id,agent_id,sequence,ordinal)
        VALUES(NEW.room_id,NEW.agent_id,NEW.sequence,
            COALESCE((SELECT ordinal FROM agent_inbox_ordinals WHERE room_id=NEW.room_id AND agent_id=NEW.agent_id ORDER BY sequence DESC LIMIT 1),0)+1);
    END;
    CREATE TABLE IF NOT EXISTS peer_agent_requests(sender_kernel_id TEXT NOT NULL,request_id TEXT NOT NULL,answer TEXT NOT NULL,PRIMARY KEY(sender_kernel_id,request_id));").map_err(sql)?;
    let columns: Vec<String> = db
        .prepare("PRAGMA table_info(agent_source_occurrences)")
        .map_err(sql)?
        .query_map([], |r| r.get(1))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    if !columns.iter().any(|c| c == "public_answer") {
        db.execute_batch("ALTER TABLE agent_source_occurrences ADD COLUMN public_answer TEXT")
            .map_err(sql)?;
    }
    if !columns.iter().any(|c| c == "peer_only") {
        db.execute_batch(
            "ALTER TABLE agent_source_occurrences ADD COLUMN peer_only INTEGER NOT NULL DEFAULT 0",
        )
        .map_err(sql)?;
    }
    let columns: Vec<String> = db
        .prepare("PRAGMA table_info(agent_delegation_messages)")
        .map_err(sql)?
        .query_map([], |r| r.get(1))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    // A message the turn sent answers only a request that same turn read.
    if !columns.iter().any(|c| c == "prompt_id") {
        db.execute_batch(
            "ALTER TABLE agent_delegation_messages ADD COLUMN prompt_id TEXT NOT NULL DEFAULT ''",
        )
        .map_err(sql)?;
    }
    migrate_pre_rename_inbox_notices(db)?;
    // Only claims not yet delivered: the publisher reads them on every pass.
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS agent_publications_undelivered
         ON agent_source_occurrences(room_id,source_id) WHERE occurrence_id='published' AND success=0",
    )
    .map_err(sql)?;
    index_task_lookups(db)?;
    outside::initialize(db)?;
    created_peers::initialize(db)?;
    peer_follows::initialize(db)?;
    deadlines::initialize(db)?;
    wakes::initialize(db)?;
    backfill_inbox_indexes(db)?;
    leased_processes::initialize(db)?;
    worker_stops::initialize(db)?;
    settled_waits::repair_quarantined_expired_waits(db)?;
    workflow_tasks::initialize(db)
}

/// Row 816 / Row 863: rewrites legacy `task_cancelled` and pre-rename `child_decision` inbox rows
/// once and records completion in `durable_state_metadata` in the same transaction so subsequent
/// kernel starts skip scanning `agent_inbox`.
fn migrate_pre_rename_inbox_notices(db: &mut Connection) -> Result<(), DaemonError> {
    let completed: Option<String> = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
            params![INBOX_RENAME_MIGRATION_OWNER, INBOX_RENAME_MIGRATION_KEY],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    if completed.as_deref() == Some("complete") {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)?;
    // Local 1023 (row 816): a cancellation notice stored before the rename is the same passive notice after a hot
    // reload, never a wake. Its kind and key are moved once; a kernel that stored none changes nothing.
    tx.execute_batch(
        "UPDATE agent_inbox SET payload=json_set(json_remove(payload,'$.payload.cancelled_task_id'),
             '$.kind','work_cancelled','$.payload.cancelled_work_id',json_extract(payload,'$.payload.cancelled_task_id'))
         WHERE json_valid(payload) AND json_extract(payload,'$.kind')='task_cancelled'",
    )
    .map_err(sql)?;
    // Row 816: the urgent `child_decision` notice a parent holds for a blocked work's card stored
    // before the rename names the card, its key and its Cancel choice the old way. The card loads
    // under the new id and recovery reopens it with the new wording, so the notice is rewritten
    // once as this kernel writes it: recovery then finds this notice under its key instead of
    // adding a second, and the parent's answer reaches the one card.
    let stored: Vec<(i64, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT sequence,occurrence_id,payload FROM agent_inbox
                 WHERE substr(occurrence_id,1,length(?1||?2))=?1||?2 AND json_valid(payload)
                     AND json_extract(payload,'$.kind')='child_decision'
                     AND substr(json_extract(payload,'$.payload.interaction_id'),1,length(?2))=?2",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(
                params![
                    "child-decision-",
                    crate::session::PRE_RENAME_BLOCKED_TASK_DECISION_PREFIX
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        rows
    };
    for (sequence, occurrence, payload) in stored {
        let mut event: serde_json::Value = decode(&payload)?;
        let old = event["payload"]["interaction_id"]
            .as_str()
            .unwrap_or_default();
        let Some(holder) = occurrence
            .strip_prefix("child-decision-")
            .and_then(|key| key.strip_prefix(old))
            .map(str::to_owned)
        else {
            continue;
        };
        let Some(id) = crate::session::rename_stored_blocked_task_notice(&mut event["payload"])
        else {
            continue;
        };
        let occurrence = format!("child-decision-{id}{holder}");
        event["occurrence_id"] = occurrence.clone().into();
        tx.execute(
            "UPDATE OR IGNORE agent_inbox SET occurrence_id=?1,payload=?2 WHERE sequence=?3",
            params![occurrence, encode(&event)?, sequence],
        )
        .map_err(sql)?;
    }
    tx.execute(
        "INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms)
         VALUES(?1,?2,'complete',?3)
         ON CONFLICT(owner_id,metadata_key) DO UPDATE SET
             metadata_value=excluded.metadata_value,
             updated_at_ms=excluded.updated_at_ms",
        params![
            INBOX_RENAME_MIGRATION_OWNER,
            INBOX_RENAME_MIGRATION_KEY,
            crate::session::unix_epoch_ms() as i64,
        ],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    Ok(())
}

/// Row 780: one-time backfill of maintained inbox ordinal and plain-acknowledged timer tables for
/// databases created before these tables existed. Subsequent writes maintain them incrementally
/// via the `agent_inbox_ordinals_insert` trigger and `save_event`.
fn backfill_inbox_indexes(db: &mut Connection) -> Result<(), DaemonError> {
    let completed: Option<String> = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
            params![INBOX_RENAME_MIGRATION_OWNER, INBOX_INDEX_BACKFILL_KEY],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    if completed.as_deref() == Some("complete") {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)?;
    tx.execute_batch(
        "DELETE FROM agent_inbox_ordinals;
         INSERT INTO agent_inbox_ordinals(room_id,agent_id,sequence,ordinal)
         SELECT room_id,agent_id,sequence,ROW_NUMBER() OVER (PARTITION BY room_id,agent_id ORDER BY sequence)
         FROM agent_inbox WHERE room_id>'';
         DELETE FROM agent_inbox_work_ordinals;
         DELETE FROM agent_inbox_plain_acked_timers;",
    )
    .map_err(sql)?;
    let work_rows: Vec<(i64, String, String, String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT sequence,room_id,agent_id,source_id,occurrence_id,payload FROM agent_inbox \
                 WHERE room_id>'' AND json_valid(payload) AND json_extract(payload,'$.kind')<>'message' \
                 ORDER BY sequence ASC",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        rows
    };
    for (seq, room, agent, source, occ, payload) in work_rows {
        let Ok(event) = decode_inbox(seq, &room, &agent, &source, &occ, &payload) else {
            continue;
        };
        for work_id in correlated_work_ids(&event) {
            tx.execute(
                "INSERT OR IGNORE INTO agent_inbox_work_ordinals(room_id,agent_id,work_id,sequence,ordinal) \
                 VALUES(?1,?2,?3,?4,COALESCE((SELECT ordinal FROM agent_inbox_work_ordinals \
                 WHERE room_id=?1 AND agent_id=?2 AND work_id=?3 ORDER BY sequence DESC LIMIT 1),0)+1)",
                params![room, agent, work_id, seq],
            )
            .map_err(sql)?;
        }
    }
    let acked_rows: Vec<(i64, String, String, String, String, String)> = {
        let mut stmt = tx
            .prepare(&format!(
                "SELECT sequence,room_id,agent_id,source_id,occurrence_id,payload FROM agent_inbox \
                 WHERE room_id>'' AND {UNSETTLED_INBOX_PREDICATE} AND json_valid(payload) \
                 AND json_extract(payload,'$.state')='acknowledged' ORDER BY sequence ASC"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        rows
    };
    for (seq, room, agent, source, occ, payload) in acked_rows {
        let Ok(event) = decode_inbox(seq, &room, &agent, &source, &occ, &payload) else {
            continue;
        };
        if delivery::is_timer_event_in(&tx, &event)? {
            tx.execute(
                "INSERT OR IGNORE INTO agent_inbox_plain_acked_timers(room_id,agent_id,sequence) VALUES(?1,?2,?3)",
                params![room, agent, seq],
            )
            .map_err(sql)?;
        }
    }
    tx.execute(
        "INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms)
         VALUES(?1,?2,'complete',?3)
         ON CONFLICT(owner_id,metadata_key) DO UPDATE SET
             metadata_value=excluded.metadata_value,
             updated_at_ms=excluded.updated_at_ms",
        params![
            INBOX_RENAME_MIGRATION_OWNER,
            INBOX_INDEX_BACKFILL_KEY,
            crate::session::unix_epoch_ms() as i64,
        ],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    Ok(())
}
impl DurableKernelStateStore {
    pub fn agent_lifecycle(&self, operation: Operation) -> Result<Outcome, DaemonError> {
        let wakes_scheduler = !matches!(operation, Operation::Outside(_));
        let step = transition_log::followed_step(&operation);
        let outcome = self.enqueue_agent_lifecycle(operation)?.wait()?;
        if let Some(step) = step {
            transition_log::log_step(step, &outcome);
        }
        // Any commit can end the last wait of a finished task: its publisher reads what is due.
        self.agent_lifecycle_committed.notify_one();
        // Outside-event writes never arm wakes or deadlines; notifying the scheduler here would
        // make `publish_changed_agent_trees` wake its own loop immediately.
        if wakes_scheduler {
            self.wake_scheduler_notify.notify_one();
        }
        Ok(outcome)
    }

    /// Bounded lifecycle write for callers that must return a finite hold reason when durable
    /// storage is congested instead of remaining pending indefinitely (row 780).
    pub fn agent_lifecycle_bounded(
        &self,
        operation: Operation,
        timeout: std::time::Duration,
    ) -> Result<Outcome, DaemonError> {
        use std::sync::{
            atomic::{AtomicU8, Ordering},
            Arc,
        };
        let wakes_scheduler = !matches!(operation, Operation::Outside(_));
        let step = transition_log::followed_step(&operation);
        let gate = Arc::new(AtomicU8::new(REQUEST_GATE_WAITING));
        let (response, receive) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AgentLifecycle(Box::new(Request {
                enqueued_at: std::time::Instant::now(),
                operation,
                response,
                gate: Some(Arc::clone(&gate)),
            })))?;
        let outcome = match crate::durable_state::await_writer_response_timeout(receive, timeout) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(error("writer response lost; intent uncertain"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if gate
                    .compare_exchange(
                        REQUEST_GATE_WAITING,
                        REQUEST_GATE_CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    let queued = self.writer_queued_count();
                    return Err(error(format!(
                        "acknowledgement held: durable storage did not start this request within {} ms ({queued} writes queued); nothing was acknowledged — retry once current writes settle",
                        timeout.as_millis()
                    )));
                }
                // The writer already claimed the request and is actively executing its transaction.
                // Never report "not acknowledged" once execution began.
                return Err(error(
                    "acknowledgement is still committing in durable storage; read chariox.events.inbox to confirm its state before retrying",
                ));
            }
        };
        if let Some(step) = step {
            transition_log::log_step(step, &outcome);
        }
        self.agent_lifecycle_committed.notify_one();
        if wakes_scheduler {
            self.wake_scheduler_notify.notify_one();
        }
        Ok(outcome)
    }

    /// Wakes the agent wake scheduler when durable wake/deadline state changes.
    pub fn wake_scheduler_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.wake_scheduler_notify.notified()
    }

    /// Asks the finished-task publisher for another read, as a committed step does.
    pub fn reread_finished_tasks(&self) {
        self.agent_lifecycle_committed.notify_one();
    }

    /// Returns after the next committed lifecycle step, or at once if one committed since the
    /// last return.
    pub async fn agent_lifecycle_commit(&self) {
        self.agent_lifecycle_committed.notified().await;
    }

    pub fn enqueue_agent_lifecycle(
        &self,
        operation: Operation,
    ) -> Result<PendingLifecycleOutcome, DaemonError> {
        let (response, receive) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AgentLifecycle(Box::new(Request {
                enqueued_at: std::time::Instant::now(),
                operation,
                response,
                gate: None,
            })))?;
        Ok(PendingLifecycleOutcome(receive))
    }
    pub fn agent_tasks(
        &self,
        room: Option<&str>,
        agent: Option<&str>,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        // One literal filter per shape: an `?1 IS NULL OR` term cannot use the (room, agent)
        // index, so reading one Room scanned every task of the kernel.
        let (filter, values) = match (room, agent) {
            (Some(room), Some(agent)) => ("room_id=?1 AND agent_id=?2", vec![room, agent]),
            (Some(room), None) => ("room_id=?1", vec![room]),
            (None, Some(agent)) => ("agent_id=?1", vec![agent]),
            (None, None) => ("1", vec![]),
        };
        self.read_tasks(
            "agent.lifecycle.tasks",
            filter,
            rusqlite::params_from_iter(values),
        )
    }
    /// The unfinished or unreadable tasks of a Room, or of one of its agents, through the partial
    /// index of unfinished tasks: the work on every turn does not read the finished ones.
    pub fn agent_unfinished_tasks(
        &self,
        room: &str,
        agent: Option<&str>,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        let (filter, values) = match agent {
            Some(agent) => ("room_id=?1 AND agent_id=?2", vec![room, agent]),
            None => ("room_id=?1", vec![room]),
        };
        self.read_tasks(
            "agent.lifecycle.unfinished_tasks",
            &format!(
                "rowid IN (SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_unfinished \
                 WHERE {filter} AND (state IS NULL OR state NOT IN ('done','cancelled')))"
            ),
            rusqlite::params_from_iter(values),
        )
    }
    /// Unfinished tasks of one agent and finished ones that still owe resolution on an obligation,
    /// through their partial indexes so settled turn history is never scanned or decoded.
    pub fn agent_tasks_with_live_work(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.live_work_tasks",
            "rowid IN (\
             SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_unfinished \
              WHERE room_id=?1 AND agent_id=?2 \
              AND (state IS NULL OR state NOT IN ('done','cancelled')) \
             UNION SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_owes_resolution \
              WHERE owes_resolution=1 AND room_id=?1 AND agent_id=?2)",
            params![room, agent],
        )
    }
    /// The tasks of `room` that yielded and wait for a source, through the (room, state) index.
    pub fn agent_waiting_tasks(&self, room: &str) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.waiting_tasks",
            "room_id=?1 AND state='waiting'",
            [room],
        )
    }
    /// Row 1256: tasks in `room` (waiting or settled) holding a cancelled `"delegate"` obligation,
    /// so `agent_liveness` keeps suppressing that cancelled delegation after the parent settles.
    /// Row 777: and done tasks with an open one, whose sub-agent may have left work running.
    pub fn agent_tasks_with_cancelled_or_left_delegates(
        &self,
        room: &str,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.cancelled_delegate_waits",
            "room_id=?1 AND obligated=1 AND payload LIKE '%\"delegate\"%' \
             AND (payload LIKE '%\"cancelled\"%' OR (state='done' AND payload LIKE '%\"open\"%'))",
            [room],
        )
    }
    pub fn room_agent_task_page(
        &self,
        room: &str,
        before: Option<i64>,
        include_history: bool,
        limit: u32,
    ) -> Result<Vec<(i64, AgentTaskExecution)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.room_task_page")?;
        let mut query = db
            .prepare_cached(
                "SELECT rowid,task_id,agent_id,prompt_id,payload FROM agent_tasks
             WHERE room_id=?1 AND rowid < coalesce(?2, 9223372036854775807)
             AND (?3 OR state IS NULL OR state NOT IN ('done','cancelled'))
             ORDER BY rowid DESC LIMIT ?4",
            )
            .map_err(sql)?;
        let rows = query
            .query_map(params![room, before, include_history, limit], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (cursor, id, agent, prompt, payload) = row.map_err(sql)?;
            let task = decode_task(&id, room, &agent, &prompt, &payload)
                .unwrap_or_else(|_| quarantine::task(id, room.into(), agent, prompt));
            Ok((cursor, task))
        })
        .collect()
    }

    /// One task by its immutable identity, without reading its agent's history.
    pub fn agent_task(&self, task: &str) -> Result<Option<AgentTaskExecution>, DaemonError> {
        Ok(self
            .read_tasks("agent.lifecycle.task", "task_id=?1", [task])?
            .pop())
    }
    pub fn task_block_is_interrupted(
        &self,
        task: &str,
        revision: u64,
    ) -> Result<bool, DaemonError> {
        self.lock_connection("agent.lifecycle.block_cause")?.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_interrupted_blocks WHERE task_id=?1 AND blocked_revision=?2)",
            params![task, sql_integer(revision)?], |row| row.get(0)
        ).map_err(sql)
    }

    /// The question a task of `agent` asked its owner while it keeps working, with the turn that
    /// asked it, until the runtime has opened it.
    pub fn agent_working_question(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Option<(String, WorkingQuestion)>, DaemonError> {
        working_questions::of_agent(
            &*self.lock_connection("agent.lifecycle.working_question")?,
            room,
            agent,
        )
    }

    pub fn task_card_is_dismissed(&self, task: &str, revision: u64) -> Result<bool, DaemonError> {
        self.lock_connection("agent.lifecycle.task_card_is_dismissed")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_tasks WHERE task_id=?1 AND dismissed_card_revision=?2)",
                params![task, sql_integer(revision)?],
                |row| row.get(0),
            )
            .map_err(sql)
    }
    /// A blocking call returned the ends of `returned` to `parent` in one aggregate; `handled`
    /// are the inbox events of those ends. Every receipt is independent of whether the parent's
    /// delegate source was bound before the worker finished.
    pub fn record_agent_worker_results_returned<'a>(
        &self,
        room: &str,
        parent: &str,
        returned: impl IntoIterator<Item = &'a AgentTaskExecution>,
        handled: Vec<u64>,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::WorkerResultsReturned {
            room: room.into(),
            parent: parent.into(),
            returned: returned
                .into_iter()
                .map(|task| ReturnedWorkerTask {
                    task: task.task_id.clone(),
                    task_room: task.room_id.clone(),
                })
                .collect(),
            handled,
            now: crate::session::unix_epoch_ms(),
        })?;
        Ok(())
    }

    /// Claims the telling of a finished task's parent with `delivery`, and records `terminal`,
    /// the task's own terminal outcome, in the same step. The first claim stays and keeps its
    /// delivery until the parent was told (`TaskPublished`).
    pub fn claim_agent_task_publication(
        &self,
        task: &AgentTaskExecution,
        delivery: &PublicationDelivery,
        terminal: Option<Operation>,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::ClaimTaskPublication {
            room: task.room_id.clone(),
            task: task.task_id.clone(),
            delivery: serde_json::to_value(delivery).map_err(|e| error(e.to_string()))?,
            terminal: terminal.map(Box::new),
        })?;
        Ok(())
    }

    /// Whether telling the task's parent was claimed, told or not.
    pub fn agent_task_publication_claimed(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        Ok(self.agent_task_publication(task)?.is_some())
    }

    /// Whether the task's parent was told of its finish.
    pub fn agent_task_publication_told(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        Ok(self.agent_task_publication(task)? == Some(true))
    }

    fn agent_task_publication(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<bool>, DaemonError> {
        self.lock_connection("agent.lifecycle.publication")?
            .query_row(
                "SELECT success FROM agent_source_occurrences \
                 WHERE room_id=?1 AND source_id=?2 AND occurrence_id='published'",
                params![task.room_id, publication_source(&task.task_id)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    /// What a claimed publication still has to tell the task's parent; none once it was told,
    /// or when the task's publication was never claimed.
    pub fn agent_task_publication_pending(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<PublicationDelivery>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.publication_pending")?;
        let delivery: Option<Option<String>> = db
            .query_row(
                "SELECT public_answer FROM agent_source_occurrences \
                 WHERE room_id=?1 AND source_id=?2 AND occurrence_id='published' AND success=0",
                params![task.room_id, publication_source(&task.task_id)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        delivery
            .map(|delivery| {
                delivery
                    .as_deref()
                    .map_or(Ok(PublicationDelivery::default()), decode)
            })
            .transpose()
    }
    /// Tasks whose publication was claimed and has not reached the parent yet: the claimer's
    /// telling failed, was cut short, or the kernel stopped in it.
    pub fn agent_undelivered_publications(&self) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.undelivered_publications",
            "rowid IN (SELECT t.rowid FROM agent_source_occurrences AS o \
             INDEXED BY agent_publications_undelivered \
             JOIN agent_tasks AS t ON t.task_id=substr(o.source_id,length('task-published:')+1) \
             AND t.room_id=o.room_id \
             WHERE o.occurrence_id='published' AND o.success=0)",
            [],
        )
    }
    /// The child finished durably, but neither the blocking wait nor the inbox delivered it.
    /// The brief ties the result to the exact delegate task even if its delivery receipt was lost.
    pub fn agent_undelivered_delegate_ends(
        &self,
    ) -> Result<Vec<UndeliveredDelegateEnd>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.undelivered_delegate_ends")?;
        let started = std::time::Instant::now();
        // Start from actual dispatches so a large Room inbox is never scanned
        // once per parent. Separate exclusions can use the occurrence index.
        let mut query = db.prepare(
            "SELECT DISTINCT child.task_id, parent.agent_id, result.public_answer
             FROM agent_delegation_messages sent
             CROSS JOIN agent_tasks parent ON parent.task_id=sent.task_id
             CROSS JOIN agent_inbox brief ON brief.sequence=sent.sequence AND brief.room_id=parent.room_id
             JOIN agent_tasks child ON child.task_id='agent-event-' || brief.agent_id || '-' || brief.sequence
                 AND child.room_id=parent.room_id AND child.agent_id=brief.agent_id
             JOIN agent_source_occurrences result ON result.room_id=child.room_id
                 AND result.source_id=child.task_id
                 AND result.occurrence_id='task-terminal-' || child.task_id
             WHERE parent.obligated=1 AND parent.state IS NOT 'cancelled'
                 AND child.state IN ('done','cancelled')
                 AND NOT EXISTS (
                     SELECT 1 FROM agent_source_occurrences returned
                     WHERE returned.room_id=child.room_id
                       AND returned.source_id='worker-result-returned:' || child.task_id
                       AND returned.occurrence_id=parent.agent_id
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM agent_inbox delivered
                     WHERE delivered.room_id=parent.room_id AND delivered.agent_id=parent.agent_id
                       AND delivered.occurrence_id='child-finished-' || child.task_id
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM agent_inbox delivered
                     WHERE delivered.room_id=parent.room_id AND delivered.agent_id=parent.agent_id
                       AND delivered.occurrence_id=result.occurrence_id
                       AND json_extract(delivered.payload,'$.state')='handled'
                 )",
        ).map_err(sql)?;
        let rows = query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(sql)?;
        let ends = rows
            .map(|row| {
                let (task, parent, answer) = row.map_err(sql)?;
                Ok(UndeliveredDelegateEnd {
                    task,
                    parent,
                    answer: answer.as_deref().map(decode).transpose()?,
                })
            })
            .collect::<Result<Vec<_>, DaemonError>>()?;
        drop(query);
        drop(db);
        if !ends.is_empty() {
            crate::logging::info_with_fields(
                "durable_state.recovery",
                "looked up undelivered delegate ends",
                serde_json::json!({
                    "count": ends.len(),
                    "lock_held_us": started.elapsed().as_micros(),
                }),
            );
        }
        Ok(ends)
    }

    pub fn agent_unpublished_done_tasks(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.unpublished_done",
            "rowid IN (\
             SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_done_pending \
              WHERE state='done' AND terminal_outcome_recorded=0 AND room_id=?1 AND agent_id=?2 \
             UNION \
             SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_cancelled_pending \
              WHERE state='cancelled' AND terminal_outcome_recorded=0 AND room_id=?1 AND agent_id=?2)",
            params![room, agent],
        )
    }
    /// The tasks a lifecycle sweep can act on: unfinished or unreadable ones, cancelled ones whose
    /// terminal outcome is not recorded yet, and finished ones that carry an obligation still
    /// requiring resolution. Recorded plain history, and tasks whose obligations all ended, stay
    /// out of the sweep (row 690): a settled obligation is never acted on again, and visiting its
    /// task on every pass grows with uptime. A finished task that only owes its terminal outcome
    /// stays out too (row 816): the end of its agent's turn or of its last wait publishes it
    /// (`agent_finished_tasks_due`), so an idle agent costs a pass nothing.
    pub fn agent_tasks_to_sweep(&self) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.sweep_tasks",
            "rowid IN (\
             SELECT rowid FROM agent_tasks WHERE state IN ('working','waiting','blocked') \
             UNION SELECT rowid FROM agent_tasks WHERE state IS NULL \
             UNION SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_owes_resolution \
              WHERE owes_resolution=1 \
             UNION SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_cancelled_pending \
              WHERE state='cancelled' AND terminal_outcome_recorded=0)",
            [],
        )
    }
    /// Finished or cancelled tasks that have not published their terminal outcome and wait on
    /// nothing the ledger holds: no live wake and no open obligation. Whether their agent is
    /// between turns is the runtime's to say. An obligation entry that is not an object cannot be
    /// read: its task is not due (the sweep quarantines it), and the read goes on for every other
    /// task.
    pub fn agent_finished_tasks_due(&self) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        self.read_tasks(
            "agent.lifecycle.finished_due",
            "rowid IN (\
              SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_done_pending \
               WHERE state='done' AND terminal_outcome_recorded=0 \
              UNION \
              SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_cancelled_pending \
               WHERE state='cancelled' AND terminal_outcome_recorded=0\
             ) \
             AND NOT EXISTS (SELECT 1 FROM agent_wakes AS w WHERE w.task_id=agent_tasks.task_id \
              AND json_extract(w.payload,'$.state') IN ('scheduled','starting','running','cancelling')) \
             AND NOT EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(agent_tasks.payload) \
              THEN agent_tasks.payload ELSE '{}' END,'$.obligations') AS o \
              WHERE CASE WHEN o.type='object' THEN json_extract(o.value,'$.status')='open' \
               ELSE 1 END)",
            [],
        )
    }
    /// The turn that handled the newest outcome `task` waited on, recorded when it was handled.
    pub fn agent_task_outcome_turn(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.outcome_turn")?;
        db.query_row(
            "SELECT outcome_turn_prompt_id FROM agent_tasks WHERE task_id=?1",
            [&task.task_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)
        .map(Option::flatten)
    }
    /// The agent's task for one turn. Tasks are kept after they finish, so the reads made on
    /// every turn take it by index instead of decoding the agent's whole history.
    pub fn agent_turn_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        Ok(self
            .read_tasks(
                "agent.lifecycle.turn_task",
                "room_id=?1 AND agent_id=?2 AND prompt_id=?3",
                params![room, agent, prompt],
            )?
            .pop())
    }
    /// The agent's first task running `prompt` or holding it as its pending continuation.
    pub fn agent_turn_or_continuation_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        Ok(self
            .read_tasks(
                "agent.lifecycle.turn_task",
                "rowid IN (SELECT rowid FROM agent_tasks WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3 \
                 UNION SELECT rowid FROM agent_tasks WHERE pending_prompt_id=?3 AND room_id=?1 AND agent_id=?2)",
                params![room, agent, prompt],
            )?
            .into_iter()
            .next())
    }
    /// Whether the agent has an unfinished task other than `task`; an unreadable one counts.
    pub fn agent_has_other_unfinished_task(
        &self,
        room: &str,
        agent: &str,
        task: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.unfinished")?;
        // The planner otherwise prefers the per-agent history index before ANALYZE.
        let mut q = db.prepare("SELECT EXISTS(SELECT 1 FROM agent_tasks INDEXED BY agent_tasks_unfinished WHERE room_id=?1 AND agent_id=?2 AND task_id<>?3 \
             AND (state IS NULL OR state NOT IN ('done','cancelled')))").map_err(sql)?;
        let exists = q
            .query_row(params![room, agent, task], |r| r.get(0))
            .map_err(sql)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            let steps = q.get_status(rusqlite::StatementStatus::VmStep);
            UNFINISHED_TASK_STEPS.with(|n| n.set(steps));
            record_agent_task_vm_steps(steps);
        }
        Ok(exists)
    }
    fn read_tasks(
        &self,
        operation: &'static str,
        filter: &str,
        values: impl rusqlite::Params,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        let db = self.lock_connection(operation)?;
        let mut q = db
            .prepare_cached(&format!(
                "SELECT task_id,room_id,agent_id,prompt_id,payload FROM agent_tasks WHERE {filter} ORDER BY rowid"
            ))
            .map_err(sql)?;
        #[cfg(any(test, feature = "test-support"))]
        q.reset_status(rusqlite::StatementStatus::VmStep);
        let rows = q
            .query_map(values, |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sql)?;
        let tasks = rows
            .map(|row| {
                let (id, room, agent, prompt, payload) = row.map_err(sql)?;
                Ok(decode_task(&id, &room, &agent, &prompt, &payload)
                    .unwrap_or_else(|_| quarantine::task(id, room, agent, prompt)))
            })
            .collect();
        #[cfg(any(test, feature = "test-support"))]
        {
            let steps = q.get_status(rusqlite::StatementStatus::VmStep);
            TASK_QUERY_STEPS.with(|n| n.set(steps));
            record_agent_task_vm_steps(steps);
        }
        tasks
    }
    /// The room's unfinished tasks and its `finished` most recent finished ones, in ledger
    /// order. Older finished tasks are not read, so a long room costs a read no more.
    pub fn visible_agent_tasks(
        &self,
        room: &str,
        finished: usize,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.visible_tasks")?;
        // Unfinished tasks and unreadable ones (state NULL, so decoding quarantines them), plus the
        // most recent `finished` done or cancelled ones, each found through the (room, state) index.
        let mut q = db
            .prepare_cached(
                "SELECT task_id,room_id,agent_id,prompt_id,payload FROM agent_tasks WHERE rowid IN (\
                 SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state IN ('working','waiting','blocked') \
                 UNION ALL SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state IS NULL \
                 UNION ALL SELECT rowid FROM (\
                  SELECT rowid FROM (SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state='done' ORDER BY rowid DESC LIMIT ?2) \
                  UNION ALL SELECT rowid FROM (SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state='cancelled' ORDER BY rowid DESC LIMIT ?2) \
                  ORDER BY rowid DESC LIMIT ?2)) ORDER BY rowid",
            )
            .map_err(sql)?;
        #[cfg(any(test, feature = "test-support"))]
        q.reset_status(rusqlite::StatementStatus::VmStep);
        let rows = q
            .query_map(params![room, sql_integer(finished as u64)?], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            let steps = q.get_status(rusqlite::StatementStatus::VmStep);
            VISIBLE_TASK_STEPS.with(|n| n.set(steps));
            record_agent_task_vm_steps(steps);
        }
        rows.into_iter()
            .map(|(id, room, agent, prompt, payload)| {
                Ok(decode_task(&id, &room, &agent, &prompt, &payload)
                    .unwrap_or_else(|_| quarantine::task(id, room, agent, prompt)))
            })
            .collect()
    }

    pub fn finished_room_tasks(
        &self,
        room: &str,
        visible_agents: &[&str],
        before: Option<i64>,
    ) -> Result<(Vec<AgentTaskExecution>, Option<i64>), DaemonError> {
        const PAGE_SIZE: usize = 32;
        let agents = encode(&visible_agents)?;
        let db = self.lock_connection("agent.lifecycle.finished_room_tasks")?;
        // Keep the cursor in the immutable task insertion order, so new tasks do not shift pages.
        // Apply trace visibility before the page boundary, so every page can use the same cursor.
        let mut query = db
            .prepare(
                "SELECT rowid,task_id,room_id,agent_id,prompt_id,payload FROM agent_tasks WHERE rowid IN (\
                 SELECT rowid FROM (\
                  SELECT rowid FROM (SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state='done' \
                   AND rowid<?2 AND agent_id IN (SELECT value FROM json_each(?3)) ORDER BY rowid DESC LIMIT ?4) \
                  UNION ALL SELECT rowid FROM (SELECT rowid FROM agent_tasks WHERE room_id=?1 AND state='cancelled' \
                   AND rowid<?2 AND agent_id IN (SELECT value FROM json_each(?3)) ORDER BY rowid DESC LIMIT ?4) \
                  ORDER BY rowid DESC LIMIT ?4)) ORDER BY rowid DESC",
            )
            .map_err(sql)?;
        let rows = query
            .query_map(
                params![
                    room,
                    before.unwrap_or(i64::MAX),
                    agents,
                    (PAGE_SIZE + 1) as i64
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        let next = (rows.len() > PAGE_SIZE).then(|| rows[PAGE_SIZE - 1].0);
        let tasks = rows
            .into_iter()
            .take(PAGE_SIZE)
            .map(|(_, id, room, agent, prompt, payload)| {
                let mut task = decode_task(&id, &room, &agent, &prompt, &payload)
                    .unwrap_or_else(|_| quarantine::task(id, room, agent, prompt));
                task.reason = crate::terminal::public_task_failure_reason(&task.reason);
                task
            })
            .collect();
        Ok((tasks, next))
    }
    /// Whether the task's terminal outcome is recorded. It is published only once the task's
    /// resources are settled, so a cancelled task that has it needs no further cancellation.
    pub fn agent_task_terminal_recorded(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.terminal_recorded")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3)",
            params![task.room_id, task.task_id, format!("task-terminal-{}", task.task_id)],
            |r| r.get(0),
        )
        .map_err(sql)
    }
    /// The task's recorded terminal: whether it succeeded and the answer published with it.
    pub fn agent_task_terminal_outcome(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<(bool, Option<serde_json::Value>)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.terminal_outcome")?;
        let stored: Option<(bool, Option<String>)> = db
            .query_row(
                "SELECT success,public_answer FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
                params![task.room_id, task.task_id, format!("task-terminal-{}", task.task_id)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        stored
            .map(|(success, answer)| Ok((success, answer.as_deref().map(decode).transpose()?)))
            .transpose()
    }
    /// Passive owner notices are delivered with the next ordinary task context,
    /// without creating a provider turn or displacing pending source receipts.
    pub fn agent_task_cancellation_notices(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.cancellation_notices")?;
        let mut q = db.prepare(&format!("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND {UNSETTLED_INBOX_PREDICATE} AND json_valid(payload) AND json_extract(payload,'$.kind')='work_cancelled' AND json_extract(payload,'$.state') IN ('pending','acknowledged') ORDER BY sequence LIMIT 128")).map_err(sql)?;
        let rows = q
            .query_map(params![room, agent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (sequence, source, occurrence, payload) = row.map_err(sql)?;
            decode_inbox(sequence, room, agent, &source, &occurrence, &payload)
        })
        .collect()
    }
    pub fn agent_registrations(&self, task: &str) -> Result<Vec<Registration>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.subscriptions")?;
        registrations(&db, task)
    }
    pub fn set_agent_registration_label(
        &self,
        registration_id: &str,
        label: &str,
    ) -> Result<(), DaemonError> {
        let trimmed = label.trim();
        if registration_id.trim().is_empty() || trimmed.is_empty() {
            return Ok(());
        }
        self.agent_lifecycle(Operation::SetRegistrationLabel {
            registration_id: registration_id.into(),
            label: trimmed.into(),
        })
        .map(|_| ())
    }
    pub fn agent_registration_labels(
        &self,
        registration_ids: &[String],
    ) -> Result<std::collections::BTreeMap<String, String>, DaemonError> {
        let mut labels = std::collections::BTreeMap::new();
        if registration_ids.is_empty() {
            return Ok(labels);
        }
        let db = self.lock_connection("agent.lifecycle.registration_labels")?;
        let mut query = db
            .prepare_cached("SELECT label FROM agent_registration_labels WHERE registration_id=?1")
            .map_err(sql)?;
        for id in registration_ids {
            if let Some(label) = query
                .query_row([id.as_str()], |row| row.get::<_, String>(0))
                .optional()
                .map_err(sql)?
            {
                labels.insert(id.clone(), label);
            }
        }
        Ok(labels)
    }
    pub fn agent_registration_label_for_source(
        &self,
        task_id: &str,
        source_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.registration_label_for_source")?;
        let mut query = db
            .prepare_cached(
                "SELECT l.label FROM agent_registrations r \
                 JOIN agent_registration_labels l ON l.registration_id=r.id \
                 WHERE r.task_id=?1 AND r.source_id=?2 ORDER BY r.rowid DESC LIMIT 1",
            )
            .map_err(sql)?;
        query
            .query_row(params![task_id, source_id], |row| row.get::<_, String>(0))
            .optional()
            .map_err(sql)
    }
    pub fn agent_registration_page(
        &self,
        recipient: (&str, &str),
        task: &str,
        before: Option<i64>,
        other_tasks: bool,
        include_history: bool,
        limit: u32,
    ) -> Result<Vec<(i64, Registration)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.registration_page")?;
        let mut query = db.prepare_cached(
            "SELECT r.rowid,r.payload FROM agent_tasks t JOIN agent_registrations r ON r.task_id=t.task_id
             WHERE t.room_id=?1 AND t.agent_id=?2 AND (t.task_id<>?3)=?5
             AND r.rowid < coalesce(?4, 9223372036854775807)
             AND ((?6 AND NOT ?5) OR (json_valid(r.payload) AND json_extract(r.payload,'$.live')=1))
             ORDER BY r.rowid DESC LIMIT ?7",
        ).map_err(sql)?;
        let rows = query
            .query_map(
                params![
                    recipient.0,
                    recipient.1,
                    task,
                    before,
                    other_tasks,
                    include_history,
                    limit
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .map_err(sql)?;
        rows.map(|row| {
            let (cursor, payload) = row.map_err(sql)?;
            Ok((cursor, decode(&payload)?))
        })
        .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn agent_registrations_of_other_tasks(
        &self,
        room: &str,
        agent: &str,
        task: &str,
    ) -> Result<Vec<Registration>, DaemonError> {
        self.agent_registration_page((room, agent), task, None, true, false, 64)
            .map(|rows| rows.into_iter().rev().map(|(_, row)| row).collect())
    }
    pub fn agent_delivery_front(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Option<InboxEvent>, DaemonError> {
        self.agent_work_delivery_front(room, agent, None)
    }
    /// A04 causal fence: with `work`, pending events of other origins wait
    /// behind the elevated task's own correlated wakes instead of blocking them.
    pub fn agent_work_delivery_front(
        &self,
        room: &str,
        agent: &str,
        work: Option<&str>,
    ) -> Result<Option<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.front")?;
        let row:Option<(i64,String,String,String)>=db.query_row(&format!("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND {OPEN_INBOX_PREDICATE} AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.state') IN ('submitting','uncertain','blocked') OR (json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND NOT ({QUEUED_MESSAGE}) AND (?3 IS NULL OR {WORK_CORRELATED})) ELSE 1 END ORDER BY sequence LIMIT 1"),params![room,agent,work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(sql)?;
        row.map(|(seq, source, id, payload)| decode_inbox(seq, room, agent, &source, &id, &payload))
            .transpose()
    }
    /// The next ordinary turn needs a cursor, never a job name in its instructions.
    pub fn first_access_ended_notice(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Option<u64>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.access_ended")?;
        db.query_row(
            &format!(
                "SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
                AND {OPEN_INBOX_PREDICATE} AND json_valid(payload)
                AND json_extract(payload,'$.kind')='access_ended'
                AND json_extract(payload,'$.state')='pending' ORDER BY sequence LIMIT 1"
            ),
            params![room, agent],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(sql)?
        .map(|sequence| u64::try_from(sequence).map_err(|_| error("corrupt inbox sequence")))
        .transpose()
    }

    /// The messages waiting for their recipient's next turn (every agent of the room with `agent`
    /// `None`), oldest first: a pending message that is not urgent and that no inbox read has shown yet.
    pub fn agent_queued_messages(
        &self,
        room: &str,
        agent: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.queued_messages")?;
        let mut q = db.prepare_cached(&format!("SELECT sequence,agent_id,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND (?2 IS NULL OR agent_id=?2) AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) AND {QUEUED_MESSAGE} AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence) ORDER BY sequence LIMIT {INBOX_PAGE}")).map_err(sql)?;
        let rows = q
            .query_map(params![room, agent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (seq, agent, source, id, payload) = row.map_err(sql)?;
            decode_inbox(seq, room, &agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Reads the room's queued messages together with the agents that have a pending non-quiet
    /// wake or an in-flight `submitting` (or brand-new urgent message) turn-start delivery in one
    /// single `agent_inbox` query.
    pub fn agent_room_inbox_snapshot(
        &self,
        room: &str,
        current_submit_epoch: u64,
        kernel_started_at_ms: u64,
    ) -> Result<RoomInboxSnapshot, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.room_inbox_snapshot")?;
        room_inbox_snapshot_in(&db, room, current_submit_epoch, kernel_started_at_ms)
    }

    /// Reads both `agent_inbox` snapshot and `agent_visible_wakes` inside ONE SQLite read
    /// transaction so an atomic wake-fire transition (`agent_wakes` `running -> exited` +
    /// `agent_inbox` `pending` insert) can never be torn across two separate reads.
    pub fn agent_room_inbox_and_wakes_snapshot(
        &self,
        room: &str,
        current_submit_epoch: u64,
        kernel_started_at_ms: u64,
        now: u64,
    ) -> Result<(RoomInboxSnapshot, Vec<AgentWake>), DaemonError> {
        let db = self.lock_connection("agent.lifecycle.room_inbox_and_wakes_snapshot")?;
        let tx = db.unchecked_transaction().map_err(sql)?;
        let inbox = room_inbox_snapshot_in(&tx, room, current_submit_epoch, kernel_started_at_ms)?;
        let wakes = wakes::visible_wake_rows_in(&tx, room, None, now, 0, -1, false)?
            .into_iter()
            .map(|(_, wake)| wake)
            .collect();
        tx.commit().map_err(sql)?;
        Ok((inbox, wakes))
    }
    /// Urgent steering is separate from FIFO idle wake admission. Only an in-flight
    /// (`submitting`) or unconfirmed (`uncertain`) attempt blocks subsequent urgent delivery;
    /// a quarantined `blocked` old delivery must not swallow new urgent work.
    pub fn agent_urgent_delivery_front(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Option<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.urgent")?;
        let row:Option<(i64,String,String,String)>=db.query_row(&format!("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND {OPEN_INBOX_PREDICATE} AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.state') IN ('submitting','uncertain') OR (json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND json_extract(payload,'$.urgent')=1 AND json_extract(payload,'$.attempted_at_ms') IS NULL) ELSE 1 END ORDER BY CASE WHEN json_valid(payload) AND json_extract(payload,'$.state')='pending' THEN 1 ELSE 0 END,sequence LIMIT 1"),params![room,agent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(sql)?;
        row.map(|(seq, source, id, payload)| decode_inbox(seq, room, agent, &source, &id, &payload))
            .transpose()
    }
    /// Pending urgent rows eligible to wake an idle agent past an older held, backed-off or
    /// quarantined delivery, in sequence order. Empty while any delivery is in flight
    /// (`submitting`), unconfirmed (`uncertain`), or unparseable.
    pub fn agent_idle_urgent_candidates(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.idle_urgent")?;
        let unresolved: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.state') IN ('submitting','uncertain') ELSE 1 END)",
                params![room, agent],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if unresolved {
            return Ok(Vec::new());
        }
        let mut q = db
            .prepare(&format!(
                "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND json_valid(payload) AND json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND json_extract(payload,'$.urgent')=1 ORDER BY sequence LIMIT {INBOX_PAGE}"
            ))
            .map_err(sql)?;
        let rows = q
            .query_map(params![room, agent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (seq, source, id, payload) = row.map_err(sql)?;
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }
    /// Includes accepted old messages: their recipient can disappear after delivery.
    pub fn agent_unsettled_reply_recipients(&self) -> Result<Vec<(String, String)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.reply_recipients")?;
        // Outside recipients (room '') neither request replies nor take deliveries.
        let mut q = db.prepare("SELECT DISTINCT i.room_id,i.agent_id FROM agent_inbox i WHERE i.room_id>'' AND json_valid(i.payload) AND json_extract(i.payload,'$.reply_requested')=1 AND NOT EXISTS(SELECT 1 FROM agent_source_occurrences o WHERE o.room_id=i.room_id AND o.source_id='agent-event-' || i.agent_id || '-' || i.sequence) ORDER BY i.room_id,i.agent_id").map_err(sql)?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }
    /// What failed starts of this delivery left: the attempt, the error and the next try.
    pub fn agent_start_failure(
        &self,
        sequence: u64,
    ) -> Result<Option<start_failures::StartFailure>, DaemonError> {
        let mut db = self.lock_connection("agent.lifecycle.start_failure")?;
        let tx = db.transaction().map_err(sql)?;
        start_failures::get(&tx, sequence)
    }
    /// Pending inbox rows, rather than task existence, own periodic delivery retries.
    pub fn agent_pending_inbox_recipients(&self) -> Result<Vec<(String, String)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.pending_recipients")?;
        let mut q = db.prepare(&format!("SELECT DISTINCT room_id,agent_id FROM agent_inbox WHERE room_id>'' AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) AND json_extract(payload,'$.state')='pending' AND {WAKE_KIND} ORDER BY room_id,agent_id")).map_err(sql)?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }
    /// Deliveries whose provider receipt never came and whose attempt began before
    /// `before_ms`: the kernel settles each itself. A leased worker settles its own
    /// (`leased:` runs), and a quarantined receipt carries no prompt.
    pub fn agent_interrupted_deliveries(
        &self,
        before_ms: u64,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.interrupted_deliveries")?;
        let mut q = db.prepare(&format!("SELECT sequence,room_id,agent_id,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id>'' AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) AND json_extract(payload,'$.state') IN ('submitting','uncertain','blocked') AND json_extract(payload,'$.prompt_id') IS NOT NULL AND COALESCE(json_extract(payload,'$.provider_run_id'),'') NOT LIKE 'leased:%' AND COALESCE(json_extract(payload,'$.attempted_at_ms'),0) < ?1 ORDER BY sequence")).map_err(sql)?;
        let rows = q
            .query_map([sql_integer(before_ms)?], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(sql)?;
        let mut events = vec![];
        for row in rows {
            // One damaged row never stops the lifecycle pass: it stays as it is, where the
            // sweep's quarantine of corrupt deliveries reports it with its reason.
            let decoded =
                row.map_err(sql)
                    .and_then(|(sequence, room, agent, source, id, payload)| {
                        decode_inbox(sequence, &room, &agent, &source, &id, &payload)
                    });
            match decoded {
                Ok(event) => events.push(event),
                Err(error) => crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "interrupted delivery row is damaged; left for quarantine",
                    serde_json::json!({"error": error.to_string()}),
                ),
            }
        }
        Ok(events)
    }
    /// Runs raw SQL against the ledger: tests damage and age rows the way a crash does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn agent_ledger_sql_for_test(&self, sql_text: &str) {
        let db = Connection::open(&self.path).unwrap();
        db.execute_batch(sql_text).unwrap();
    }
    /// Includes attempts awaiting a receipt. A refused attempt clears both
    /// identifiers. An accepted steer still matters after acknowledgement.
    pub fn turn_has_inbox_steer(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.turn_has_inbox_steer")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
             AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.target_prompt_id') END=?3
             AND json_extract(payload,'$.provider_run_id')=?4)",
            params![room, agent, prompt, run],
            |row| row.get(0),
        ).map_err(sql)
    }

    /// Steers into a leased turn whose outcome is still unconfirmed, as
    /// `(room, agent, steer id)`: a restart must ask their workers again.
    pub fn agent_unconfirmed_leased_steers(
        &self,
    ) -> Result<Vec<(String, String, String)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.unconfirmed_leased_steers")?;
        let mut q = db.prepare(&format!("SELECT room_id,agent_id,json_extract(payload,'$.prompt_id') FROM agent_inbox WHERE room_id>'' AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) AND json_extract(payload,'$.state') IN ('uncertain','blocked') AND json_extract(payload,'$.target_prompt_id') IS NOT NULL AND json_extract(payload,'$.prompt_id') IS NOT NULL AND json_extract(payload,'$.provider_run_id') LIKE 'leased:%' ORDER BY sequence")).map_err(sql)?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }
    /// Whether everything this prompt delivered from the inbox is for `task`. True for a prompt
    /// that delivered nothing from there.
    pub fn prompt_delivers_only_for_task(
        &self,
        prompt: &str,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .agent_events_for_prompt(&task.room_id, &task.agent_id, prompt)?
            .iter()
            .all(|event| delivery::names_task(event, task)))
    }
    /// The batch a prompt delivered, in sequence order.
    pub fn agent_events_for_prompt(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.receipt")?;
        let mut q=db.prepare("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id')=?3 ELSE 0 END ORDER BY sequence").map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, prompt], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (seq, source, id, payload) = row.map_err(sql)?;
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }
    /// Unsettled `reply_requested` messages owed by `task_id` (either started by the request
    /// directly as `agent-event-<agent>-<seq>` or bound in `agent_reply_turns`).
    pub fn agent_unsettled_reply_events_for_task(
        &self,
        room: &str,
        agent: &str,
        task_id: &str,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.task_replies")?;
        let mut q = db
            .prepare(
                "SELECT i.sequence,i.source_id,i.occurrence_id,i.payload
                 FROM agent_inbox i
                 WHERE i.room_id=?1
                   AND i.agent_id=?2
                   AND json_valid(i.payload)
                   AND json_extract(i.payload,'$.reply_requested')=1
                   AND (
                       EXISTS(
                           SELECT 1 FROM agent_reply_turns l
                           WHERE l.sequence=i.sequence AND l.task_id=?3
                       )
                       OR (
                           'agent-event-' || i.agent_id || '-' || i.sequence = ?3
                           AND NOT EXISTS(
                               SELECT 1 FROM agent_reply_turns l
                               WHERE l.sequence=i.sequence
                           )
                       )
                   )
                   AND NOT EXISTS(
                       SELECT 1 FROM agent_source_occurrences o
                       WHERE o.room_id=i.room_id
                         AND o.source_id='agent-event-' || i.agent_id || '-' || i.sequence
                   )
                 ORDER BY i.sequence",
            )
            .map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, task_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|row| {
            let (seq, source, id, payload) = row.map_err(sql)?;
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }
    /// Whether `task` still owes an unsettled `reply_requested` answer to another agent.
    pub fn agent_task_owes_reply(&self, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
        Ok(!self
            .agent_unsettled_reply_events_for_task(&task.room_id, &task.agent_id, &task.task_id)?
            .is_empty())
    }
    /// Binds any unsettled reply requests of `original_task_id` to an automatic repeat task so
    /// the repeat delivers the answer once when it finishes.
    pub fn agent_bind_reply_repeat(
        &self,
        room: &str,
        agent: &str,
        original_task_id: &str,
        repeat_task_id: &str,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::BindReplyRepeat {
            room: room.to_owned(),
            agent: agent.to_owned(),
            original_task: original_task_id.to_owned(),
            repeat_task: repeat_task_id.to_owned(),
        })
        .map(|_| ())
    }
    /// The send boundary's cut of this prompt's batch (row 619), rebuilt from the rows it wrote:
    /// the rows the batch was admitted with (those it still carries and the cut ones) and the
    /// tasks it gave their waits back, as they are now. `None` when nothing was cut out of the
    /// prompt. Every send of the prompt derives its text from it again and runs the rows of
    /// those waits again, so a stop before either is repaired at the next send.
    pub fn agent_prompt_cut(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<CutBatch>, DaemonError> {
        let cut = {
            let db = self.lock_connection("agent.lifecycle.prompt_cut")?;
            let mut q = db.prepare("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.payload.cut_from_prompt')=?3 ELSE 0 END ORDER BY sequence").map_err(sql)?;
            let rows = q
                .query_map(params![room, agent, prompt], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(sql)?;
            rows.map(|row| {
                let (seq, source, id, payload) = row.map_err(sql)?;
                decode_inbox(seq, room, agent, &source, &id, &payload)
            })
            .collect::<Result<Vec<_>, DaemonError>>()?
        };
        if cut.is_empty() {
            return Ok(None);
        }
        let mut released: Vec<AgentTaskExecution> = Vec::new();
        for e in &cut {
            let ids = e.payload[delivery::CUT_RELEASED_TASKS].as_array();
            for id in ids.into_iter().flatten().filter_map(|id| id.as_str()) {
                if released.iter().any(|t| t.task_id == id) {
                    continue;
                }
                released.extend(self.agent_task(id)?);
            }
        }
        let mut admitted = self.agent_events_for_prompt(room, agent, prompt)?;
        admitted.extend(cut);
        Ok(Some(CutBatch { released, admitted }))
    }
    /// The row that leads the batch of a prompt: its receipt is the batch's.
    pub fn agent_event_for_prompt(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<InboxEvent>, DaemonError> {
        Ok(self
            .agent_events_for_prompt(room, agent, prompt)?
            .into_iter()
            .next())
    }
    /// Pending rows after `lead` that one wake may carry with it, in order,
    /// up to the first reply request (answered by a turn of its own) or the
    /// first row that wakes a second task (a prompt resumes one task).
    pub fn agent_delivery_batch(
        &self,
        lead: &InboxEvent,
        steer: bool,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        if lead.reply_requested {
            return Ok(Vec::new());
        }
        let mut slot =
            delivery::WakeSlot::new(self.agent_tasks(Some(&lead.room_id), Some(&lead.agent_id))?);
        slot.take(lead);
        let mut batch = Vec::new();
        for event in self.agent_work_inbox(&lead.room_id, &lead.agent_id, lead.sequence, None)? {
            if event.reply_requested {
                break;
            }
            if !delivery::batch_member(&event, steer, work) {
                continue;
            }
            if !slot.take(&event) {
                break;
            }
            batch.push(event);
        }
        Ok(batch)
    }
    /// Where an agent starts reading for a wake led by `lead`: before the
    /// oldest row still pending for it, so a message held for its running turn
    /// is read with the urgent one that skips it (an ack through the urgent
    /// row would settle the unread one).
    pub fn agent_read_cursor(
        &self,
        lead: &InboxEvent,
        work: Option<&str>,
    ) -> Result<u64, DaemonError> {
        let mut oldest = lead.sequence;
        self.scan_agent_inbox_open(&lead.room_id, &lead.agent_id, 0, work, |event| {
            if event.sequence >= lead.sequence {
                return ControlFlow::Break(());
            }
            if event.state == "pending" {
                oldest = event.sequence;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })?;
        Ok(oldest.saturating_sub(1))
    }
    /// Visits an agent's open inbox rows after `after` in order through `agent_inbox_open`,
    /// skipping acknowledged, handled, expired, and failed history.
    pub fn scan_agent_inbox_open(
        &self,
        room: &str,
        agent: &str,
        mut after: u64,
        work: Option<&str>,
        mut visit: impl FnMut(InboxEvent) -> ControlFlow<()>,
    ) -> Result<(), DaemonError> {
        loop {
            let page = self.agent_work_inbox_open(room, agent, after, i64::MAX as u64, work)?;
            let full = page.len() >= INBOX_PAGE;
            let Some(last) = page.last().map(|event| event.sequence) else {
                return Ok(());
            };
            for event in page {
                if visit(event).is_break() {
                    return Ok(());
                }
            }
            if !full {
                return Ok(());
            }
            after = last;
        }
    }
    /// Visits an agent's inbox rows after `after` in order, page by page, until
    /// `visit` breaks: closed rows are kept, so one page is not the inbox.
    pub fn scan_agent_inbox(
        &self,
        room: &str,
        agent: &str,
        mut after: u64,
        work: Option<&str>,
        mut visit: impl FnMut(InboxEvent) -> ControlFlow<()>,
    ) -> Result<(), DaemonError> {
        loop {
            let page = self.agent_work_inbox(room, agent, after, work)?;
            let full = page.len() >= INBOX_PAGE;
            let Some(last) = page.last().map(|event| event.sequence) else {
                return Ok(());
            };
            for event in page {
                if visit(event).is_break() {
                    return Ok(());
                }
            }
            if !full {
                return Ok(());
            }
            after = last;
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn agent_inbox(
        &self,
        room: &str,
        agent: &str,
        after: u64,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        self.agent_work_inbox(room, agent, after, None)
    }

    /// The answer this kernel gave to a peer request of another kernel, if it already acted on it.
    pub fn peer_agent_request_answer(
        &self,
        kernel: &str,
        request_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.peer_requests")?;
        db.query_row(
            "SELECT answer FROM peer_agent_requests WHERE sender_kernel_id=?1 AND request_id=?2",
            params![kernel, request_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)
    }

    /// Keeps the first answer to a peer request, so a retry gets the same one.
    pub fn remember_peer_agent_request_answer(
        &self,
        kernel: &str,
        request_id: &str,
        answer: &str,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::RememberPeerRequest {
            kernel: kernel.into(),
            request_id: request_id.into(),
            answer: answer.into(),
        })
        .map(|_| ())
    }

    pub fn agent_work_inbox(
        &self,
        room: &str,
        agent: &str,
        after: u64,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox")?;
        let correlated = WORK_CORRELATED.replace("?3", "?4");
        let mut q=db.prepare(&format!("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence>?3 AND (?4 IS NULL OR {correlated}) ORDER BY sequence LIMIT {INBOX_PAGE}")).map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, sql_integer(after)?, work], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, source, id, payload) = r.map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Only a successful explicit inbox read, never text staged for a provider.
    pub fn agent_inbox_was_read(&self, sequence: u64) -> Result<bool, DaemonError> {
        self.lock_connection("agent.lifecycle.inbox_read")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_inbox_read WHERE sequence=?1)",
                [sql_integer(sequence)?],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    /// One inbox row by its sequence, which is global; whether an inbox read has shown it comes with it.
    pub fn agent_inbox_event(
        &self,
        sequence: u64,
    ) -> Result<Option<(InboxEvent, bool)>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox_event")?;
        let row: Option<(String, String, String, String, String, bool)> = db
            .query_row(
                "SELECT room_id,agent_id,source_id,occurrence_id,payload,EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence) FROM agent_inbox WHERE sequence=?1",
                [sql_integer(sequence)?],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(sql)?;
        row.map(|(room, agent, source, id, payload, shown)| {
            decode_inbox(
                sql_integer(sequence)?,
                &room,
                &agent,
                &source,
                &id,
                &payload,
            )
            .map(|event| (event, shown))
        })
        .transpose()
    }

    /// The recipient's rows for one occurrence id, read through the occurrence index.
    pub fn agent_inbox_occurrence(
        &self,
        room: &str,
        agent: &str,
        occurrence: &str,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox")?;
        let mut q = db
            .prepare_cached("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND occurrence_id=?3 ORDER BY sequence")
            .map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, occurrence], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, source, id, payload) = r.map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Open `child_decision` inbox rows for `interaction_id` across all holders and tenures
    /// except `keep_occurrence` (if any).
    pub fn open_child_decision_events_for_card(
        &self,
        interaction_id: &str,
        keep_occurrence: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox")?;
        let mut q = db
            .prepare_cached(&format!(
                "SELECT sequence,room_id,agent_id,source_id,occurrence_id,payload \
                 FROM agent_inbox \
                 WHERE room_id>'' AND {OPEN_INBOX_PREDICATE} \
                   AND json_valid(payload) \
                   AND json_extract(payload,'$.kind')='child_decision' \
                   AND json_extract(payload,'$.payload.interaction_id')=?1 \
                   AND (?2 IS NULL OR occurrence_id<>?2) \
                 ORDER BY sequence"
            ))
            .map_err(sql)?;
        let rows = q
            .query_map(params![interaction_id, keep_occurrence], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, room, agent, source, id, payload) = r.map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(seq, &room, &agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Most recent inbox rows for an agent, newest first (bounded by `limit`).
    pub fn agent_inbox_recent(
        &self,
        room: &str,
        agent: &str,
        limit: usize,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox_recent")?;
        let mut q = db
            .prepare_cached("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 ORDER BY sequence DESC LIMIT ?3")
            .map_err(sql)?;
        let rows = q
            .query_map(params![room, agent, sql_integer(limit as u64)?], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, source, id, payload) = r.map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Truly open inbox events in `(after, upto]`, read through `agent_inbox_open` so neither
    /// ordinary `acknowledged` history nor terminal history is scanned (row 780).
    pub fn agent_work_inbox_open(
        &self,
        room: &str,
        agent: &str,
        after: u64,
        upto: u64,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.open")?;
        Self::query_work_inbox_open(&db, room, agent, after, upto, work)
    }

    fn query_work_inbox_open(
        db: &Connection,
        room: &str,
        agent: &str,
        after: u64,
        upto: u64,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let correlated = WORK_CORRELATED.replace("?3", "?5");
        let mut q = db
            .prepare(&format!(
                "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox \
                 WHERE room_id=?1 AND agent_id=?2 AND sequence>?3 AND sequence<=?4 \
                 AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) \
                 AND (?5 IS NULL OR {correlated}) \
                 ORDER BY sequence LIMIT {INBOX_PAGE}"
            ))
            .map_err(sql)?;
        let rows = q
            .query_map(
                params![room, agent, sql_integer(after)?, sql_integer(upto)?, work],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, source, id, payload) = r.map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }

    /// Range-ACK candidates in `(after, upto]`: open rows (via `agent_inbox_open`) merged with
    /// plain-acknowledged timer rows (via `agent_inbox_plain_acked_timers`), ordered by sequence.
    /// Ordinary `acknowledged`, `handled`, `expired`, and `failed` history is never scanned (row 780).
    pub fn agent_work_inbox_ack_candidates(
        &self,
        room: &str,
        agent: &str,
        after: u64,
        upto: u64,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.ack_candidates")?;
        let mut open = Self::query_work_inbox_open(&db, room, agent, after, upto, work)?;
        let correlated = WORK_CORRELATED
            .replace("(payload,", "(i.payload,")
            .replace("?3", "?5");
        let mut tq = db
            .prepare(&format!(
                "SELECT i.sequence,i.source_id,i.occurrence_id,i.payload \
                 FROM agent_inbox_plain_acked_timers t \
                 JOIN agent_inbox i ON i.sequence=t.sequence \
                 WHERE t.room_id=?1 AND t.agent_id=?2 AND t.sequence>?3 AND t.sequence<=?4 \
                 AND (?5 IS NULL OR {correlated}) \
                 ORDER BY t.sequence LIMIT {INBOX_PAGE}"
            ))
            .map_err(sql)?;
        let timer_rows = tq
            .query_map(
                params![room, agent, sql_integer(after)?, sql_integer(upto)?, work],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(sql)?;
        let timers: Vec<InboxEvent> = timer_rows
            .map(|r| {
                let (seq, source, id, payload) = r.map_err(sql)?;
                #[cfg(any(test, feature = "test-support"))]
                INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
                decode_inbox(seq, room, agent, &source, &id, &payload)
            })
            .collect::<Result<_, _>>()?;
        if timers.is_empty() {
            return Ok(open);
        }
        open.extend(timers);
        open.sort_by_key(|event| event.sequence);
        open.dedup_by_key(|event| event.sequence);
        open.truncate(INBOX_PAGE);
        Ok(open)
    }

    /// Direct O(1) lookup of one inbox row for `(room, agent, sequence)` scoped to `work`.
    pub fn agent_work_inbox_event(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        work: Option<&str>,
    ) -> Result<Option<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.one")?;
        let correlated = WORK_CORRELATED.replace("?3", "?4");
        let mut q = db
            .prepare(&format!(
                "SELECT source_id,occurrence_id,payload FROM agent_inbox \
                 WHERE room_id=?1 AND agent_id=?2 AND sequence=?3 \
                 AND (?4 IS NULL OR {correlated})"
            ))
            .map_err(sql)?;
        let row: Option<(String, String, String)> = q
            .query_row(params![room, agent, sql_integer(sequence)?, work], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
            .map_err(sql)?;
        row.map(|(source, id, payload)| {
            #[cfg(any(test, feature = "test-support"))]
            INBOX_ROWS_READ.with(|n| n.set(n.get() + 1));
            decode_inbox(sql_integer(sequence)?, room, agent, &source, &id, &payload)
        })
        .transpose()
    }

    /// O(log N) count of events at or below `upto` via maintained monotonic ordinal tables,
    /// avoiding historical index scans on repeated range ACKs (row 780).
    pub fn agent_work_inbox_count_through(
        &self,
        room: &str,
        agent: &str,
        upto: u64,
        work: Option<&str>,
    ) -> Result<usize, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.count")?;
        let count: i64 = match work {
            None => db
                .query_row(
                    "SELECT COALESCE((SELECT ordinal FROM agent_inbox_ordinals WHERE room_id=?1 AND agent_id=?2 AND sequence<=?3 ORDER BY sequence DESC LIMIT 1),0)",
                    params![room, agent, sql_integer(upto)?],
                    |r| r.get(0),
                )
                .map_err(sql)?,
            Some(work) => db
                .query_row(
                    "SELECT COALESCE((SELECT ordinal FROM agent_inbox_work_ordinals WHERE room_id=?1 AND agent_id=?2 AND work_id=?3 AND sequence<=?4 ORDER BY sequence DESC LIMIT 1),0)",
                    params![room, agent, work, sql_integer(upto)?],
                    |r| r.get(0),
                )
                .map_err(sql)?,
        };
        Ok(count.max(0) as usize)
    }

    /// Whether an open row the agent was never shown still asks something of it. A person's cancel
    /// notice does not: it waits for a next turn, which it never starts.
    pub fn agent_has_unread_work(&self, room: &str, agent: &str) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.unread_work")?;
        let mut q = db
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 \
                 AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) \
                 AND {WAKE_KIND} \
                 AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence))"
            ))
            .map_err(sql)?;
        q.query_row(params![room, agent], |row| row.get(0))
            .map_err(sql)
    }

    /// Open rows with `after < sequence <= upto` the agent was never shown by an inbox read, whatever
    /// cursor it passed: the read state is the ledger's, not the agent's.
    pub fn agent_unread_inbox(
        &self,
        room: &str,
        agent: &str,
        after: u64,
        upto: u64,
        work: Option<&str>,
    ) -> Result<Vec<InboxEvent>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.inbox.unread")?;
        let correlated = WORK_CORRELATED.replace("?3", "?5");
        let mut q=db.prepare(&format!("SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence>?3 AND sequence<=?4 AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence) AND (?5 IS NULL OR {correlated}) ORDER BY sequence LIMIT {INBOX_PAGE}")).map_err(sql)?;
        let rows = q
            .query_map(
                params![room, agent, sql_integer(after)?, sql_integer(upto)?, work],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(sql)?;
        rows.map(|r| {
            let (seq, source, id, payload) = r.map_err(sql)?;
            decode_inbox(seq, room, agent, &source, &id, &payload)
        })
        .collect()
    }
}

/// The wake rows and their promoted prompt become durable in the same transaction.
pub fn record_prompt_state_in(
    tx: &Transaction<'_>,
    state: &crate::durable_prompt_state::DurablePromptStateEventPayload,
) -> rusqlite::Result<()> {
    let Some(prompt) = state
        .active_prompt
        .as_ref()
        .filter(|prompt| !prompt.inbox_wakes().is_empty())
    else {
        return Ok(());
    };
    if tx.execute(
        "INSERT OR IGNORE INTO agent_inbox_promotions(prompt_id) VALUES(?1)",
        [prompt.id()],
    )? == 0
    {
        return Ok(());
    }
    delivery::admit_promoted_wakes(
        tx,
        &state.session_id,
        &state.agent_id,
        prompt.id(),
        prompt.inbox_wakes(),
        prompt.a_guest_wrote(),
    )
    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

pub fn execute(
    db: &mut Connection,
    request: Request,
    faults: &faults::AgentFaults,
    followed: &outside::Followed,
    deadline_clock: &DeadlineClockState,
    event_writes: &super::DurableEventWriteTracker,
) -> bool {
    if let Some(gate) = &request.gate {
        if gate
            .compare_exchange(
                REQUEST_GATE_WAITING,
                REQUEST_GATE_RUNNING,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
    }
    // MP-08 / MP-09 / MP-10 / MP-11 A12-S02: no objective or operation payload in diagnostics.
    let trace = match &request.operation {
        Operation::ControlGoal { task, action, .. } => match action.as_str() {
            "pause" => Some((task.clone(), "pause")),
            "resume" => Some((task.clone(), "resume")),
            "cancel" => Some((task.clone(), "cancel")),
            "interval" => Some((task.clone(), "interval")),
            "edit" => Some((task.clone(), "edit")),
            _ => None,
        },
        _ => None,
    };
    let changes_targets = match &request.operation {
        Operation::Outside(mutation) => Some(mutation.changes_targets()),
        _ => None,
    };
    let (updates_deadline_presence, updates_deadline_beat) = match &request.operation {
        Operation::SetDeadline { deadline, .. } => (true, deadline.is_some()),
        Operation::BeatDeadlineClock { .. } | Operation::ResumeDeadlines { .. } => (false, true),
        _ => (false, false),
    };
    let started = std::time::Instant::now();
    let mut uncertain = false;
    let result = (|| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let begun = std::time::Instant::now();
        let duplicate = faults
            .duplicates_deliveries()
            .then(|| {
                faults::delivery_kind(&request.operation)
                    .map(|kind| (kind, request.operation.clone()))
            })
            .flatten();
        let dropped_ack = faults
            .wants_ack_dropped(&request.operation)
            .then(|| faults::delivery_kind(&request.operation))
            .flatten();
        let receipt_fails = faults.fails_worker_receipt(&request.operation);
        let value = apply(&tx, request.operation)?;
        let applied = std::time::Instant::now();
        if faults.writer_fails() {
            drop(tx);
            return Err(error(
                "agent lifecycle write failed (CHARIOX_AGENT_FAULT_DIR/writer-fail); nothing was committed",
            ));
        }
        if receipt_fails {
            drop(tx);
            return Err(error(
                "worker receipt write failed (CHARIOX_AGENT_FAULT_DIR/worker-receipt-fail); nothing was committed",
            ));
        }
        let committed = tx.commit();
        if let Some((key, action)) = trace {
            crate::runtime::command_latency::log_goal_writer_phases(
                &key,
                action,
                started.duration_since(request.enqueued_at),
                begun.duration_since(started),
                applied.duration_since(begun),
                applied.elapsed(),
            );
        }
        if let Err(e) = committed {
            uncertain = !super::storage_full::observe(&e);
            return Err(error(if uncertain {
                "commit uncertain; restart required".into()
            } else {
                e.to_string()
            }));
        }
        // A scheduler tick that fired nothing delivered nothing.
        let delivered = !matches!(&value, Outcome::Wakes(fired) if fired.is_empty());
        if let Some((kind, operation)) = duplicate.filter(|_| delivered) {
            redeliver(db, faults, kind, operation);
        }
        if let Some(kind) = dropped_ack {
            faults.ack_dropped(kind);
            return Err(error(
                "agent lifecycle acknowledgement dropped (CHARIOX_AGENT_FAULT_DIR/drop-ack); the write committed",
            ));
        }
        Ok(value)
    })();
    // Publishers re-read the followed targets and offer every run state again after a
    // target change, and after an outside mutation nobody may be waiting for that failed.
    if changes_targets.is_some_and(|changes| changes || result.is_err()) {
        followed.changed();
    }
    if result.is_ok() && (updates_deadline_presence || updates_deadline_beat) {
        deadline_clock.sync_after_commit(db, updates_deadline_presence, updates_deadline_beat);
    }
    if result.is_ok() {
        event_writes.sync_from_connection(db);
    }
    let _ = request.response.send(result);
    uncertain
}
/// G05 drill: the same delivery arrives again after the first committed.
fn redeliver(db: &mut Connection, faults: &faults::AgentFaults, kind: &str, operation: Operation) {
    let outcome = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)
        .and_then(|tx| {
            let applied = apply(&tx, operation).map(|_| ());
            tx.commit().map_err(sql)?;
            applied
        });
    faults.record_duplicate(kind, outcome.as_ref().err());
}
fn load(tx: &Transaction<'_>, id: &str) -> Result<AgentTaskExecution, DaemonError> {
    let mut q = tx
        .prepare_cached(
            "SELECT room_id,agent_id,prompt_id,payload FROM agent_tasks WHERE task_id=?1",
        )
        .map_err(sql)?;
    #[cfg(any(test, feature = "test-support"))]
    q.reset_status(rusqlite::StatementStatus::VmStep);
    let row: Option<(String, String, String, String)> = q
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()
        .map_err(sql)?;
    #[cfg(any(test, feature = "test-support"))]
    record_agent_task_vm_steps(q.get_status(rusqlite::StatementStatus::VmStep));
    let (room, agent, prompt, payload) = row.ok_or_else(|| error("task unavailable"))?;
    decode_task(id, &room, &agent, &prompt, &payload)
}
fn for_turn(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
) -> Result<Option<AgentTaskExecution>, DaemonError> {
    let mut q = tx
        .prepare_cached(
            "SELECT task_id,payload FROM agent_tasks WHERE room_id=?1 AND agent_id=?2 AND prompt_id=?3",
        )
        .map_err(sql)?;
    #[cfg(any(test, feature = "test-support"))]
    q.reset_status(rusqlite::StatementStatus::VmStep);
    let row: Option<(String, String)> = q
        .query_row(params![room, agent, prompt], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sql)?;
    #[cfg(any(test, feature = "test-support"))]
    record_agent_task_vm_steps(q.get_status(rusqlite::StatementStatus::VmStep));
    row.map(|(id, payload)| decode_task(&id, room, agent, prompt, &payload))
        .transpose()
}
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Virtual machine steps of the last visible-tasks read on this thread.
    pub static VISIBLE_TASK_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    /// Task registration lists loaded on this thread, so a test can bound what one operation reads.
    pub static REGISTRATION_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tasks decoded on this thread, so a test can bound what one operation reads.
    pub static DECODED_TASKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Inbox rows decoded by the recipient reads on this thread.
    pub static INBOX_ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Virtual machine steps of the per-prompt inbox lookups (batch siblings, unread steers) on this thread.
    pub static INBOX_LOOKUP_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}
fn decode_task(
    id: &str,
    room: &str,
    agent: &str,
    prompt: &str,
    payload: &str,
) -> Result<AgentTaskExecution, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    {
        DECODED_TASKS.with(|n| n.set(n.get() + 1));
        AGENT_TASK_WORK_DECODED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let t: AgentTaskExecution = decode(payload)?;
    if t.task_id != id || t.room_id != room || t.agent_id != agent || t.prompt_id != prompt {
        return Err(error("task identity corrupt; quarantine required"));
    }
    if let Some(g) = &t.goal {
        if g.schema_version != 1
            || g.owner_user_id != t.owner_user_id
            || g.room_id != room
            || g.agent_id != agent
            || g.original_prompt_id != id
            || g.id != format!("goal:{id}")
            || !(1..=60).contains(&g.check_in_minutes)
            || g.objective_revision == 0
            || g.objective.trim().is_empty()
            || g.objective.len() > goals::RESULT_LIMIT
            || g.evaluation.as_ref().is_some_and(|e| {
                e.origin != "completion_check"
                    || e.prompt_id.is_empty()
                    || e.work_prompt_id.is_empty()
                    || e.objective_revision == 0
                    || e.objective_revision > g.objective_revision
                    || e.ledger_revision == 0
                    || e.deadline_ms != e.started_at_ms.saturating_add(goals::CHECK_BOUND_MS)
            })
            || (t.state == ExecutionState::Done
                && (g.final_answer.as_ref().is_none_or(|s| s.trim().is_empty())
                    || g.evidence.is_empty()))
        {
            return Err(error("goal binding/schema corrupt; quarantine required"));
        }
    }
    if t.state == ExecutionState::Waiting
        && t.wait.as_ref().is_none_or(|w| {
            w.registration_ids.is_empty()
                || w.deadline_ms.is_some_and(|deadline| {
                    deadline <= w.started_at_ms || deadline > i64::MAX as u64
                })
        })
    {
        return Err(error("wait state corrupt; quarantine required"));
    }
    // Work the turn left running (`outlives_turn`) is supervised after the task ends.
    if t.state == ExecutionState::Done
        && t.obligations
            .iter()
            .any(|o| o.requires_resolution() && !o.outlives_turn())
    {
        return Err(error(
            "done has unfinished obligations; quarantine required",
        ));
    }
    Ok(t)
}
fn save(tx: &Transaction<'_>, task: &AgentTaskExecution) -> Result<(), DaemonError> {
    let previous = tx
        .query_row(
            "SELECT payload FROM agent_tasks WHERE task_id=?1",
            [&task.task_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(sql)?
        .map(|s| decode::<AgentTaskExecution>(&s))
        .transpose()?;
    write_task(tx, task, previous.as_ref())
}

fn write_task(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    previous: Option<&AgentTaskExecution>,
) -> Result<(), DaemonError> {
    tx.execute("INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(task_id) DO UPDATE SET prompt_id=excluded.prompt_id,payload=excluded.payload",params![task.task_id,task.room_id,task.agent_id,task.prompt_id,encode(task)?]).map_err(sql)?;
    outside::publish_task(tx, task, previous)?;
    if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled) {
        // Peer follows and work that continues after a normal turn remain available for adoption.
        let retained: Vec<_> = task
            .obligations
            .iter()
            .filter(|o| task.state == ExecutionState::Done && o.outlives_turn())
            .map(|o| &o.id)
            .collect();
        tx.execute(
            "UPDATE agent_registrations SET payload=json_set(payload,'$.live',json('false'))
             WHERE task_id=?1 AND json_valid(payload) AND COALESCE(json_extract(payload,'$.peer'),0)=0
             AND NOT EXISTS(SELECT 1 FROM json_each(?2) retained WHERE retained.value=json_extract(payload,'$.obligation_id'))",
            params![task.task_id, encode(&retained)?],
        ).map_err(sql)?;
    }
    Ok(())
}
/// Whether the payload `p` holds an obligation that still requires resolution (the SQL of
/// `AgentObligation::requires_resolution`: open or settling, or failed after a dispatch that was
/// not rejected), or an obligation entry that is not a readable obligation (a required field that
/// is not text, or an optional one present as neither text nor null): such a task stays
/// swept, where reading it quarantines the row for the owner. (`json_each` hands a string element
/// back as plain text: only an object is read, by its fields.)
fn owes_resolution(p: &str) -> String {
    format!(
        "CASE WHEN json_valid({p}) THEN EXISTS (SELECT 1 FROM json_each({p},'$.obligations') AS o \
         WHERE CASE WHEN o.type='object' THEN ( \
                json_type(o.value,'$.id') IS NOT 'text' \
             OR json_type(o.value,'$.kind') IS NOT 'text' \
             OR json_type(o.value,'$.status') IS NOT 'text' \
             OR json_type(o.value,'$.dispatch_state') IS NOT 'text' \
             OR json_type(o.value,'$.resource_id') NOT IN ('text','null') \
             OR json_type(o.value,'$.completion_task_id') NOT IN ('text','null') \
             OR json_extract(o.value,'$.status') IN ('open','settling') \
             OR (json_extract(o.value,'$.status')='failed' \
                 AND json_extract(o.value,'$.dispatch_state') IS NOT 'rejected')) \
            ELSE 1 END) ELSE 0 END"
    )
}

/// Tasks are kept after they finish, so the lookups that run on every turn and every sweep
/// read an index instead of decoding the whole ledger. An unreadable payload indexes as NULL.
fn index_task_lookups(db: &Connection) -> Result<(), DaemonError> {
    let columns: Vec<String> = db
        .prepare("PRAGMA table_xinfo(agent_tasks)")
        .map_err(sql)?
        .query_map([], |r| r.get(1))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    for (column, value) in [
        ("state", "TEXT", "json_extract(payload,'$.state')"),
        ("pending_prompt_id", "TEXT", "json_extract(payload,'$.pending_prompt_id')"),
        (
            "obligated",
            "INTEGER",
            "json_array_length(payload,'$.obligations')>0",
        ),
    ]
    .map(|(column, kind, value)| (column, format!("{kind} GENERATED ALWAYS AS (CASE WHEN json_valid(payload) THEN {value} END) VIRTUAL")))
    {
        if !columns.iter().any(|c| c == column) {
            db.execute_batch(&format!("ALTER TABLE agent_tasks ADD COLUMN {column} {value}"))
                .map_err(sql)?;
        }
    }
    if !columns
        .iter()
        .any(|column| column == "terminal_outcome_recorded")
    {
        // A cancelled task and its terminal source commit separately. Remember that
        // completion durably, so every later sweep reads only the pending work.
        db.execute_batch(
            "SAVEPOINT task_terminal_projection;
             ALTER TABLE agent_tasks ADD COLUMN terminal_outcome_recorded INTEGER NOT NULL DEFAULT 0
                 CHECK(terminal_outcome_recorded IN (0,1));
             UPDATE agent_tasks AS t SET terminal_outcome_recorded=1 WHERE EXISTS(
                 SELECT 1 FROM agent_source_occurrences o WHERE o.room_id=t.room_id
                 AND o.source_id=t.task_id AND o.occurrence_id='task-terminal-'||t.task_id);
             RELEASE task_terminal_projection;",
        )
        .map_err(sql)?;
    }
    if !columns.iter().any(|column| column == "owes_resolution") {
        // Stored, and kept by the triggers below on every write of a payload: the sweep reads
        // only the tasks that still owe something through an index, instead of scanning the
        // obligations of every task that ever had one on each pass (row 690).
        db.execute_batch(&format!(
            "SAVEPOINT task_owes_resolution;
             ALTER TABLE agent_tasks ADD COLUMN owes_resolution INTEGER NOT NULL DEFAULT 0
                 CHECK(owes_resolution IN (0,1));
             UPDATE agent_tasks SET owes_resolution=1 WHERE {};
             RELEASE task_owes_resolution;",
            owes_resolution("payload")
        ))
        .map_err(sql)?;
    }
    db.execute_batch(&format!(
        "CREATE TRIGGER IF NOT EXISTS agent_tasks_owes_resolution_insert AFTER INSERT ON agent_tasks
         BEGIN UPDATE agent_tasks SET owes_resolution=({0}) WHERE rowid=NEW.rowid; END;
         CREATE TRIGGER IF NOT EXISTS agent_tasks_owes_resolution_update AFTER UPDATE OF payload ON agent_tasks
         BEGIN UPDATE agent_tasks SET owes_resolution=({0}) WHERE rowid=NEW.rowid; END;",
        owes_resolution("NEW.payload")
    ))
    .map_err(sql)?;
    if !columns
        .iter()
        .any(|column| column == "outcome_turn_prompt_id")
    {
        // Kept beside the task, not in its payload: the payload is the task clients read.
        db.execute_batch("ALTER TABLE agent_tasks ADD COLUMN outcome_turn_prompt_id TEXT")
            .map_err(sql)?;
    }
    if !columns
        .iter()
        .any(|column| column == "dismissed_card_revision")
    {
        db.execute_batch("ALTER TABLE agent_tasks ADD COLUMN dismissed_card_revision INTEGER")
            .map_err(sql)?;
    }
    let registration_columns: Vec<String> = db
        .prepare("PRAGMA table_xinfo(agent_registrations)")
        .map_err(sql)?
        .query_map([], |r| r.get(1))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    if !registration_columns.iter().any(|c| c == "source_id") {
        db.execute_batch(
            "ALTER TABLE agent_registrations ADD COLUMN source_id TEXT GENERATED ALWAYS AS \
             (CASE WHEN json_valid(payload) THEN json_extract(payload,'$.source_id') END) VIRTUAL",
        )
        .map_err(sql)?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS agent_tasks_state ON agent_tasks(state);
         CREATE INDEX IF NOT EXISTS agent_tasks_cancelled_pending ON agent_tasks(task_id)
             WHERE state='cancelled' AND terminal_outcome_recorded=0;
         CREATE INDEX IF NOT EXISTS agent_tasks_done_pending ON agent_tasks(room_id,agent_id,task_id)
             WHERE state='done' AND terminal_outcome_recorded=0;
         CREATE INDEX IF NOT EXISTS agent_tasks_unfinished ON agent_tasks(room_id,agent_id)
             WHERE state IS NULL OR state NOT IN ('done','cancelled');
         CREATE INDEX IF NOT EXISTS agent_tasks_live ON agent_tasks(room_id,agent_id,state);
         CREATE INDEX IF NOT EXISTS agent_tasks_visible ON agent_tasks(room_id,state);
         CREATE INDEX IF NOT EXISTS agent_tasks_pending_prompt ON agent_tasks(pending_prompt_id);
         CREATE INDEX IF NOT EXISTS agent_tasks_obligated ON agent_tasks(room_id,obligated,state);
         CREATE INDEX IF NOT EXISTS agent_tasks_obligated_any ON agent_tasks(obligated);
         CREATE INDEX IF NOT EXISTS agent_tasks_owes_resolution ON agent_tasks(task_id)
             WHERE owes_resolution=1;
         CREATE INDEX IF NOT EXISTS agent_registrations_task ON agent_registrations(task_id);
         CREATE INDEX IF NOT EXISTS agent_registrations_source ON agent_registrations(source_id);
         CREATE INDEX IF NOT EXISTS agent_delegation_messages_task ON agent_delegation_messages(task_id);",
    )
    .map_err(sql)
}
fn tasks(tx: &Transaction<'_>) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(tx, "1", [])
}
/// Waiting tasks, and unreadable ones so they are quarantined as before.
fn waiting_tasks(tx: &Transaction<'_>) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(tx, "state='waiting' OR state IS NULL", [])
}
/// An agent's unfinished tasks, and unreadable ones so they are quarantined.
fn live_tasks(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(
        tx,
        "room_id=?1 AND agent_id=?2 AND (state IN ('working','waiting','blocked') OR state IS NULL)",
        params![room, agent],
    )
}
/// The room's tasks a terminal outcome of `source` can change, in ledger order: those
/// registered on it, those holding obligations, and unreadable ones so they are quarantined.
/// Plain turns stay in the ledger, so the outcome of every turn would otherwise read them all.
/// A peer follows across the rooms of its owner, so its registration is found in any room.
const SOURCE_TASKS: &str = "rowid IN (\
    SELECT t.rowid FROM agent_registrations r CROSS JOIN agent_tasks t ON t.task_id=r.task_id \
    WHERE ((r.source_id=?2 OR r.source_id IS NULL) AND t.room_id=?1) \
    OR (r.source_id=?2 AND json_extract(r.payload,'$.peer')=1) \
    UNION SELECT rowid FROM agent_tasks WHERE room_id=?1 AND obligated=1 AND state IS NOT 'done' \
    UNION SELECT rowid FROM agent_tasks INDEXED BY agent_tasks_done_pending \
     WHERE state='done' AND terminal_outcome_recorded=0 AND room_id=?1 AND obligated=1 \
    UNION SELECT rowid FROM agent_tasks WHERE state IS NULL AND +room_id=?1)";
fn source_tasks(
    tx: &Transaction<'_>,
    room: &str,
    source: &str,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(tx, SOURCE_TASKS, params![room, source])
}
/// An agent's tasks that hold obligations, in every room, in ledger order: a delegate spawned
/// into another room keeps its parent there.
fn obligated_agent_tasks(
    tx: &Transaction<'_>,
    agent: &str,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(tx, "obligated=1 AND agent_id=?1", params![agent])
}
/// A room's tasks (one agent's when given), in ledger order.
fn room_tasks(
    tx: &Transaction<'_>,
    room: &str,
    agent: Option<&str>,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(
        tx,
        "room_id=?1 AND (?2 IS NULL OR agent_id=?2)",
        params![room, agent],
    )
}
/// An agent's live tasks that hold a pending continuation. A Blocked task's
/// `pending_prompt_id` is stale debris from an interrupted attempt, not a live continuation.
fn continuing_tasks(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    tasks_where(
        tx,
        "room_id=?1 AND agent_id=?2 AND pending_prompt_id IS NOT NULL AND state IN ('working','waiting')",
        params![room, agent],
    )
}
/// The task that holds `prompt` as its pending continuation.
fn pending_continuation(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
) -> Result<Option<AgentTaskExecution>, DaemonError> {
    Ok(tasks_where(
        tx,
        "pending_prompt_id=?1 AND room_id=?2 AND agent_id=?3",
        params![prompt, room, agent],
    )?
    .into_iter()
    .next())
}
fn tasks_where(
    tx: &Transaction<'_>,
    filter: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<AgentTaskExecution>, DaemonError> {
    let mut q = tx
        .prepare(&format!(
            "SELECT task_id,room_id,agent_id,prompt_id,payload FROM agent_tasks WHERE {filter} ORDER BY rowid"
        ))
        .map_err(sql)?;
    let rows = q
        .query_map(values, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(q);
    let mut result = vec![];
    for (id, room, agent, prompt, payload) in rows {
        match decode_task(&id, &room, &agent, &prompt, &payload) {
            Ok(t) => result.push(t),
            Err(_) => {
                quarantine::retain(tx, "task", &id, &payload)?;
                let t = quarantine::task(id, room, agent, prompt);
                // The original bytes are already retained. Decoding them again
                // would roll back quarantine and fail the unrelated operation.
                write_task(tx, &t, None)?;
                crate::logging::warn_with_fields(
                    "daemon.agent_task",
                    "quarantined unreadable task row",
                    serde_json::json!({"table": "agent_tasks", "task_id": t.task_id}),
                );
                result.push(t);
            }
        }
    }
    Ok(result)
}

fn registrations(tx: &Connection, task: &str) -> Result<Vec<Registration>, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    REGISTRATION_LOADS.with(|n| n.set(n.get() + 1));
    let mut q = tx
        .prepare("SELECT id,payload FROM agent_registrations WHERE task_id=?1")
        .map_err(sql)?;
    let rows = q
        .query_map([task], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(sql)?;
    rows.map(|row| {
        let (id, payload) = row.map_err(sql)?;
        let registration: Registration = decode(&payload)?;
        if registration.id != id
            || registration.task_id != task
            || registration.source_id.is_empty()
        {
            return Err(error(
                "source registration identity corrupt; quarantine required",
            ));
        }
        Ok(registration)
    })
    .collect()
}
fn current_prompt(task: &AgentTaskExecution, prompt: &str) -> Result<(), DaemonError> {
    if goals::is_check(task, prompt)
        && completion::evaluation(task).is_some_and(|e| e.result.is_none())
    {
        return Err(error("completion_check cannot mutate work or authority"));
    }
    if task.prompt_id != prompt {
        return Err(error(
            "origin_prompt_id is not this running turn's. Retry with the work_id and origin_prompt_id from this turn's <chariox-work-context>; never reuse ids from an earlier turn",
        ));
    }
    Ok(())
}
fn current(task: &AgentTaskExecution, prompt: &str) -> Result<(), DaemonError> {
    current_prompt(task, prompt)?;
    if task.state == ExecutionState::Blocked
        && task.owner_action == Some(TaskOwnerAction::Question)
        && task.pending_prompt_id.is_none()
    {
        return Err(error(
            "this task is blocked on its question to the owner, so this turn cannot wait on or change other work. End the turn: the owner's answer continues the task",
        ));
    }
    if task.state != ExecutionState::Working || task.pending_prompt_id.is_some() {
        return Err(error(
            "this turn can no longer change its work: it is waiting, finished or already ending. End the turn without more tools",
        ));
    }
    Ok(())
}
/// The task a turn belonged to when a resume or goal-edit continuation has since moved it on.
fn continued_past(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
) -> Result<Option<AgentTaskExecution>, DaemonError> {
    let task_id = goals::task_id_from_follow_up_prompt(prompt).unwrap_or(prompt);
    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT prompt_id,payload FROM agent_tasks WHERE task_id=?1 AND room_id=?2 AND agent_id=?3",
            params![task_id, room, agent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sql)?;
    let Some((current, payload)) = row else {
        return Ok(None);
    };
    let task = decode_task(task_id, room, agent, &current, &payload)?;
    let is_continuation = |id: &str| {
        goals::is_owner_resume_prompt_id(id) || goals::is_goal_continuation_prompt_id(id)
    };
    let moved_on = (task.prompt_id != prompt && is_continuation(&task.prompt_id))
        || task
            .pending_prompt_id
            .as_deref()
            .is_some_and(|next| next != prompt && is_continuation(next));
    Ok(moved_on.then_some(task))
}
fn new_admitted_task(
    tx: &Transaction<'_>,
    room: String,
    agent: String,
    prompt: String,
    run: Option<String>,
    now: u64,
) -> Result<AgentTaskExecution, DaemonError> {
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_tasks WHERE task_id=?1)",
            [&prompt],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if exists {
        return Err(error("superseded turn or conflicting task identity"));
    }
    Ok(new_task(room, agent, prompt, run, now))
}
fn new_task(
    room: String,
    agent: String,
    prompt: String,
    run: Option<String>,
    now: u64,
) -> AgentTaskExecution {
    AgentTaskExecution {
        goal: None,
        task_id: prompt.clone(),
        room_id: room,
        owner_user_id: String::new(),
        agent_id: agent,
        prompt_id: prompt,
        provider_run_id: run,
        revision: 1,
        blocked_revision: 0,
        state: ExecutionState::Working,
        reason: String::new(),
        owner_action: None,
        question_reply: None,
        unblock: None,
        obligations: vec![],
        wait: None,
        last_progress_at_ms: now,
        correction_used: false,
        pending_prompt_id: None,
        for_a_guest: false,
    }
}
/// The source of a task's publication claim (`ClaimTaskPublication`).
fn publication_source(task: &str) -> String {
    format!("task-published:{task}")
}
fn event(tx: &Transaction<'_>, mut e: InboxEvent) -> Result<InboxEvent, DaemonError> {
    crate::secret_redaction::redact_json_secrets(&mut e.payload);
    let recipient = outside::Recipient::SessionAgent {
        session_id: e.room_id.clone(),
        agent_id: e.agent_id.clone(),
    };
    let (room, agent) = recipient.address();
    let previous:Option<String>=tx.query_row("SELECT payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4",params![room,agent,e.source_id,e.occurrence_id],|r|r.get(0)).optional().map_err(sql)?;
    if let Some(previous) = previous {
        let mut p: InboxEvent = decode(&previous)?;
        if matches!(
            e.kind.as_str(),
            "source_completed" | "source_lost" | "peer_event"
        ) && p.kind == e.kind
        {
            // A creator can hear its peer's end through a plain follow before or after its spawn's
            // follow does: its one receipt carries the answer whichever arrived first.
            let stored = p.payload.get("public_answer");
            let incoming = e.payload.get("public_answer");
            let is_excerpt = |short: Option<&serde_json::Value>,
                              full: Option<&serde_json::Value>| {
                short.is_none() || full.and_then(peer_follows::follower_answer).as_ref() == short
            };
            let different = e.kind == "peer_event" && stored != incoming;
            let upgrade = different && is_excerpt(stored, incoming);
            let answered = upgrade || (different && is_excerpt(incoming, stored));
            let mut left = p.payload.clone();
            let mut right = e.payload.clone();
            if let (Some(left), Some(right)) = (left.as_object_mut(), right.as_object_mut()) {
                left.remove("task_id");
                left.remove("task_ids");
                right.remove("task_id");
                right.remove("task_ids");
                if answered {
                    left.remove("public_answer");
                    right.remove("public_answer");
                }
            }
            if left == right {
                if upgrade {
                    p.payload["public_answer"] = e.payload["public_answer"].clone();
                }
                let mut ids = std::collections::BTreeSet::new();
                for value in [&p.payload, &e.payload] {
                    if let Some(id) = value["task_id"].as_str() {
                        ids.insert(id.to_owned());
                    }
                    if let Some(existing) = value["task_ids"].as_array() {
                        for id in existing.iter().filter_map(|v| v.as_str()) {
                            ids.insert(id.to_owned());
                        }
                    }
                }
                p.payload["task_ids"] = serde_json::json!(ids);
                save_event(tx, &p)?;
                return Ok(p);
            }
        }
        // A holder's `child_decision` notice is the card as it is now. Recovery reopens a card
        // with the asking agent's current name, so the same holder tenure's notice takes the
        // reopened card's words and keeps its sequence and delivery state.
        if e.kind == "child_decision" && p.kind == e.kind && p.payload != e.payload {
            p.payload = e.payload;
            save_event(tx, &p)?;
            return Ok(p);
        }
        if p.payload != e.payload
            || p.kind != e.kind
            || p.urgent != e.urgent
            || p.reply_requested != e.reply_requested
        {
            return Err(error("occurrence conflict"));
        }
        return Ok(p);
    }
    if e.kind == "message" {
        deadlines::ensure_before_deadline(tx, room, agent)?;
    }
    let job: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_wakes WHERE id=?1 AND room_id=?2 AND json_extract(payload,'$.kind')='job')", params![e.source_id, e.room_id], |row| row.get(0)).map_err(sql)?;
    let limit = if job || e.kind == "notification" {
        256 * 1024
    } else if replies::is_reply_outcome(&e.occurrence_id) {
        replies::OUTCOME_LIMIT
    } else {
        MESSAGE_LIMIT
    };
    let size = encode(&e.payload)?.len();
    if size > limit {
        // Refused, not cut: the sender reads that its message did not go out, and why.
        return Err(error(format!(
            "event payload limit: {size} of at most {limit} bytes; send a shorter text or attach a file"
        )));
    }
    let count: i64 = tx
        .query_row(
            &format!(
                "SELECT count(*) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 \
                 AND {OPEN_INBOX_PREDICATE} AND json_valid(payload) \
                 AND json_extract(payload,'$.kind')='message' \
                 AND json_extract(payload,'$.state') IN ('pending','submitting','uncertain','blocked')"
            ),
            params![e.room_id, e.agent_id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    // Only agent-origin messages consume this admission quota. Kernel outcomes
    // are deduped by source/occurrence and must commit even at recipient pressure.
    if e.kind == "message" && count >= 1024 {
        return Err(error("inbox full; unacknowledged events retained"));
    }
    // A child's end is told once, by its `child_finished`, and a run's end once to an agent that
    // follows the run, by its notification's prompt (row 599): a receipt of the same end arrives
    // handled.
    if receipt_folded(tx, &e)? || run_end_told(tx, &e)? {
        e.state = "handled".into();
    }
    tx.execute("INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,?2,?3,?4,'{}')",params![e.room_id,e.agent_id,e.source_id,e.occurrence_id]).map_err(sql)?;
    e.sequence = tx.last_insert_rowid() as u64;
    e.arrived_at_ms = Some(crate::session::unix_epoch_ms());
    save_event(tx, &e)?;
    if let Some(task) = e.occurrence_id.strip_prefix("child-finished-") {
        tx.execute("UPDATE agent_inbox SET payload=json_set(payload,'$.state','handled') WHERE room_id=?1 AND agent_id=?2 AND occurrence_id=?3 AND json_extract(payload,'$.kind') IN ('source_completed','source_lost') AND json_extract(payload,'$.state')='pending'", params![room, agent, format!("task-terminal-{task}")]).map_err(sql)?;
    }
    Ok(e)
}
/// The receipt `e` of a task's end whose `child_finished` the recipient has already handled, or
/// whose result its blocking call returned.
fn folded_into_handled_child_end(
    tx: &Transaction<'_>,
    e: &InboxEvent,
) -> Result<bool, DaemonError> {
    let Some(task) = e.occurrence_id.strip_prefix("task-terminal-") else {
        return Ok(false);
    };
    tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND occurrence_id=?3 AND json_extract(payload,'$.kind')='child_finished' AND json_extract(payload,'$.state')='handled') OR EXISTS(SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?4 AND occurrence_id=?2)", params![e.room_id, e.agent_id, format!("child-finished-{task}"), format!("worker-result-returned:{task}")], |r| r.get(0)).map_err(sql)
}
/// Prefix of the occurrence id of a workflow run's end: `<prefix><run id>-<completed at ms>`.
pub const RUN_END_OCCURRENCE: &str = "source-terminal-";
/// The receipt `e` of a workflow run's end, for a recipient whose notification of that run was
/// admitted as its prompt or steered into its turn: that admission is what wakes it.
fn run_end_told(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    if !matches!(e.kind.as_str(), "source_completed" | "source_lost") {
        return Ok(false);
    }
    let Some((run, _)) = e
        .occurrence_id
        .strip_prefix(RUN_END_OCCURRENCE)
        .and_then(|rest| rest.rsplit_once('-'))
    else {
        return Ok(false);
    };
    crate::durable_state::workflow_notifications::run_end_wake::notification_admitted(
        tx,
        &e.room_id,
        &e.agent_id,
        run,
    )
    .map_err(sql)
}
/// The receipt `e` of a task's end, for a recipient that already has that task's `child_finished`.
fn receipt_folded(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    let Some(task) = e.occurrence_id.strip_prefix("task-terminal-") else {
        return Ok(false);
    };
    if !matches!(e.kind.as_str(), "source_completed" | "source_lost") {
        return Ok(false);
    }
    // A blocking call that returned the worker's result told that end too.
    tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND occurrence_id=?3 AND json_extract(payload,'$.kind')='child_finished') OR EXISTS(SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?4 AND occurrence_id=?2)", params![e.room_id, e.agent_id, format!("child-finished-{task}"), format!("worker-result-returned:{task}")], |r| r.get(0)).map_err(sql)
}
// Retain occurrence identity for replay dedup; age the delivered message window.
// Source outcomes and unresolved reply links keep their handling authority.
fn age_delivered_events(tx: &Transaction<'_>, room: &str, agent: &str) -> Result<(), DaemonError> {
    tx.execute(
        "UPDATE agent_inbox SET payload=json_set(payload,'$.state','expired') \
         WHERE sequence IN (SELECT sequence FROM agent_inbox \
         WHERE room_id=?1 AND agent_id=?2 AND json_valid(payload) \
         AND json_extract(payload,'$.kind')='message' \
         AND json_extract(payload,'$.state') IN ('accepted','acknowledged') \
         AND NOT EXISTS(SELECT 1 FROM agent_reply_turns l WHERE l.sequence=agent_inbox.sequence) \
         ORDER BY sequence DESC LIMIT -1 OFFSET 256)",
        params![room, agent],
    )
    .map_err(sql)?;
    Ok(())
}
fn correlated_work_ids(e: &InboxEvent) -> Vec<&str> {
    if e.kind == "message" {
        return Vec::new();
    }
    let mut ids = Vec::new();
    if let Some(id) = e.payload["task_id"].as_str() {
        ids.push(id);
    }
    if let Some(list) = e.payload["task_ids"].as_array() {
        for id in list.iter().filter_map(|v| v.as_str()) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}
fn save_event(tx: &Transaction<'_>, e: &InboxEvent) -> Result<(), DaemonError> {
    let seq = sql_integer(e.sequence)?;
    tx.execute(
        "UPDATE agent_inbox SET payload=?2 WHERE sequence=?1",
        params![seq, encode(e)?],
    )
    .map_err(sql)?;
    if !e.room_id.is_empty() {
        for work_id in correlated_work_ids(e) {
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO agent_inbox_work_ordinals(room_id,agent_id,work_id,sequence,ordinal) \
                     VALUES(?1,?2,?3,?4,COALESCE((SELECT ordinal FROM agent_inbox_work_ordinals \
                     WHERE room_id=?1 AND agent_id=?2 AND work_id=?3 AND sequence<?4 ORDER BY sequence DESC LIMIT 1),0)+1)",
                    params![e.room_id, e.agent_id, work_id, seq],
                )
                .map_err(sql)?;
            if inserted > 0 {
                tx.execute(
                    "UPDATE agent_inbox_work_ordinals SET ordinal=ordinal+1 \
                     WHERE room_id=?1 AND agent_id=?2 AND work_id=?3 AND sequence>?4",
                    params![e.room_id, e.agent_id, work_id, seq],
                )
                .map_err(sql)?;
            }
        }
        if e.state == "acknowledged" && delivery::is_timer_event_in(tx, e)? {
            tx.execute(
                "INSERT OR IGNORE INTO agent_inbox_plain_acked_timers(room_id,agent_id,sequence) VALUES(?1,?2,?3)",
                params![e.room_id, e.agent_id, seq],
            )
            .map_err(sql)?;
        } else {
            tx.execute(
                "DELETE FROM agent_inbox_plain_acked_timers WHERE room_id=?1 AND agent_id=?2 AND sequence=?3",
                params![e.room_id, e.agent_id, seq],
            )
            .map_err(sql)?;
        }
    }
    if e.kind == "message" && matches!(e.state.as_str(), "accepted" | "acknowledged") {
        age_delivered_events(tx, &e.room_id, &e.agent_id)?;
    }
    if !matches!(e.state.as_str(), "pending" | "submitting") {
        tx.execute("DELETE FROM agent_inbox_refusals WHERE sequence=?1", [seq])
            .map_err(sql)?;
        start_failures::clear(tx, e.sequence)?;
    }
    Ok(())
}
fn decode_inbox(
    seq: i64,
    room: &str,
    agent: &str,
    source: &str,
    id: &str,
    payload: &str,
) -> Result<InboxEvent, DaemonError> {
    let e: InboxEvent = decode(payload)?;
    if sql_integer(e.sequence)? != seq
        || e.room_id != room
        || e.agent_id != agent
        || e.source_id != source
        || e.occurrence_id != id
        || !matches!(
            e.state.as_str(),
            "pending"
                | "submitting"
                | "uncertain"
                | "blocked"
                | "accepted"
                | "acknowledged"
                | "handled"
                | "expired"
                | "failed"
        )
    {
        return Err(error("inbox identity/state corrupt; quarantine required"));
    }
    Ok(e)
}
fn get_event(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    seq: u64,
) -> Result<InboxEvent, DaemonError> {
    let (source,id,payload):(String,String,String)=tx.query_row("SELECT source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3",params![room,agent,sql_integer(seq)?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(sql)?;
    decode_inbox(sql_integer(seq)?, room, agent, &source, &id, &payload)
}
/// Owner cancellations and ended access are passive. Both wait for the next
/// ordinary turn and must never start one or hold up an unrelated wake.
const WAKE_KIND: &str =
    "COALESCE(json_extract(payload,'$.kind'),'') NOT IN ('work_cancelled','access_ended')";

/// SQL predicate: a message that waits for its recipient's next turn. It never starts a turn
/// and never stands in front of the wakes behind it.
const QUEUED_MESSAGE: &str = "json_extract(payload,'$.kind')='message' AND json_extract(payload,'$.state')='pending' AND COALESCE(json_extract(payload,'$.urgent'),0)=0";

/// SQL predicate: the event is a kernel-correlated wake of task `?3`.
pub const WORK_CORRELATED: &str = "(json_extract(payload,'$.kind')<>'message' AND (json_extract(payload,'$.payload.task_id')=?3 OR EXISTS(SELECT 1 FROM json_each(json_extract(payload,'$.payload.task_ids')) WHERE value=?3)))";

/// Rows one inbox read returns at most.
pub const INBOX_PAGE: usize = 128;

/// Events whose outcome the agent already settled are not read again.
pub fn is_open(event: &InboxEvent) -> bool {
    !matches!(
        event.state.as_str(),
        "acknowledged" | "handled" | "expired" | "failed"
    )
}

/// A decision an agent must answer or pass before its event can be acknowledged. Answering or
/// passing it closes the event, so a closed one needs nothing more.
pub fn needs_answer(event: &InboxEvent) -> bool {
    event.kind == "child_decision" && is_open(event)
}

pub fn work_correlated(event: &InboxEvent, work: &str) -> bool {
    event.kind != "message"
        && (event.payload["task_id"].as_str() == Some(work)
            || event.payload["task_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(work))))
}

pub fn occurrence(
    room: &str,
    agent: &str,
    source: &str,
    id: &str,
    kind: &str,
    payload: serde_json::Value,
) -> InboxEvent {
    InboxEvent {
        sequence: 0,
        room_id: room.into(),
        agent_id: agent.into(),
        source_id: source.into(),
        occurrence_id: id.into(),
        kind: kind.into(),
        payload,
        urgent: false,
        reply_requested: false,
        state: "pending".into(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: None,
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    }
}

/// MP-08/MP-09/MP-10/MP-11: receipt for one delivery attempt. `None` means
/// the submission failed before any provider I/O.
pub fn delivery_receipt_state(
    submitted: Option<&Result<bool, DaemonError>>,
    structured: bool,
) -> &'static str {
    match submitted {
        Some(Ok(true)) if structured => "submitting",
        // A non-structured adapter write is its only acceptance receipt.
        Some(Ok(true)) => "accepted",
        Some(Ok(false) | Err(DaemonError::ProviderPromptSteerRejected { .. })) | None => "rejected",
        Some(Err(error)) if crate::provider::failed_to_start_before_prompt(error) => "rejected",
        Some(Err(_)) => "uncertain",
    }
}

/// MP-08/MP-10/MP-11 G02: classify against the durable provider-I/O fence.
pub fn delivery_attempt_receipt_state(
    bound_to_provider_io: bool,
    result: &Result<bool, DaemonError>,
    structured: bool,
) -> &'static str {
    if matches!(result, Err(DaemonError::OpenCodeSteerConflict)) {
        return "failed";
    }
    let refused_before_sending = result.as_ref().err().is_some_and(|error| {
        !bound_to_provider_io || crate::provider::failed_to_start_before_prompt(error)
    });
    if refused_before_sending {
        "rejected"
    } else {
        delivery_receipt_state(Some(result), structured)
    }
}

/// MP-08/MP-09/MP-10/MP-11: a Working task whose prompt is neither active
/// nor queued blocks after the delivery timeout. A matching completion intent
/// retains its own bounded admission window, independent of the work turn's age.
pub fn lacks_live_executor(
    task: &AgentTaskExecution,
    now: u64,
    active: bool,
    queued: bool,
) -> bool {
    let awaiting_completion = completion::evaluation(task).is_some_and(|check| {
        check.result.is_none()
            && check.prompt_id == task.pending_prompt_id.as_deref().unwrap_or(&task.prompt_id)
            && check.started_at_ms <= now
            && (check.paused_at_ms.is_some() || now < check.deadline_ms)
    });
    task.state == ExecutionState::Working
        && now.saturating_sub(task.last_progress_at_ms) >= DELIVERY_TIMEOUT_MS
        && !active
        && !queued
        && !awaiting_completion
}

/// A plain turn has no goal, obligation, wait or owed reply: the ledger only
/// records it, and it is never corrected, held to a wait or blocked.
pub fn is_plain(tx: &Transaction<'_>, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
    if task.goal.is_some() || !task.obligations.is_empty() || task.wait.is_some() {
        return Ok(false);
    }
    let owes_reply: bool = tx
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM agent_reply_turns l
                 JOIN agent_inbox i ON i.sequence=l.sequence
                 WHERE l.task_id=?1
                   AND i.room_id=?2
                   AND l.started_by_request=1
                   AND NOT EXISTS(
                       SELECT 1 FROM agent_source_occurrences o
                       WHERE o.room_id=i.room_id
                         AND o.source_id='agent-event-' || i.agent_id || '-' || i.sequence
                   )
             ) OR EXISTS(
                 SELECT 1 FROM agent_inbox i
                 WHERE i.room_id=?2
                   AND i.agent_id=?3
                   AND json_valid(i.payload)
                   AND json_extract(i.payload,'$.reply_requested')=1
                   AND 'agent-event-' || i.agent_id || '-' || i.sequence = ?1
                   AND NOT EXISTS(
                       SELECT 1 FROM agent_reply_turns l
                       WHERE l.sequence=i.sequence
                   )
                   AND NOT EXISTS(
                       SELECT 1 FROM agent_source_occurrences o
                       WHERE o.room_id=i.room_id
                         AND o.source_id='agent-event-' || i.agent_id || '-' || i.sequence
                   )
             )",
            params![task.task_id, task.room_id, task.agent_id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    Ok(!owes_reply)
}

/// MP-08/MP-09/MP-10/MP-11: a failed or vanished provider turn ends a Working task
/// (plain: cancelled; with ledger work: blocked for the owner); a blocked or
/// waiting task keeps its disposition while its turn still ends, and a terminal
/// task is left alone.
pub fn end_failed_turn(
    store: &DurableKernelStateStore,
    task: &AgentTaskExecution,
    reason: String,
) -> Result<Option<AgentTaskExecution>, DaemonError> {
    end_failed_prompt_turn(store, task, &task.prompt_id, reason)
}

pub fn end_failed_prompt_turn(
    store: &DurableKernelStateStore,
    task: &AgentTaskExecution,
    prompt_id: &str,
    reason: String,
) -> Result<Option<AgentTaskExecution>, DaemonError> {
    if !matches!(
        task.state,
        ExecutionState::Working | ExecutionState::Blocked | ExecutionState::Waiting
    ) {
        return Ok(None);
    }
    let Outcome::Task(ended) = store.agent_lifecycle(Operation::EndFailedTurn {
        task: task.task_id.clone(),
        prompt: prompt_id.to_owned(),
        reason,
    })?
    else {
        unreachable!()
    };
    Ok((task.state == ExecutionState::Working).then_some(ended))
}

/// MP-08/MP-09/MP-10/MP-11: client-visible text for an exact delivery receipt.
pub fn receipt_notice(event: &InboxEvent) -> String {
    let n = event.sequence;
    match event.state.as_str() {
        "accepted" if event.target_prompt_id.is_some() => {
            format!("Agent inbox: event {n} accepted into the running turn")
        }
        "accepted" => format!("Agent inbox: event {n} accepted as a new turn"),
        "pending" => format!("Agent inbox: event {n} not accepted now; retained for the next turn"),
        state => format!("Agent inbox: event {n} delivery {state}; reconcile before any retry"),
    }
}

pub fn opencode_steer_conflict_notice(sequence: u64) -> String {
    format!(
        "Agent inbox: event {sequence} delivery failed: {}",
        DaemonError::OpenCodeSteerConflict
    )
}

/// MP-08/MP-10/MP-11: both existing provider reapers settle the exact inbox intent.
/// An enqueue ACK or a changed/ended run cannot substitute for this receipt.
pub struct EventSubmitReceipt {
    /// The event steered an existing turn; the normal prompt settlement is skipped.
    pub steered: bool,
    /// Superseded run/epoch: discard this result before normal prompt settlement.
    pub stale: bool,
    /// Client-visible receipt, present only when this job recorded it.
    pub notice: Option<String>,
    /// Classification of `notice` (`internal` for routine acceptance/pending receipts, `error` for steer conflict).
    pub notice_kind: Option<crate::history::RuntimeNoticeKind>,
    /// The event, when the provider refused it and it is pending again.
    pub refused: Option<InboxEvent>,
}

pub fn finish_provider_event_submit(
    store: &DurableKernelStateStore,
    epoch: u64,
    finished: &crate::provider::FinishedProviderPromptSubmitJob,
) -> Result<Option<EventSubmitReceipt>, DaemonError> {
    let Some(event) = store.agent_event_for_prompt(
        &finished.session_id,
        &finished.agent_id,
        &finished.prompt_id,
    )?
    else {
        return Ok(None);
    };
    if event.provider_run_id.as_deref() != Some(&finished.provider_run_id)
        || event.submit_epoch != Some(epoch)
    {
        return Ok(Some(EventSubmitReceipt {
            steered: event.target_prompt_id.is_some(),
            stale: true,
            notice: None,
            notice_kind: None,
            refused: None,
        }));
    }
    let steered = event.target_prompt_id.is_some();
    if !matches!(event.state.as_str(), "submitting" | "uncertain" | "blocked") {
        return Ok(Some(EventSubmitReceipt {
            steered,
            stale: false,
            notice: None,
            notice_kind: None,
            refused: None,
        }));
    }
    let state = match &finished.result {
        Ok(_) => "accepted",
        Err(DaemonError::OpenCodeSteerConflict) => "failed",
        Err(DaemonError::ProviderPromptSteerRejected { .. }) => "rejected",
        Err(error) if crate::provider::failed_to_start_before_prompt(error) => "rejected",
        Err(_) => "uncertain",
    };
    match store.agent_lifecycle(Operation::Receipt {
        room: finished.session_id.clone(),
        agent: finished.agent_id.clone(),
        sequence: event.sequence,
        state: state.into(),
        now: crate::session::unix_epoch_ms(),
    })? {
        Outcome::Event(settled) => {
            let retired_refusal = settled.state == "expired" && state == "rejected";
            let refused = settled.state == "pending" || retired_refusal;
            let notice_kind =
                (!retired_refusal).then_some(crate::history::RuntimeNoticeKind::Internal);
            Ok(Some(EventSubmitReceipt {
                steered,
                stale: false,
                notice: (!retired_refusal).then(|| {
                    if state == "failed" {
                        opencode_steer_conflict_notice(settled.sequence)
                    } else {
                        receipt_notice(&settled)
                    }
                }),
                notice_kind,
                refused: refused.then_some(settled),
            }))
        }
        _ => Err(error("receipt outcome mismatch")),
    }
}

pub struct PendingLifecycleOutcome(mpsc::Receiver<Result<Outcome, DaemonError>>);
impl PendingLifecycleOutcome {
    pub fn try_result(&self) -> Option<Result<(), DaemonError>> {
        match self.0.try_recv() {
            Ok(result) => Some(result.map(|_| ())),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(error("writer response lost; intent uncertain")))
            }
        }
    }

    pub fn wait(self) -> Result<Outcome, DaemonError> {
        crate::durable_state::await_writer_response(self.0)
            .map_err(|_| error("writer response lost; intent uncertain"))?
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! { static UNFINISHED_TASK_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) }; }

#[cfg(any(test, feature = "test-support"))]
thread_local! { static TASK_QUERY_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) }; }

#[cfg(any(test, feature = "test-support"))]
static AGENT_TASK_WORK_VM_STEPS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(any(test, feature = "test-support"))]
static AGENT_TASK_WORK_LARGEST_QUERY: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(any(test, feature = "test-support"))]
static AGENT_TASK_WORK_DECODED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(any(test, feature = "test-support"))]
fn record_agent_task_vm_steps(steps: i32) {
    if steps > 0 {
        AGENT_TASK_WORK_VM_STEPS.fetch_add(steps as u64, std::sync::atomic::Ordering::Relaxed);
        AGENT_TASK_WORK_LARGEST_QUERY.fetch_max(steps as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl DurableKernelStateStore {
    pub fn last_task_query_steps_for_test() -> i32 {
        TASK_QUERY_STEPS.with(std::cell::Cell::get)
    }

    /// SQLite VM steps of all task queries since the last call, those of the largest single
    /// query, and the tasks decoded.
    pub fn take_agent_task_work_for_test() -> (u64, u64, u64) {
        (
            AGENT_TASK_WORK_VM_STEPS.swap(0, std::sync::atomic::Ordering::SeqCst),
            AGENT_TASK_WORK_LARGEST_QUERY.swap(0, std::sync::atomic::Ordering::SeqCst),
            AGENT_TASK_WORK_DECODED.swap(0, std::sync::atomic::Ordering::SeqCst),
        )
    }
}

#[cfg(test)]
mod room_inbox_snapshot_tests {
    use super::*;
    use crate::test_support::TestWorktree;

    #[test]
    fn row2448_second_look_owner_stopped_agent_stays_excluded_past_32_room_turns() {
        let root = TestWorktree::new("r2448-owner-stopped-32-cap");
        let store = DurableKernelStateStore::open(root.path().join("state.db")).unwrap();
        let room = "room-busy";
        let stopped_agent = "worker-stopped";
        let other_agent = "worker-active";

        // 1. Stop `stopped_agent` by owner and send an urgent message that stays pending.
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room.into(),
                agent: stopped_agent.into(),
                prompt: "p-stop".into(),
                run: Some("run-stop".into()),
                now: 100,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::NoteTurnCancel {
                task: "p-stop".into(),
                initiator: CancelInitiator::Owner,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: room.into(),
                agent: stopped_agent.into(),
                prompt: "p-stop".into(),
                run: "run-stop".into(),
                has_answer: false,
                cancelled: true,
                now: 101,
            })
            .unwrap();
        let mut urgent = occurrence(
            room,
            stopped_agent,
            "peer-agent",
            "urgent-held-1",
            "message",
            serde_json::json!({
                "message": "ping",
                "sender_agent_id": "peer-agent",
            }),
        );
        urgent.urgent = true;
        store.agent_lifecycle(Operation::Occur(urgent)).unwrap();

        // 2. Complete 35 newer turns by another agent in the same Room so `visible_agent_tasks`
        //    (capped at 32 finished tasks) evicts `stopped_agent`'s cancelled task.
        for i in 0..35u64 {
            let prompt = format!("p-other-{i}");
            let run = format!("run-other-{i}");
            store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: room.into(),
                    agent: other_agent.into(),
                    prompt: prompt.clone(),
                    run: Some(run.clone()),
                    now: 200 + i * 2,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Settle {
                    room: room.into(),
                    agent: other_agent.into(),
                    prompt,
                    run,
                    has_answer: true,
                    cancelled: false,
                    now: 201 + i * 2,
                })
                .unwrap();
        }
        let visible = store.visible_agent_tasks(room, 32).unwrap();
        assert!(
            visible.iter().all(|t| t.agent_id != stopped_agent),
            "fixture must evict stopped_agent from the 32-task Room window"
        );

        // 3. `agent_room_inbox_snapshot` must still exclude `stopped_agent` from pending wakes
        // and submitting inbox deliveries.
        let snapshot = store.agent_room_inbox_snapshot(room, 1, 0).unwrap();
        assert!(
            !snapshot.agents_with_pending_wakes.contains(stopped_agent)
                && !snapshot.agents_with_submitting_inbox.contains(stopped_agent),
            "owner-stopped agent must stay excluded from inbox wake/submitting sets past 32 Room turns"
        );

        // 4. Once the owner prompts `stopped_agent` again (new task), a future urgent message counts.
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room.into(),
                agent: stopped_agent.into(),
                prompt: "p-resume".into(),
                run: Some("run-resume".into()),
                now: 1_000,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: room.into(),
                agent: stopped_agent.into(),
                prompt: "p-resume".into(),
                run: "run-resume".into(),
                has_answer: true,
                cancelled: false,
                now: 1_001,
            })
            .unwrap();
        let snapshot_after = store.agent_room_inbox_snapshot(room, 1, 0).unwrap();
        assert!(
            snapshot_after
                .agents_with_submitting_inbox
                .contains(stopped_agent),
            "once owner prompts the agent again, a fresh urgent message counts as turn-starting again"
        );
    }
}
