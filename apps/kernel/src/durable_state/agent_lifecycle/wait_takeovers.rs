//! Row 1892: which earlier task's wait a registration came from. A newer wait of the same agent
//! takes an earlier task's timers and processes over and ends that task (rows 470 and 861) while
//! they still run; its parent hears what goes on, in which task, and later that it ended.
use super::*;

/// An ended task's work that goes on in the newer task that took over its wait.
pub(crate) struct WaitTakeover {
    /// The task that waits for the work now.
    pub(crate) task_id: String,
    /// The obligations of that task that came from the ended one and still run.
    pub(crate) obligation_ids: Vec<String>,
}

/// `moved` leaves the wait of `earlier`, which ends with it.
pub(super) fn record(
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
pub(super) fn began(tx: &Transaction<'_>, earlier: &str, task: &str) -> Result<bool, DaemonError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_wait_takeovers k
         JOIN agent_registrations r ON r.id=k.registration_id
         WHERE k.task_id=?1 AND r.task_id=?2)",
        params![earlier, task],
        |row| row.get(0),
    )
    .map_err(sql)
}

impl DurableKernelStateStore {
    /// Where the work goes on that `earlier` waited for when a newer wait took it over; none once
    /// that work has ended.
    pub(crate) fn agent_wait_takeover(
        &self,
        earlier: &str,
    ) -> Result<Option<WaitTakeover>, DaemonError> {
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
    /// their wait over, or it is the later turn that got the end of such work, because the task
    /// that took it over ended first.
    pub(crate) fn agent_tasks_ended_in(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Vec<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.tasks_ended_in")?;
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
                     SELECT r.id FROM ends e JOIN agent_registrations r ON r.source_id=e.source_id
                     WHERE json_extract(e.payload,'$.payload.task_id')=r.task_id
                     OR EXISTS(SELECT 1 FROM json_each(json_extract(e.payload,'$.payload.task_ids')) WHERE value=r.task_id)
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
}
