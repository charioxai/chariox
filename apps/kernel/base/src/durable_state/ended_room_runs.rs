// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An ended Room keeps no open workflow run or waiting workflow prompt. The write that
//! ends the Room stops what still waited there; a late save of the Room's runs and every
//! start of the kernel hold the same, so also what an older kernel left is settled.
use super::workflow_runtime::{encode_workflow_run, write_workflow_runs};
use super::{app_event_maintenance, DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::session::{
    RuntimeSession, WorkflowQueuedPrompt, WorkflowQueuedPromptStatus, WorkflowRun,
};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::HashSet;

const OPEN_RUNS: &str = "status NOT IN ('Completed','Failed','Stopped','Paused')";
const QUEUED_PROMPTS: &str = "entity_kind='queued_prompt'";

impl DurableKernelStateStore {
    /// Returns how many ended Rooms had something left over.
    pub fn settle_ended_rooms(&self, owner: &str) -> Result<u64, DaemonError> {
        self.writer
            .execute(DurableWriteOperation::SettleEndedRooms {
                owner_id: owner.to_string(),
            })
    }

    /// Whether the store already holds this run's end because its Room ended:
    /// the Room is still ended, or it was reopened and the run says so.
    pub fn run_ended_with_its_room(
        &self,
        owner: &str,
        room: &str,
        run: &str,
    ) -> Result<bool, DaemonError> {
        let (ended, payload) = self
            .lock_connection("durable_state.run_ended_with_its_room")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_sessions WHERE owner_id=?1 AND session_id=?2),
                 (SELECT payload_json FROM durable_workflow_runs WHERE owner_id=?1 AND session_id=?2 AND run_id=?3)",
                params![owner, room, run],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.run_ended_with_its_room",
                message: error.to_string(),
            })?;
        Ok(ended
            || payload
                .and_then(|payload| serde_json::from_str::<WorkflowRun>(&payload).ok())
                .is_some_and(|run| run.was_stopped_with_ended_room()))
    }
}

pub fn settle_all_in(transaction: &Transaction<'_>, owner: &str) -> rusqlite::Result<u64> {
    let rooms = transaction
        .prepare(&format!(
            "SELECT session_id FROM retired_sessions ended WHERE owner_id=?1 AND (
               EXISTS(SELECT 1 FROM durable_workflow_runs run WHERE run.owner_id=ended.owner_id
                 AND run.session_id=ended.session_id AND {OPEN_RUNS})
               OR EXISTS(SELECT 1 FROM durable_workflow_hot_entities queued WHERE queued.owner_id=ended.owner_id
                 AND queued.session_id=ended.session_id AND {QUEUED_PROMPTS})
               OR COALESCE(json_array_length(json_extract(ended.payload,'$.workflow_queued_prompts')),0) > 0)"
        ))?
        .query_map([owner], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for room in &rooms {
        settle_in(transaction, owner, room)?;
    }
    Ok(rooms.len() as u64)
}

fn durable_run_exists(
    transaction: &Transaction<'_>,
    owner: &str,
    room: &str,
    run_id: &str,
    queue_item_id: Option<&str>,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS(
               SELECT 1 FROM durable_workflow_runs
               WHERE owner_id=?1 AND session_id=?2
                 AND (run_id=?3 OR (?4 IS NOT NULL AND json_extract(payload_json,'$.queue_item_id')=?4))
             )",
        )?
        .query_row(params![owner, room, run_id, queue_item_id], |row| {
            row.get::<_, bool>(0)
        })
}

struct StoppedRuns {
    encoded: Vec<super::DurableWorkflowRunWrite>,
    run_ids: HashSet<String>,
    queue_item_ids: HashSet<String>,
}

impl StoppedRuns {
    fn new() -> Self {
        Self {
            encoded: Vec::new(),
            run_ids: HashSet::new(),
            queue_item_ids: HashSet::new(),
        }
    }

    fn contains_prompt(&self, prompt: &WorkflowQueuedPrompt) -> bool {
        self.queue_item_ids.contains(prompt.id())
            || prompt
                .workflow_run_id()
                .is_some_and(|run_id| self.run_ids.contains(run_id))
    }

    fn push(&mut self, room: &str, run: &WorkflowRun) -> rusqlite::Result<()> {
        if self.run_ids.contains(run.id())
            || run
                .queue_item_id()
                .is_some_and(|queue_id| self.queue_item_ids.contains(queue_id))
        {
            return Ok(());
        }
        self.encoded
            .push(encode_workflow_run(room, run).map_err(|_| rusqlite::Error::InvalidQuery)?);
        self.run_ids.insert(run.id().to_string());
        if let Some(queue_id) = run.queue_item_id() {
            self.queue_item_ids.insert(queue_id.to_string());
        }
        Ok(())
    }
}

/// Does nothing for a Room that has not ended.
pub fn settle_in(transaction: &Transaction<'_>, owner: &str, room: &str) -> rusqlite::Result<()> {
    let Some(ended) = transaction
        .prepare_cached("SELECT payload FROM retired_sessions WHERE owner_id=?1 AND session_id=?2")?
        .query_row(params![owner, room], |row| row.get::<_, String>(0))
        .optional()?
    else {
        return Ok(());
    };
    let mut session = serde_json::from_str::<RuntimeSession>(&ended).ok();
    let mut session_changed = false;
    let open = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM durable_workflow_runs WHERE owner_id=?1 AND session_id=?2 AND {OPEN_RUNS}"
        ))?
        .query_map(params![owner, room], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stopped = StoppedRuns::new();
    for payload in open {
        // A record this kernel cannot read must not keep it from ending a Room or
        // from starting; an ended Room's runs are not taken up either way.
        let Ok(mut run) = serde_json::from_str::<WorkflowRun>(&payload) else {
            tracing::warn!(
                room,
                "an ended Room's workflow run cannot be read and stays as it is"
            );
            continue;
        };
        if run.stop_with_ended_room() {
            stopped.push(room, &run)?;
        }
    }
    let queued_rows = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2 AND {QUEUED_PROMPTS}"
        ))?
        .query_map(params![owner, room], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for payload in queued_rows {
        let Ok(prompt) = serde_json::from_str::<WorkflowQueuedPrompt>(&payload) else {
            tracing::warn!(
                room,
                "an ended Room's queued workflow prompt cannot be read and is dropped"
            );
            continue;
        };
        if prompt.is_notification()
            || !matches!(
                prompt.status(),
                WorkflowQueuedPromptStatus::Queued | WorkflowQueuedPromptStatus::Dispatching
            )
            || stopped.contains_prompt(&prompt)
        {
            continue;
        }
        if let Some(existing) = session
            .as_ref()
            .and_then(|session| session.workflow_run_for_queued_prompt(&prompt))
            .cloned()
        {
            if existing.was_stopped_with_ended_room()
                && !durable_run_exists(transaction, owner, room, existing.id(), Some(prompt.id()))?
            {
                stopped.push(room, &existing)?;
            }
            continue;
        }
        if durable_run_exists(
            transaction,
            owner,
            room,
            prompt.workflow_run_id().unwrap_or(""),
            Some(prompt.id()),
        )? {
            continue;
        }
        let settled = if let Some(session) = session.as_mut() {
            let created = session.stop_queued_prompt_with_ended_room(&prompt);
            session_changed |= created.is_some();
            created
        } else {
            Some(WorkflowRun::stopped_queued_with_ended_room(&prompt, None))
        };
        if let Some(run) = settled {
            stopped.push(room, &run)?;
        }
    }
    // The Room's own record is what a reopened Room starts from.
    if let Some(session) = session.as_mut() {
        let (changed, extra) = session.settle_workflow_work_of_ended_room_runs();
        session_changed |= changed;
        for run in &extra {
            if !durable_run_exists(transaction, owner, room, run.id(), run.queue_item_id())? {
                stopped.push(room, run)?;
            }
        }
    }
    app_event_maintenance::record_queue_removals_in(
        transaction,
        owner,
        room,
        &[],
        &stopped.encoded,
    )?;
    let preserved_queued: Vec<String> =
        super::startup_set_aside::current_writer_preserved_workflow_hot_entities(room)
            .into_iter()
            .filter_map(|(kind, id)| (kind == "queued_prompt").then_some(id))
            .collect();
    if preserved_queued.is_empty() {
        transaction.execute(
            &format!(
                "DELETE FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2 AND {QUEUED_PROMPTS}"
            ),
            params![owner, room],
        )?;
    } else {
        transaction.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS durable_ended_room_preserved_queued_prompts (
                entity_id TEXT PRIMARY KEY
             );
             DELETE FROM durable_ended_room_preserved_queued_prompts;",
        )?;
        {
            let mut stmt = transaction.prepare(
                "INSERT OR IGNORE INTO durable_ended_room_preserved_queued_prompts (entity_id) VALUES (?1)",
            )?;
            for entity_id in &preserved_queued {
                stmt.execute([entity_id])?;
            }
        }
        transaction.execute(
            &format!(
                "DELETE FROM durable_workflow_hot_entities
                 WHERE owner_id=?1 AND session_id=?2 AND {QUEUED_PROMPTS}
                   AND NOT EXISTS (
                     SELECT 1 FROM durable_ended_room_preserved_queued_prompts keep
                     WHERE keep.entity_id = durable_workflow_hot_entities.entity_id
                   )"
            ),
            params![owner, room],
        )?;
    }
    write_workflow_runs(
        transaction,
        owner,
        crate::session::unix_epoch_ms(),
        &stopped.encoded,
        true,
    )?;
    if session_changed {
        if let Some(session) = session {
            transaction.execute(
                "UPDATE retired_sessions SET payload=?3 WHERE owner_id=?1 AND session_id=?2",
                params![
                    owner,
                    room,
                    serde_json::to_string(&session.durable_runtime_snapshot())
                        .map_err(|_| rusqlite::Error::InvalidQuery)?
                ],
            )?;
        }
    }
    Ok(())
}
