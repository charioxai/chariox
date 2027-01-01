//! Row 1892: which earlier task's wait a registration came from. A newer wait of the same agent
//! takes an earlier task's timers and processes over and ends that task (rows 470 and 861) while
//! they still run; its parent hears what goes on, in which task, and later that it ended.
use super::*;

/// An ended task's work that goes on in the newer task that took over its wait.
pub struct WaitTakeover {
    /// The task that waits for the work now.
    pub task_id: String,
    /// The obligations of that task that came from the ended one and still run.
    pub obligation_ids: Vec<String>,
}

/// `moved` leaves the wait of `earlier`, which ends with it.
pub fn record(
    tx: &Transaction<'_>,
    earlier: &str,
    moved: &[Registration],
) -> Result<(), DaemonError> {
    for registration in moved {
        tx.execute(
            "INSERT OR IGNORE INTO agent_wait_takeovers VALUES(?1,?2)",
            params![earlier, registration.id],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// Whether `task` took over a part of the wait of `earlier` before, so that what it takes now comes
/// from that wait too.
pub fn began(tx: &Transaction<'_>, earlier: &str, task: &str) -> Result<bool, DaemonError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_wait_takeovers k
         JOIN agent_registrations r ON r.id=k.registration_id
         WHERE k.task_id=?1 AND r.task_id=?2)",
        params![earlier, task],
        |row| row.get(0),
    )
    .map_err(sql)
}

/// A turn has got `event`, the end of work that a newer wait took over: the notice of that turn's
/// task names the earlier task. The turn is the one the event was delivered to; `reader` took it
/// from the inbox only if it was delivered to none. The first task that got the end keeps it: a
/// later one that reads or acknowledges the event again does not tell it once more. An event
/// without the mark `after_turn` ended work whose task was still open: that task's own notice
/// names the earlier one, also if another turn reads the event.
pub fn end_got(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    reader: Option<&InboxReader>,
) -> Result<(), DaemonError> {
    if !event.is_source_outcome() {
        return Ok(());
    }
    let task = match event.target_prompt_id.as_ref().or(event.prompt_id.as_ref()) {
        // The turn a wake is about to start has no task yet; `agent_tasks_ended_in` finds that one
        // by the event's prompt, which is also the new task's id.
        Some(turn) => live_tasks(tx, &event.room_id, &event.agent_id)?
            .into_iter()
            .find(|task| *turn == task.prompt_id || Some(turn) == task.pending_prompt_id.as_ref())
            .map(|task| task.task_id),
        None => reader.map(|reader| reader.task.clone()),
    };
    let Some(task) = task else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO agent_wait_takeover_ends(registration_id,task_id)
         SELECT r.id,?2 FROM agent_inbox i JOIN agent_registrations r ON r.source_id=i.source_id
         WHERE i.sequence=?1 AND json_valid(i.payload)
         AND (json_extract(i.payload,'$.payload.task_id')=r.task_id
             OR EXISTS(SELECT 1 FROM json_each(json_extract(i.payload,'$.payload.task_ids')) WHERE value=r.task_id))
         AND json_extract(i.payload,'$.payload.after_turn')=1
         AND EXISTS(SELECT 1 FROM agent_wait_takeovers k WHERE k.registration_id=r.id)
         ON CONFLICT(registration_id) DO NOTHING",
        params![sql_integer(event.sequence)?, task],
    )
    .map_err(sql)?;
    Ok(())
}

impl DurableKernelStateStore {
    /// Where the work goes on that `earlier` waited for when a newer wait took it over; none once
    /// that work has ended.
    pub fn agent_wait_takeover(&self, earlier: &str) -> Result<Option<WaitTakeover>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.wait_takeover")?;
        let mut query = db
            .prepare_cached(
                "SELECT r.payload FROM agent_wait_takeovers k
                 JOIN agent_registrations r ON r.id=k.registration_id
                 WHERE k.task_id=?1 AND json_valid(r.payload)
                 AND json_extract(r.payload,'$.live')=1 ORDER BY r.rowid",
            )
            .map_err(sql)?;
        let rows = query
            .query_map([earlier], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        let mut takeover: Option<WaitTakeover> = None;
        for payload in rows {
            let registration: Registration = decode(&payload.map_err(sql)?)?;
            let going_on = takeover.get_or_insert_with(|| WaitTakeover {
                task_id: registration.task_id.clone(),
                obligation_ids: Vec::new(),
            });
            going_on.obligation_ids.extend(registration.obligation_id);
        }
        Ok(takeover)
    }

    /// The earlier tasks whose taken-over work has all ended and whose end `task` tells: it took
    /// their wait over, or one of its turns got the end of such work, because the task that took it
    /// over ended first.
    pub fn agent_tasks_ended_in(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Vec<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.tasks_ended_in")?;
        tasks_ended_in(&db, task)
    }
}

/// Peer publication needs the same set inside its existing transaction.
pub(super) fn tasks_ended_in(
    db: &Connection,
    task: &AgentTaskExecution,
) -> Result<Vec<String>, DaemonError> {
        // The inbox is read through its indexes on the turn: both expressions repeat theirs.
        let mut query = db
            .prepare_cached(
                "WITH ends AS (
                     SELECT i.source_id,i.payload FROM agent_inbox i WHERE i.room_id=?2 AND i.agent_id=?3
                     AND CASE WHEN json_valid(i.payload) THEN json_extract(i.payload,'$.prompt_id') END IN (?1,?4)
                     UNION ALL
                     SELECT i.source_id,i.payload FROM agent_inbox i WHERE i.room_id=?2 AND i.agent_id=?3
                     AND CASE WHEN json_valid(i.payload) THEN json_extract(i.payload,'$.target_prompt_id') END IN (?1,?4)
                 ), own AS (
                     SELECT id FROM agent_registrations WHERE task_id=?1
                     UNION
                     SELECT registration_id FROM agent_wait_takeover_ends WHERE task_id=?1
                     UNION
                     SELECT r.id FROM ends e JOIN agent_registrations r ON r.source_id=e.source_id
                     WHERE json_extract(e.payload,'$.payload.after_turn')=1
                     AND json_extract(e.payload,'$.kind') IN ('source_completed','source_lost')
                     AND (json_extract(e.payload,'$.payload.task_id')=r.task_id
                         OR EXISTS(SELECT 1 FROM json_each(json_extract(e.payload,'$.payload.task_ids')) WHERE value=r.task_id))
                     AND NOT EXISTS(SELECT 1 FROM agent_wait_takeover_ends x WHERE x.registration_id=r.id AND x.task_id<>?1)
                 )
                 SELECT DISTINCT k.task_id FROM own
                 JOIN agent_wait_takeovers k ON k.registration_id=own.id
                 JOIN agent_tasks a ON a.task_id=k.task_id AND a.room_id=?2 AND a.agent_id=?3
                 WHERE k.task_id<>?1 AND NOT EXISTS(
                     SELECT 1 FROM agent_wait_takeovers o
                     JOIN agent_registrations l ON l.id=o.registration_id
                     WHERE o.task_id=k.task_id AND json_valid(l.payload)
                     AND json_extract(l.payload,'$.live')=1)
                 ORDER BY k.task_id",
            )
            .map_err(sql)?;
        let rows = query
            .query_map(
                params![task.task_id, task.room_id, task.agent_id, task.prompt_id],
                |row| row.get::<_, String>(0),
            )
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
}
