//! An ended Room keeps no open workflow run. The write that ends the Room stops what
//! still waited there; a late save of the Room's runs and every start of the kernel
//! hold the same, so also what an older kernel left is settled.
use super::workflow_runtime::{encode_workflow_run, write_workflow_runs};
use super::{app_event_maintenance, DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::session::{RuntimeSession, WorkflowRun};
use rusqlite::{params, OptionalExtension, Transaction};

const OPEN_RUNS: &str = "status NOT IN ('Completed','Failed','Stopped','Paused')";
/// Queued work the background pass would take up by itself.
const QUEUED_EVENTS: &str = "entity_kind='queued_prompt' AND json_extract(payload_json,'$.publication_invocation.transport') IN ('app_event','workflow_notification')";

impl DurableKernelStateStore {
    /// Returns how many ended Rooms had something left over.
    pub(crate) fn settle_ended_rooms(&self, owner: &str) -> Result<u64, DaemonError> {
        self.writer
            .execute(DurableWriteOperation::SettleEndedRooms {
                owner_id: owner.to_string(),
            })
    }

    /// Whether the store already holds this run's end because its Room ended:
    /// the Room is still ended, or it was reopened and the run says so.
    pub(crate) fn run_ended_with_its_room(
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

pub(super) fn settle_all_in(transaction: &Transaction<'_>, owner: &str) -> rusqlite::Result<u64> {
    let rooms = transaction
        .prepare(&format!(
            "SELECT session_id FROM retired_sessions ended WHERE owner_id=?1 AND (
               EXISTS(SELECT 1 FROM durable_workflow_runs run WHERE run.owner_id=ended.owner_id
                 AND run.session_id=ended.session_id AND {OPEN_RUNS})
               OR EXISTS(SELECT 1 FROM durable_workflow_hot_entities queued WHERE queued.owner_id=ended.owner_id
                 AND queued.session_id=ended.session_id AND {QUEUED_EVENTS}))"
        ))?
        .query_map([owner], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for room in &rooms {
        settle_in(transaction, owner, room)?;
    }
    Ok(rooms.len() as u64)
}

/// Does nothing for a Room that has not ended.
pub(super) fn settle_in(
    transaction: &Transaction<'_>,
    owner: &str,
    room: &str,
) -> rusqlite::Result<()> {
    let Some(ended) = transaction
        .prepare_cached("SELECT payload FROM retired_sessions WHERE owner_id=?1 AND session_id=?2")?
        .query_row(params![owner, room], |row| row.get::<_, String>(0))
        .optional()?
    else {
        return Ok(());
    };
    let open = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM durable_workflow_runs WHERE owner_id=?1 AND session_id=?2 AND {OPEN_RUNS}"
        ))?
        .query_map(params![owner, room], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stopped = Vec::new();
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
            stopped
                .push(encode_workflow_run(room, &run).map_err(|_| rusqlite::Error::InvalidQuery)?);
        }
    }
    app_event_maintenance::record_queue_removals_in(transaction, owner, room, &[], &stopped)?;
    transaction.execute(
        &format!(
            "DELETE FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2 AND {QUEUED_EVENTS}"
        ),
        params![owner, room],
    )?;
    write_workflow_runs(
        transaction,
        owner,
        crate::session::unix_epoch_ms(),
        &stopped,
        true,
    )?;
    // The Room's own record is what a reopened Room starts from.
    if let Ok(mut session) = serde_json::from_str::<RuntimeSession>(&ended) {
        if session.settle_workflow_work_of_ended_room() {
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
