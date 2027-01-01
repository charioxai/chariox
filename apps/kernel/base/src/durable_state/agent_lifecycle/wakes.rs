// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A03: durable timers, watched processes and
//! driver-owned wake sources. Each wake is a task obligation with a live
//! registration. Firing commits the inbox occurrence and the wake's receipts
//! in one transaction. The kernel timer fires inside the ledger, a watched
//! process reports through its supervisor, and every other source reports
//! through `WakeVerified` / `WakeOccurred`.
use super::*;
use types::{AgentWake, WakeEnd};

/// Per-agent bound on armed wakes; an agent cancels before arming more.
pub const MAX_ACTIVE_WAKES: i64 = 32;
/// Typed kernel error code when a wait or wake ended (fired, exited, lost, or cancelled) before an owner cancel landed.
pub const WAIT_ALREADY_ENDED_CODE: &str = "wait_already_ended";
/// Typed kernel error code when cancelling a task's wait cannot close the task because other open obligations remain.
pub const WAIT_HAS_OTHER_OPEN_WORK_CODE: &str = "wait_has_other_open_work";
/// Per-agent bound on retained finished wakes (the projection shows 64).
const FINISHED_WAKES_RETAINED: i64 = 64;
pub const ARMED: &[&str] = &["scheduled", "starting", "running", "cancelling"];
const FINISHED: &str = "('fired','exited','lost','cancelled')";
/// Kinds the ledger itself produces; a driver cannot report them.
const LEDGER_KINDS: &[&str] = &[
    "source_completed",
    "source_lost",
    "peer_event",
    "deadline_reached",
    "wait_recheck",
    "delivery_corrupt",
    "timer_fired",
];
const SUMMARY_LIMIT: usize = 512;
const DETAIL_LIMIT: usize = 8_192;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static WAITING_WAKE_STEPS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    static WAKE_READ_SORTS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    super::wake_receipts::initialize(db)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_wakes(id TEXT PRIMARY KEY,task_id TEXT NOT NULL,room_id TEXT NOT NULL,agent_id TEXT NOT NULL,payload TEXT NOT NULL);
    CREATE INDEX IF NOT EXISTS agent_wakes_recipient ON agent_wakes(room_id,agent_id);
    CREATE INDEX IF NOT EXISTS agent_wakes_room ON agent_wakes(room_id);
    CREATE INDEX IF NOT EXISTS agent_wakes_room_armed ON agent_wakes(room_id)
        WHERE json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling');
    CREATE INDEX IF NOT EXISTS agent_wakes_state ON agent_wakes(json_extract(payload,'$.state'));
    CREATE INDEX IF NOT EXISTS agent_wakes_live_task ON agent_wakes(task_id)
        WHERE json_extract(payload,'$.state') IN ('scheduled','starting','running');
    CREATE INDEX IF NOT EXISTS agent_wakes_task ON agent_wakes(task_id);
    CREATE TABLE IF NOT EXISTS agent_wake_prompts(wake_id TEXT PRIMARY KEY,prompt_id TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS agent_handed_over_schedule_triggers(
        trigger_id TEXT PRIMARY KEY,
        room_id TEXT NOT NULL,
        agent_id TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS agent_handed_over_schedule_triggers_agent
        ON agent_handed_over_schedule_triggers(room_id, agent_id);")
        .map_err(sql)
}

pub(super) fn record_handed_over_schedule_trigger_tx(
    tx: &Transaction<'_>,
    room_id: &str,
    agent_id: &str,
    trigger_id: &str,
) -> Result<Outcome, DaemonError> {
    tx.execute(
        "INSERT OR REPLACE INTO agent_handed_over_schedule_triggers(trigger_id, room_id, agent_id) VALUES (?1, ?2, ?3)",
        params![trigger_id, room_id, agent_id],
    )
    .map_err(sql)?;
    Ok(Outcome::Saved)
}

pub(super) fn take_handed_over_schedule_triggers_tx(
    tx: &Transaction<'_>,
    room_id: &str,
    agent_id: &str,
) -> Result<Outcome, DaemonError> {
    let ids: Vec<String> = {
        let mut stmt = tx
            .prepare_cached(
                "SELECT trigger_id FROM agent_handed_over_schedule_triggers WHERE room_id=?1 AND agent_id=?2 ORDER BY rowid",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![room_id, agent_id], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
    };
    if !ids.is_empty() {
        tx.execute(
            "DELETE FROM agent_handed_over_schedule_triggers WHERE room_id=?1 AND agent_id=?2",
            params![room_id, agent_id],
        )
        .map_err(sql)?;
    }
    Ok(Outcome::HandedOverScheduleTriggers(ids))
}

pub(super) fn forget_handed_over_schedule_trigger_tx(
    tx: &Transaction<'_>,
    trigger_id: &str,
) -> Result<Outcome, DaemonError> {
    tx.execute(
        "DELETE FROM agent_handed_over_schedule_triggers WHERE trigger_id=?1",
        params![trigger_id],
    )
    .map_err(sql)?;
    Ok(Outcome::Saved)
}

pub(super) fn forget_handed_over_schedule_triggers_for_agent_tx(
    tx: &Transaction<'_>,
    room_id: &str,
    agent_id: &str,
) -> Result<Outcome, DaemonError> {
    tx.execute(
        "DELETE FROM agent_handed_over_schedule_triggers WHERE room_id=?1 AND agent_id=?2",
        params![room_id, agent_id],
    )
    .map_err(sql)?;
    Ok(Outcome::Saved)
}

/// Keeps the newest finished wakes of one agent and drops older ones with
/// their receipts, so wake history cannot grow without bound.
fn retain_finished(tx: &Transaction<'_>, room: &str, agent: &str) -> Result<(), DaemonError> {
    let expired = format!(
        "SELECT id FROM agent_wakes WHERE room_id=?1 AND agent_id=?2 AND json_extract(payload,'$.state') IN {FINISHED} ORDER BY rowid DESC LIMIT -1 OFFSET ?3"
    );
    tx.execute(
        &format!("DELETE FROM agent_wake_receipts WHERE wake_id IN ({expired})"),
        params![room, agent, FINISHED_WAKES_RETAINED],
    )
    .map_err(sql)?;
    tx.execute(
        &format!("DELETE FROM agent_wake_prompts WHERE wake_id IN ({expired})"),
        params![room, agent, FINISHED_WAKES_RETAINED],
    )
    .map_err(sql)?;
    tx.execute(
        &format!("DELETE FROM agent_wakes WHERE id IN ({expired})"),
        params![room, agent, FINISHED_WAKES_RETAINED],
    )
    .map_err(sql)?;
    Ok(())
}

impl DurableKernelStateStore {
    /// Liveness needs only the live sources of a room, whether their task still waits or has
    /// settled (a process, job or timer outlives its turn). Finished commands can carry large
    /// arguments and stay retained after their agents have left.
    pub fn agent_live_wakes(&self, room: &str) -> Result<Vec<AgentWake>, DaemonError> {
        let payloads = {
            let db = self.lock_connection("agent.lifecycle.waiting_wakes")?;
            // The room's armed-wake index reads live payloads only, not the retained history.
            let mut q = db.prepare_cached(
                "SELECT payload FROM agent_wakes INDEXED BY agent_wakes_room_armed \
                 WHERE room_id=?1 AND json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling') \
                 ORDER BY rowid",
            ).map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            q.reset_status(rusqlite::StatementStatus::VmStep);
            let rows = q
                .query_map([room], |row| row.get::<_, String>(0))
                .map_err(sql)?;
            let payloads = rows.collect::<Result<Vec<_>, _>>().map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            WAITING_WAKE_STEPS
                .with(|steps| steps.set(q.get_status(rusqlite::StatementStatus::VmStep)));
            payloads
        };
        // Parsing belongs to this reader, outside the shared connection lock.
        payloads
            .into_iter()
            .map(|payload| decode(&payload))
            .collect()
    }

    /// Live armed wakes of one agent in a room, through the room's armed-wake partial index so
    /// retained finished wakes are never scanned or decoded on turn end.
    pub fn agent_live_wakes_for_agent(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<AgentWake>, DaemonError> {
        let payloads = {
            let db = self.lock_connection("agent.lifecycle.agent_live_wakes")?;
            let mut q = db
                .prepare_cached(
                    "SELECT payload FROM agent_wakes INDEXED BY agent_wakes_room_armed \
                     WHERE room_id=?1 AND agent_id=?2 \
                     AND json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling') \
                     ORDER BY rowid",
                )
                .map_err(sql)?;
            let rows = q
                .query_map(params![room, agent], |row| row.get::<_, String>(0))
                .map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        payloads
            .into_iter()
            .map(|payload| decode(&payload))
            .collect()
    }

    /// Whether this agent owns any live wake (`scheduled`, `starting`, `running`, or
    /// `cancelling`), including timers, watched processes, or jobs retained by completed tasks.
    pub fn agent_has_live_wakes(&self, room: &str, agent: &str) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.agent_has_live_wakes")?;
        let mut q = db
            .prepare_cached(
                "SELECT EXISTS(\
                    SELECT 1 FROM agent_wakes INDEXED BY agent_wakes_room_armed \
                    WHERE room_id=?1 AND agent_id=?2 \
                    AND json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling')\
                 )",
            )
            .map_err(sql)?;
        q.query_row(params![room, agent], |row| row.get::<_, bool>(0))
            .map_err(sql)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn last_waiting_wake_read_steps_for_test() -> i32 {
        WAITING_WAKE_STEPS.with(std::cell::Cell::get)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn last_wake_read_sorts_for_test() -> i32 {
        WAKE_READ_SORTS.with(std::cell::Cell::get)
    }

    /// Select the existing visible history window before copying or decoding commands.
    pub fn agent_visible_wakes(
        &self,
        room: &str,
        agent: Option<&str>,
        now: u64,
    ) -> Result<Vec<AgentWake>, DaemonError> {
        Ok(self
            .agent_visible_wake_rows(room, agent, now, 0, -1, false)?
            .into_iter()
            .map(|(_, wake)| wake)
            .collect())
    }

    pub fn agent_visible_wake_rows(
        &self,
        room: &str,
        agent: Option<&str>,
        now: u64,
        after: i64,
        limit: i64,
        armed_only: bool,
    ) -> Result<Vec<(i64, AgentWake)>, DaemonError> {
        let filter = if agent.is_some() {
            "room_id=?1 AND agent_id=?2"
        } else {
            "room_id=?1"
        };
        let now = sql_integer(now)?;
        let payloads = {
            let db = self.lock_connection("agent.lifecycle.visible_wakes")?;
            let mut query = db.prepare_cached(&format!(
                "WITH finished AS (
                    SELECT rowid FROM agent_wakes WHERE {filter}
                    AND NOT ?6
                    AND json_extract(payload,'$.state') NOT IN ('scheduled','starting','running','cancelling')
                    AND coalesce(json_extract(payload,'$.last_fired_at_ms'),json_extract(payload,'$.created_at_ms')) > ?3-86400000
                    ORDER BY rowid DESC LIMIT 64
                ), visible AS (
                    SELECT rowid FROM agent_wakes INDEXED BY agent_wakes_room_armed WHERE {filter}
                    AND json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling')
                    UNION ALL SELECT rowid FROM finished
                ) SELECT rowid, payload FROM agent_wakes
                WHERE rowid > ?4 AND rowid IN (SELECT rowid FROM visible)
                ORDER BY rowid LIMIT ?5"
            )).map_err(sql)?;
            let rows = query
                .query_map(params![room, agent, now, after, limit, armed_only], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        payloads
            .into_iter()
            .map(|(row, payload)| Ok((row, decode(&payload)?)))
            .collect()
    }

    /// Live (`starting`, `running`, `cancelling`) wakes that have a leased
    /// process binding. Joins the small `agent_leased_wake_bindings` table so
    /// the 1 s scheduler does not scan and deserialize historical `agent_wakes`.
    pub fn live_leased_agent_wakes(&self) -> Result<Vec<AgentWake>, DaemonError> {
        let payloads = {
            let db = self.lock_connection("agent.lifecycle.live_leased_wakes")?;
            let mut q = db
                .prepare_cached(
                    "SELECT w.payload FROM agent_leased_wake_bindings b \
                     INNER JOIN agent_wakes w ON w.id = b.id \
                     WHERE json_extract(w.payload,'$.state') IN ('starting','running','cancelling') \
                     ORDER BY w.rowid",
                )
                .map_err(sql)?;
            let rows = q.query_map([], |r| r.get::<_, String>(0)).map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        payloads
            .into_iter()
            .map(|payload| decode(&payload))
            .collect()
    }

    pub fn agent_wakes(
        &self,
        room: Option<&str>,
        agent: Option<&str>,
    ) -> Result<Vec<AgentWake>, DaemonError> {
        // Literal filters keep each scope on its ordered index.
        let (filter, values) = match (room, agent) {
            (Some(room), Some(agent)) => ("room_id=?1 AND agent_id=?2", vec![room, agent]),
            (Some(room), None) => ("room_id=?1", vec![room]),
            (None, Some(agent)) => ("agent_id=?1", vec![agent]),
            (None, None) => ("1", vec![]),
        };
        let payloads = {
            let db = self.lock_connection("agent.lifecycle.wakes")?;
            let mut q = db
                .prepare_cached(&format!(
                    "SELECT payload FROM agent_wakes WHERE {filter} ORDER BY rowid"
                ))
                .map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            q.reset_status(rusqlite::StatementStatus::Sort);
            let rows = q
                .query_map(rusqlite::params_from_iter(values), |r| {
                    r.get::<_, String>(0)
                })
                .map_err(sql)?;
            let payloads = rows.collect::<Result<Vec<_>, _>>().map_err(sql)?;
            #[cfg(any(test, feature = "test-support"))]
            WAKE_READ_SORTS.with(|sorts| sorts.set(q.get_status(rusqlite::StatementStatus::Sort)));
            payloads
        };
        payloads
            .into_iter()
            .map(|payload| decode(&payload))
            .collect()
    }
    pub fn agent_wake(&self, id: &str) -> Result<Option<AgentWake>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.wake")?;
        let payload: Option<String> = db
            .query_row("SELECT payload FROM agent_wakes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        payload.map(|payload| decode(&payload)).transpose()
    }
    /// The arm receipt belongs to the exact wake, including after it fires.
    pub fn agent_wake_verification(&self, id: &str) -> Result<Option<u64>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.verification")?;
        let payload: Option<String> = db
            .query_row("SELECT payload FROM agent_wakes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let wake: AgentWake = decode(&payload)?;
        if wake.id != id {
            return Err(error("wake identity corrupt; quarantine required"));
        }
        Ok(wake.verified_at_ms)
    }

    pub fn record_handed_over_schedule_trigger(
        &self,
        room_id: &str,
        agent_id: &str,
        trigger_id: &str,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::RecordHandedOverScheduleTrigger {
            room: room_id.to_string(),
            agent: agent_id.to_string(),
            trigger_id: trigger_id.to_string(),
        })?;
        Ok(())
    }

    pub fn handed_over_schedule_triggers(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.handed_over_schedule_triggers")?;
        let mut stmt = db
            .prepare_cached(
                "SELECT trigger_id FROM agent_handed_over_schedule_triggers WHERE room_id=?1 AND agent_id=?2 ORDER BY rowid",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![room_id, agent_id], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn handed_over_schedule_triggers_for_room(
        &self,
        room_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.handed_over_schedule_triggers_for_room")?;
        let mut stmt = db
            .prepare_cached(
                "SELECT trigger_id FROM agent_handed_over_schedule_triggers WHERE room_id=?1 ORDER BY rowid",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![room_id], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn take_handed_over_schedule_triggers(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        match self.agent_lifecycle(Operation::TakeHandedOverScheduleTriggers {
            room: room_id.to_string(),
            agent: agent_id.to_string(),
        })? {
            Outcome::HandedOverScheduleTriggers(ids) => Ok(ids),
            other => Err(error(format!(
                "unexpected outcome for TakeHandedOverScheduleTriggers: {other:?}"
            ))),
        }
    }

    pub fn forget_handed_over_schedule_trigger(&self, trigger_id: &str) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::ForgetHandedOverScheduleTrigger {
            trigger_id: trigger_id.to_string(),
        })?;
        Ok(())
    }

    pub fn forget_handed_over_schedule_triggers_for_agent(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::ForgetHandedOverScheduleTriggersForAgent {
            room: room_id.to_string(),
            agent: agent_id.to_string(),
        })?;
        Ok(())
    }

    pub fn agent_armed_timers(&self) -> Result<Vec<AgentWake>, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.timers")?;
        let mut q = db.prepare("SELECT payload FROM agent_wakes WHERE json_extract(payload,'$.state')='scheduled' AND json_extract(payload,'$.kind')='timer'").map_err(sql)?;
        let rows = q.query_map([], |r| r.get::<_, String>(0)).map_err(sql)?;
        rows.map(|row| decode(&row.map_err(sql)?)).collect()
    }
}

fn load_wake(tx: &Transaction<'_>, id: &str) -> Result<AgentWake, DaemonError> {
    let payload: String = tx
        .query_row("SELECT payload FROM agent_wakes WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(sql)?
        .ok_or_else(|| error("wake unavailable"))?;
    let wake: AgentWake = decode(&payload)?;
    if wake.id != id {
        return Err(error("wake identity corrupt; quarantine required"));
    }
    Ok(wake)
}

/// A goal check-in cannot extend a selected timer's earlier due time.
pub fn source_deadline(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    registrations: &[String],
) -> Result<Option<u64>, DaemonError> {
    let mut query = tx.prepare("SELECT payload FROM agent_wakes WHERE task_id=?1 AND room_id=?2 AND agent_id=?3 AND json_extract(payload,'$.state')='scheduled' AND json_extract(payload,'$.kind')='timer'").map_err(sql)?;
    let rows = query
        .query_map(params![task.task_id, task.room_id, task.agent_id], |r| {
            r.get::<_, String>(0)
        })
        .map_err(sql)?;
    let mut deadline = None;
    for row in rows {
        let wake: AgentWake = decode(&row.map_err(sql)?)?;
        if wake.task_id != task.task_id
            || wake.room_id != task.room_id
            || wake.agent_id != task.agent_id
        {
            return Err(error(
                "registered timer binding corrupt; quarantine required",
            ));
        }
        if registrations.contains(&wake.registration_id) {
            if let Some(due) = wake.next_due_ms {
                deadline = Some(deadline.map_or(due, |prior: u64| prior.min(due)));
            }
        }
    }
    Ok(deadline)
}

/// Last four-digit ISO year: existing client clocks slice that date format.
const MAX_QUESTION_WAIT_DEADLINE_MS: u64 = 253_402_300_799_999;

/// Retain every unanswered question until the latest source deadline. A question
/// without a timeout waits the default wait timeout, like every wait.
pub fn question_deadline(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    registrations: &[Registration],
    now: u64,
) -> Result<u64, DaemonError> {
    if registrations.is_empty() {
        return Err(error(
            "pending question has no completion registration; restore its source binding",
        ));
    }
    let mut deadline = 0;
    for registration in registrations {
        let wake = load_wake(tx, &registration.source_id)?;
        if wake.kind != "interaction"
            || wake.task_id != task.task_id
            || wake.room_id != task.room_id
            || wake.agent_id != task.agent_id
            || wake.registration_id != registration.id
        {
            return Err(error(
                "registered question binding corrupt; quarantine required",
            ));
        }
        deadline = deadline.max(
            wake.next_due_ms
                .unwrap_or(now.saturating_add(super::DEFAULT_WAIT_TIMEOUT_MS)),
        );
    }
    Ok(deadline.min(MAX_QUESTION_WAIT_DEADLINE_MS))
}

fn save_wake(tx: &Transaction<'_>, wake: &AgentWake) -> Result<(), DaemonError> {
    tx.execute("INSERT INTO agent_wakes VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",params![wake.id,wake.task_id,wake.room_id,wake.agent_id,encode(wake)?]).map_err(sql)?;
    Ok(())
}

pub fn adopt(
    tx: &Transaction<'_>,
    holder: &AgentTaskExecution,
    task: &AgentTaskExecution,
    registration: &Registration,
) -> Result<(), DaemonError> {
    if registration.obligation_id.as_deref() != Some(registration.source_id.as_str())
        || registration.id != format!("completion-{}", registration.source_id)
    {
        return Ok(());
    }
    let payload: Option<String> = tx
        .query_row(
            "SELECT payload FROM agent_wakes WHERE id=?1",
            [&registration.source_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let Some(payload) = payload else {
        return Ok(());
    };
    let mut wake: AgentWake = decode(&payload)?;
    if wake.id != registration.source_id
        || wake.task_id != holder.task_id
        || wake.room_id != holder.room_id
        || wake.agent_id != holder.agent_id
        || wake.registration_id != registration.id
    {
        return Err(error("wake binding does not match its registration"));
    }
    if terminal(&wake) || wake.state == "cancelling" {
        return Err(error(format!(
            "Registration `{}` of work_id `{}` is ending. Read its outcome in chariox.events.inbox and retry with any remaining live registrations.",
            registration.id, holder.task_id,
        )));
    }
    // A leased worker still returns the immutable identity of its original launch.
    super::leased_processes::retain_launch_task(tx, &wake)?;
    wake.task_id.clone_from(&task.task_id);
    tx.execute(
        "UPDATE agent_wakes SET task_id=?2,payload=?3 WHERE id=?1",
        params![wake.id, wake.task_id, encode(&wake)?],
    )
    .map_err(sql)?;
    Ok(())
}

/// Reads only wakes in `states` through the state index; finished history
/// is never decoded by the scheduler.
fn wakes_in(tx: &Transaction<'_>, states: &[&str]) -> Result<Vec<AgentWake>, DaemonError> {
    let mut q = tx
        .prepare("SELECT payload FROM agent_wakes WHERE json_extract(payload,'$.state') IN (SELECT value FROM json_each(?1)) ORDER BY rowid")
        .map_err(sql)?;
    let rows = q
        .query_map(
            [serde_json::to_string(states).map_err(|e| error(e.to_string()))?],
            |r| r.get::<_, String>(0),
        )
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    let mut result = vec![];
    for payload in rows {
        let wake: AgentWake = decode(&payload)?;
        if states.contains(&wake.state.as_str()) {
            result.push(wake);
        }
    }
    Ok(result)
}

fn terminal(wake: &AgentWake) -> bool {
    wake.is_terminal()
}

impl AgentWake {
    /// The source ended: nothing it started can still run or report.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state.as_str(),
            "fired" | "exited" | "lost" | "cancelled"
        )
    }
}

/// Records `event` as the latest occurrence of `wake`; receipts restart.
fn record_fire(
    tx: &Transaction<'_>,
    wake: &mut AgentWake,
    event: &InboxEvent,
    now: u64,
) -> Result<(), DaemonError> {
    wake.fire_count += 1;
    wake.last_fired_at_ms = Some(now);
    wake.last_sequence = Some(event.sequence);
    wake.last_delivery = Some(event.state.clone());
    wake.last_delivered_at_ms = None;
    wake.last_acknowledged_at_ms = None;
    super::wake_receipts::fire(tx, wake, event, now)?;
    save_wake(tx, wake)
}

/// A terminal source outcome reuses the A02 obligation/registration path.
/// Only a real occurrence (`fired`) is recorded as a fire with receipts.
fn settle_source(
    tx: &Transaction<'_>,
    wake: &mut AgentWake,
    occurrence: String,
    success: bool,
    answer: serde_json::Value,
    now: u64,
    fired: bool,
) -> Result<(), DaemonError> {
    super::supervision::apply(
        tx,
        Operation::SourceOutcome {
            public_answer: Some(answer),
            room: wake.room_id.clone(),
            source: wake.id.clone(),
            occurrence: occurrence.clone(),
            success,
            now,
        },
    )?;
    let row:Option<(i64,String,String)>=tx.query_row("SELECT sequence,source_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4",params![wake.room_id,wake.agent_id,wake.id,occurrence],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(sql)?;
    match row {
        Some((seq, source, payload)) if fired => {
            let event = decode_inbox(
                seq,
                &wake.room_id,
                &wake.agent_id,
                &source,
                &occurrence,
                &payload,
            )?;
            record_fire(tx, wake, &event, now)
        }
        // A cancellation, or no live registration remained; the outcome
        // stays recoverable by cursor.
        _ => save_wake(tx, wake),
    }
}

/// On a watched process's `detail`: the agent asked for this cancel from one of its own turns, so
/// its exit is no news to the agent (row 1738).
const CANCEL_ASKED_BY_AGENT: &str = "cancel_asked_by_agent";

/// On a watched process or placed job's `detail`: the person asked to stop it while its task was
/// Waiting, so when the supervisor confirms physical exit and nothing else remains in the wait,
/// the wait closes quietly without waking the agent. Cleared by `tell_cancelled_exits` if a turn
/// explicitly yields on the already-cancelling source.
const CANCEL_ASKED_BY_OWNER: &str = "cancel_asked_by_owner";

/// Transient in-memory flag stamped ONLY on the `AgentWake` returned by the exact transaction
/// where `close_if_last_owner_cancel` closed the task's wait (never persisted to SQLite).
const OWNER_WAIT_CLOSED: &str = "owner_wait_closed";

/// Whether the exact transaction that returned `wake` closed its waiting task quietly.
pub fn owner_wait_closed(wake: &AgentWake) -> bool {
    wake.detail[OWNER_WAIT_CLOSED] == true
}

fn mark_owner_wait_closed(wake: &mut AgentWake) {
    if wake.detail.is_null() {
        wake.detail = serde_json::json!({});
    }
    if wake.detail.is_object() {
        wake.detail[OWNER_WAIT_CLOSED] = true.into();
    }
}

/// A turn that waits on a watched process after it was cancelled wants to hear that the
/// process is gone: its exit is told again.
pub fn tell_cancelled_exits(
    tx: &Transaction<'_>,
    waited: &[&Registration],
) -> Result<(), DaemonError> {
    for reg in waited {
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload FROM agent_wakes WHERE id=?1",
                [&reg.source_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        let Some(payload) = payload else {
            continue;
        };
        let mut wake: AgentWake = decode(&payload)?;
        let changed = wake.detail.as_object_mut().is_some_and(|detail| {
            let removed_agent = detail.remove(CANCEL_ASKED_BY_AGENT).is_some();
            let removed_owner = detail.remove(CANCEL_ASKED_BY_OWNER).is_some();
            removed_agent || removed_owner
        });
        if changed {
            save_wake(tx, &wake)?;
        }
    }
    Ok(())
}

/// Passive next-turn notice recorded in the same transaction when supervisor confirmation of an
/// owner-cancelled physical wake closes the wait quietly.
fn record_owner_cancel_work_notice(
    tx: &Transaction<'_>,
    wake: &AgentWake,
) -> Result<(), DaemonError> {
    let notice = format!(
        "The person cancelled your wait on `{}` and the kernel stopped the command; do not start it again unless asked",
        wake.label
    );
    event(
        tx,
        occurrence(
            &wake.room_id,
            &wake.agent_id,
            &wake.id,
            "owner-cancelled",
            "work_cancelled",
            serde_json::json!({
                "wait_work_id": wake.task_id,
                "wait": wake.label,
                "message": notice,
            }),
        ),
    )?;
    Ok(())
}

fn handle_cancel_receipt(tx: &Transaction<'_>, wake: &AgentWake) -> Result<(), DaemonError> {
    tx.execute("UPDATE agent_inbox SET payload=json_set(payload,'$.state','handled') WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4 AND json_extract(payload,'$.state') NOT IN ('handled','expired','failed')",params![wake.room_id,wake.agent_id,wake.id,format!("{}-cancelled",wake.id)]).map_err(sql)?;
    Ok(())
}

/// Marks a `process_output_matched` event whose watched process was cancelled after the match was
/// admitted to a turn.
pub const PROCESS_CANCELLED: &str = "process_cancelled";

/// Marks a fire whose timer was cancelled after the fire was admitted to a turn.
pub const TIMER_CANCELLED: &str = "timer_cancelled";

/// What an admitted inbox event becomes when a transition hands it back to the queue (refusal,
/// restart recovery, or a steered turn that ended without reading it): a match whose watched
/// process was cancelled (`retire_process_matches`) or a fire whose timer was cancelled
/// (`retire_fires`) expires, so none starts a turn after the cancel. The decision lives on the
/// event itself, not on the wake row that history retention may drop before the event's receipt
/// arrives.
pub fn requeued_state(e: &InboxEvent) -> &'static str {
    if e.is_retired_process_match() || e.is_retired_fire() {
        "expired"
    } else {
        "pending"
    }
}

/// A cancelled watched process retires its `process_output_matched` events the agent has not read:
/// none of them starts a turn after the cancel. A queued match expires now; one already admitted
/// to a turn keeps its attempt and carries the cancel, so whatever would hand it back to the queue
/// retires it (`requeued_state`).
fn retire_process_matches(tx: &Transaction<'_>, wake: &mut AgentWake) -> Result<(), DaemonError> {
    if wake.kind != "process" {
        return Ok(());
    }
    retire_wake_events(tx, wake, "process_output_matched", PROCESS_CANCELLED)
}

/// A cancelled timer retires its fires the agent has not read: none of them starts a turn after
/// the cancel. A queued fire expires now; one already admitted to a turn keeps its attempt and
/// carries the cancel, so whatever would hand it back to the queue retires it (`requeued_state`).
fn retire_fires(tx: &Transaction<'_>, wake: &mut AgentWake) -> Result<(), DaemonError> {
    if wake.kind != "timer" {
        return Ok(());
    }
    retire_wake_events(tx, wake, "timer_fired", TIMER_CANCELLED)
}

fn retire_wake_events(
    tx: &Transaction<'_>,
    wake: &mut AgentWake,
    event_kind: &str,
    cancel_flag: &str,
) -> Result<(), DaemonError> {
    let open: Vec<i64> = tx
        .prepare("SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND json_extract(payload,'$.kind')=?4 AND json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed')")
        .and_then(|mut q| {
            q.query_map(
                params![wake.room_id, wake.agent_id, wake.id, event_kind],
                |r| r.get(0),
            )?
            .collect()
        })
        .map_err(sql)?;
    if open.is_empty() {
        return Ok(());
    }
    for sequence in open {
        let mut e = get_event(tx, &wake.room_id, &wake.agent_id, sequence as u64)?;
        if e.state == "pending" {
            e.state = "expired".into();
            save_event(tx, &e)?;
            record_delivery(tx, &e)?;
        } else {
            e.payload[cancel_flag] = true.into();
            save_event(tx, &e)?;
        }
    }
    *wake = load_wake(tx, &wake.id)?;
    Ok(())
}

fn cancel_settle(tx: &Transaction<'_>, wake: &mut AgentWake, now: u64) -> Result<(), DaemonError> {
    cancel_settle_because(tx, wake, now, None)
}

/// `reason` tells the task why its timer ended when no one cancelled it.
fn cancel_settle_because(
    tx: &Transaction<'_>,
    wake: &mut AgentWake,
    now: u64,
    reason: Option<&str>,
) -> Result<(), DaemonError> {
    wake.state = "cancelled".into();
    wake.next_due_ms = None;
    let mut answer = serde_json::json!({"wake_id":wake.id,"label":wake.label,"cancelled":true});
    if let Some(reason) = reason {
        answer["reason"] = reason.into();
    }
    settle_source(
        tx,
        wake,
        format!("{}-cancelled", wake.id),
        false,
        answer,
        now,
        false,
    )?;
    retire_process_matches(tx, wake)?;
    retire_fires(tx, wake)
}

const MAX_CRON_MISSED_SCAN: u64 = 10_000;

fn wake_cron_schedule(
    wake: &AgentWake,
) -> Option<(crate::session::WorkflowScheduleTrigger, Option<u64>)> {
    let expr = wake
        .detail
        .get("cron_expression")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())?;
    let tz = wake
        .detail
        .get("cron_timezone")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())?;
    let max_iterations = wake
        .detail
        .get("max_iterations")
        .and_then(serde_json::Value::as_u64);
    Some((
        crate::session::WorkflowScheduleTrigger::cron(expr, tz),
        max_iterations,
    ))
}

fn next_cron_after_now(
    trigger: &crate::session::WorkflowScheduleTrigger,
    due: u64,
    now: u64,
) -> (u64, Option<u64>) {
    let mut missed = 0u64;
    let mut cursor = due;
    for _ in 0..MAX_CRON_MISSED_SCAN {
        let Ok(candidate) = trigger.next_run_after_ms(cursor) else {
            return (missed, None);
        };
        if candidate <= now {
            missed += 1;
            cursor = candidate;
        } else {
            return (missed, Some(candidate));
        }
    }
    (missed, trigger.next_run_after_ms(now).ok())
}

fn fire_one(
    tx: &Transaction<'_>,
    mut wake: AgentWake,
    due: u64,
    now: u64,
) -> Result<Option<AgentWake>, DaemonError> {
    let t = load(tx, &wake.task_id)?;
    let cron_schedule = wake_cron_schedule(&wake);
    // A timer armed in a turn that ended without waiting outlives it (`outlives_turn`) and wakes
    // the agent. A recurring one is a schedule the agent made on itself (row 619): it keeps waking
    // the agent until the agent or the person cancels it, or the agent ends. A handed-over
    // workflow cron wake never outlives its workflow step.
    let outlived = cron_schedule.is_none()
        && t.state == ExecutionState::Done
        && t.obligations
            .iter()
            .any(|o| o.id == wake.id && o.outlives_turn());
    if t.state == ExecutionState::Cancelled
        || (t.state == ExecutionState::Done && !outlived)
        || (cron_schedule.is_some() && super::workflow_tasks::bound_workflow_step_ended(tx, &t)?)
    {
        cancel_settle(tx, &mut wake, now)?;
        if cron_schedule.is_some() {
            // A handed-over workflow cron wake ending because its workflow step completed, failed,
            // stopped, or its run ended must not wake the agent with a synthetic cancel receipt.
            handle_cancel_receipt(tx, &wake)?;
        }
        return Ok(None);
    }
    // A blocked task takes no further paid check-in until its owner decides. Its timer
    // ends here with that reason; left scheduled it would sit past due with no outcome.
    // A one-shot timer still fires, once, when only the end of its turn blocked the task: it may be
    // the agent's second wake for work it watches (row 2129).
    let is_recurring = wake.interval_ms.is_some() || cron_schedule.is_some();
    let last_wake = !is_recurring && super::transitions::blocked_by_its_turn_end(&t);
    if t.state == ExecutionState::Blocked && !last_wake {
        let reason = format!("the agent is waiting: {}", t.reason);
        cancel_settle_because(tx, &mut wake, now, Some(&reason))?;
        return Ok(Some(wake));
    }
    // An earlier fire the agent has seen (`acknowledged`, not yet `handled`) does not hold the next one: a handling that may come only
    // when its wait ends would stop the timer, silently and without a due time that moves (row 554).
    if let Some(interval) = wake.interval_ms.map(|i| i.max(1)) {
        let unseen: Option<i64> = tx.query_row("SELECT max(sequence) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND json_extract(payload,'$.state') NOT IN ('handled','acknowledged','expired','failed')", params![wake.room_id,wake.agent_id,wake.id], |r| r.get(0)).map_err(sql)?;
        if let Some(sequence) = unseen {
            // A fire due while the earlier one still waits for the agent (queued behind its turn)
            // counts on that one: the agent gets one delivery, and the timer is never held past
            // due to fire late the moment the queued one is read (row 619, 11-30 02:46Z / 02:51Z).
            let skipped = (now - due) / interval + 1;
            wake.missed_fires += skipped;
            wake.next_due_ms = Some(due + skipped * interval);
            let mut queued = get_event(tx, &wake.room_id, &wake.agent_id, sequence as u64)?;
            if queued.state == "pending" {
                let missed = queued.payload["missed_fires"].as_u64().unwrap_or(0) + skipped;
                queued.payload["missed_fires"] = missed.into();
                save_event(tx, &queued)?;
            }
            save_wake(tx, &wake)?;
            return Ok(None);
        }
    } else if let Some((trigger, _)) = cron_schedule.as_ref() {
        let unseen: Option<i64> = tx.query_row("SELECT max(sequence) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND json_extract(payload,'$.state') NOT IN ('handled','acknowledged','expired','failed')", params![wake.room_id,wake.agent_id,wake.id], |r| r.get(0)).map_err(sql)?;
        if let Some(sequence) = unseen {
            let (extra_missed, next_after_now) = next_cron_after_now(trigger, due, now);
            let skipped = extra_missed + 1;
            wake.missed_fires += skipped;
            wake.next_due_ms = next_after_now;
            let mut queued = get_event(tx, &wake.room_id, &wake.agent_id, sequence as u64)?;
            if queued.state == "pending" {
                let missed = queued.payload["missed_fires"].as_u64().unwrap_or(0) + skipped;
                queued.payload["missed_fires"] = missed.into();
                save_event(tx, &queued)?;
            }
            if wake.next_due_ms.is_none() {
                tracing::warn!(
                    room_id = %wake.room_id,
                    agent_id = %wake.agent_id,
                    wake_id = %wake.id,
                    "row 3051: could not compute next cron occurrence while coalescing workflow task wake; settling wake"
                );
                wake.state = "fired".into();
            }
            save_wake(tx, &wake)?;
            return Ok(None);
        }
    }
    // Missed intervals (kernel down, host asleep, stalled scheduler)
    // coalesce into this one occurrence with an explicit count.
    let (missed, cron_next_due, cron_exhausted) = if let Some(interval) = wake.interval_ms {
        ((now - due) / interval.max(1), None, false)
    } else if let Some((trigger, max_iterations)) = cron_schedule.as_ref() {
        let (missed, next_after_now) = next_cron_after_now(trigger, due, now);
        let next_fire_num = wake.fire_count + 1;
        let exhausted = max_iterations.is_some_and(|limit| next_fire_num >= limit);
        (missed, next_after_now, exhausted)
    } else {
        (0, None, false)
    };
    let occurrence_id = format!("{}-fire-{}", wake.id, wake.fire_count + 1);
    let mut payload = serde_json::json!({"task_id":t.task_id,"wake_id":wake.id,"kind":"timer","label":wake.label,"due_at_ms":due,"fired_at_ms":now,"late_ms":now-due,"missed_fires":missed,"fire":wake.fire_count+1});
    // The durable delivery outlives the bounded wake/receipt history. Only
    // this kernel-owned source detail can supply its origin, never its label.
    if wake.detail["kernel_origin"] == "stated_wait_backstop" {
        payload["kernel_origin"] = serde_json::json!("stated_wait_backstop");
    }
    if let Some(prompt) = wake
        .detail
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .filter(|prompt| !prompt.is_empty())
    {
        payload["prompt"] = serde_json::json!(prompt);
    }
    wake.missed_fires += missed;
    if let Some(interval) = wake.interval_ms {
        // The turn that armed it is over: the fire wakes the agent, not that turn.
        if outlived {
            payload["after_turn"] = true.into();
        }
        wake.next_due_ms = Some(due + (missed + 1) * interval.max(1));
        let e = event(
            tx,
            occurrence(
                &t.room_id,
                &t.agent_id,
                &wake.id,
                &occurrence_id,
                "timer_fired",
                payload,
            ),
        )?;
        record_fire(tx, &mut wake, &e, now)?;
    } else if cron_schedule.is_some() && !cron_exhausted && cron_next_due.is_some() {
        wake.next_due_ms = cron_next_due;
        let e = event(
            tx,
            occurrence(
                &t.room_id,
                &t.agent_id,
                &wake.id,
                &occurrence_id,
                "timer_fired",
                payload,
            ),
        )?;
        record_fire(tx, &mut wake, &e, now)?;
    } else {
        if cron_schedule.is_some() && !cron_exhausted && cron_next_due.is_none() {
            tracing::warn!(
                room_id = %wake.room_id,
                agent_id = %wake.agent_id,
                wake_id = %wake.id,
                "row 3051: could not compute next cron occurrence for workflow task wake; settling after this fire"
            );
        }
        wake.state = "fired".into();
        wake.next_due_ms = None;
        settle_source(tx, &mut wake, occurrence_id, true, payload, now, true)?;
    }
    Ok(Some(wake))
}

/// Owner questions remain available to the current blocked worker; other sources
/// still require working authority, and an accepted end of turn stays final.
fn current_source(task: &AgentTaskExecution, prompt: &str, kind: &str) -> Result<(), DaemonError> {
    if task.state == ExecutionState::Blocked
        && kind == "interaction"
        && task.pending_prompt_id.is_none()
        && task.wait.is_none()
    {
        current_prompt(task, prompt)
    } else {
        current(task, prompt)
    }
}

/// Commits the obligation, live registration and wake record of a new source
/// in one transaction. `wake.state` is its first state: `scheduled`
/// (time-driven) or `starting` (confirmed by a supervisor or driver receipt).
fn arm(
    tx: &Transaction<'_>,
    task: &str,
    prompt: &str,
    mut wake: AgentWake,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, task)?;
    if wake.kind == "interaction" {
        current_source(&t, prompt, &wake.kind)?;
    } else {
        // Arming other work returns a task blocked on its own question to work.
        super::working_questions::working_turn(tx, &mut t, prompt)?;
    }
    let timer = wake.kind == "timer";
    if wake.task_id != t.task_id
        || wake.room_id != t.room_id
        || wake.agent_id != t.agent_id
        || wake.registration_id != format!("completion-{}", wake.id)
        || wake.kind.is_empty()
        || wake.kind.len() > 32
        || wake.summary.len() > SUMMARY_LIMIT
        || timer != (wake.state == "scheduled")
        || !matches!(wake.state.as_str(), "scheduled" | "starting")
    {
        return Err(error("wake binding invalid"));
    }
    if timer
        && wake
            .next_due_ms
            .is_none_or(|due| due <= wake.created_at_ms || due > i64::MAX as u64)
    {
        return Err(error("timer requires a finite future due time"));
    }
    crate::secret_redaction::redact_json_secrets(&mut wake.detail);
    wake.summary = crate::secret_redaction::redact_secrets(&wake.summary).into_owned();
    if encode(&wake.detail)?.len() > DETAIL_LIMIT {
        return Err(error("wake detail limit"));
    }
    let active: i64 = tx.query_row("SELECT count(*) FROM agent_wakes WHERE room_id=?1 AND agent_id=?2 AND json_extract(payload,'$.state') IN ('scheduled','starting','running','cancelling')",params![t.room_id,t.agent_id],|r|r.get(0)).map_err(sql)?;
    // Finished-but-unhandled sources still reserve capacity. Counting
    // inbox attribution survives finished-wake/receipt retention.
    let unhandled: i64 = tx.query_row("SELECT count(DISTINCT source_id) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND (NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('handled','expired','failed')) AND json_valid(payload) AND json_extract(payload,'$.kind') != 'message' AND (json_extract(payload,'$.payload.wake_id') IS NOT NULL OR json_extract(payload,'$.payload.public_answer.wake_id') IS NOT NULL) AND NOT EXISTS(SELECT 1 FROM agent_wakes w WHERE w.id=agent_inbox.source_id AND json_extract(w.payload,'$.state') IN ('scheduled','starting','running','cancelling'))", params![t.room_id,t.agent_id], |r| r.get(0)).map_err(sql)?;
    if active + unhandled >= MAX_ACTIVE_WAKES {
        return Err(error(
            "wake limit reached; handle outstanding wake events or cancel an armed wake first",
        ));
    }
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_wakes WHERE id=?1)",
            [&wake.id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if exists {
        return Err(error("wake identity conflict"));
    }
    wake.verified_at_ms = None;
    t.obligations.push(AgentObligation {
        id: wake.id.clone(),
        kind: wake.kind.clone(),
        resource_id: Some(wake.id.clone()),
        completion_task_id: None,
        status: "open".into(),
        // A supervised or driver-confirmed source is an intent until its receipt.
        dispatch_state: if timer { "accepted" } else { "intent" }.into(),
    });
    let registration = Registration {
        id: wake.registration_id.clone(),
        task_id: t.task_id.clone(),
        source_id: wake.id.clone(),
        obligation_id: Some(wake.id.clone()),
        source_cursor: 0,
        live: true,
        peer: false,
    };
    tx.execute(
        "INSERT INTO agent_registrations VALUES(?1,?2,?3)",
        params![
            registration.id,
            registration.task_id,
            encode(&registration)?
        ],
    )
    .map_err(sql)?;
    t.revision += 1;
    save(tx, &t)?;
    save_wake(tx, &wake)?;
    tx.execute(
        "INSERT INTO agent_wake_prompts(wake_id,prompt_id) VALUES(?1,?2) ON CONFLICT(wake_id) DO UPDATE SET prompt_id=excluded.prompt_id",
        params![wake.id, prompt],
    )
    .map_err(sql)?;
    retain_finished(tx, &wake.room_id, &wake.agent_id)?;
    Ok(Outcome::Wakes(vec![wake]))
}

/// Whether `wake_id` was armed during `prompt` (falls back to `task_id == prompt` for rows
/// written before `agent_wake_prompts` existed).
pub fn wake_armed_in_prompt(
    tx: &Transaction<'_>,
    wake_id: &str,
    task_id: &str,
    prompt: &str,
) -> Result<bool, DaemonError> {
    let stored: Option<String> = tx
        .query_row(
            "SELECT prompt_id FROM agent_wake_prompts WHERE wake_id=?1",
            [wake_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ok(match stored {
        Some(recorded) => recorded == prompt,
        None => task_id == prompt,
    })
}

/// Moves a `starting` source to `running` on its supervisor or driver
/// receipt. A delayed receipt confirms an already authorized source retained
/// by this exact wait, never a new one; a watched process qualifies only
/// through its leased binding.
fn confirm_start(
    tx: &Transaction<'_>,
    wake: &mut AgentWake,
    leased_only: bool,
    now: u64,
) -> Result<(), DaemonError> {
    if wake.state != "starting" {
        return Err(error("wake start receipt does not match its intent"));
    }
    let mut t = load(tx, &wake.task_id)?;
    let retained_wait = t.state == ExecutionState::Waiting
        && t.wait
            .as_ref()
            .is_some_and(|wait| wait.registration_ids.contains(&wake.registration_id))
        && (!leased_only
            || tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_leased_wake_bindings WHERE id=?1)",
                    [&wake.id],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql)?);
    let blocked_question =
        !leased_only && t.state == ExecutionState::Blocked && wake.kind == "interaction";
    if t.state != ExecutionState::Working && !retained_wait && !blocked_question {
        return Err(error(
            "wake start authority ended; physical cancellation must settle",
        ));
    }
    if let Some(o) = t.obligations.iter_mut().find(|o| o.id == wake.id) {
        o.dispatch_state = "accepted".into();
    }
    t.revision += 1;
    save(tx, &t)?;
    wake.state = "running".into();
    wake.verified_at_ms = Some(now);
    save_wake(tx, wake)
}

/// Whether the wake row `id` still exists and is non-terminal (`scheduled`, `starting`, `running`,
/// or `cancelling`). Finished-wake retention can drop old terminal rows from `agent_wakes`, so a
/// missing row also means its watch is gone.
pub fn wake_is_live(tx: &Transaction<'_>, id: &str) -> Result<bool, DaemonError> {
    let payload: Option<String> = tx
        .query_row("SELECT payload FROM agent_wakes WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sql)?;
    let Some(payload) = payload else {
        return Ok(false);
    };
    let wake: AgentWake = decode(&payload)?;
    Ok(!terminal(&wake))
}

/// A cancelled task cancels its wakes; so does a Stop of a Done task for the work it retained.
fn stop_cancels_wake(task: &AgentTaskExecution, wake: &str) -> bool {
    task.state == ExecutionState::Cancelled
        || (task.state == ExecutionState::Done
            && task
                .obligations
                .iter()
                .any(|o| o.id == wake && o.dispatch_state == "cancel_requested"))
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    match op {
        Operation::CreateWake {
            task,
            prompt,
            mut wake,
        } => {
            if !matches!(wake.kind.as_str(), "timer" | "process") {
                return Err(error("wake binding invalid"));
            }
            wake.state = if wake.kind == "timer" {
                "scheduled"
            } else {
                "starting"
            }
            .into();
            arm(tx, &task, &prompt, wake)
        }
        Operation::ArmWake { task, prompt, wake } => arm(tx, &task, &prompt, *wake),
        Operation::VerifyWakes { now } => {
            let mut verified = vec![];
            for mut wake in wakes_in(tx, &["scheduled"])? {
                if wake.verified_at_ms.is_none() {
                    wake.verified_at_ms = Some(now);
                    save_wake(tx, &wake)?;
                    verified.push(wake);
                }
            }
            Ok(Outcome::Wakes(verified))
        }
        Operation::FireWakes { now } => {
            let mut fired = vec![];
            for mut wake in wakes_in(tx, &["scheduled"])? {
                let Some(due) = wake.next_due_ms.filter(|due| *due <= now) else {
                    continue;
                };
                // A full/corrupt recipient never rolls back another timer.
                // Keep its original due time and occurrence retryable.
                tx.execute_batch("SAVEPOINT wake_fire").map_err(sql)?;
                match fire_one(tx, wake.clone(), due, now) {
                    Ok(result) => {
                        tx.execute_batch("RELEASE wake_fire").map_err(sql)?;
                        fired.extend(result);
                    }
                    Err(_) => {
                        tx.execute_batch("ROLLBACK TO wake_fire; RELEASE wake_fire")
                            .map_err(sql)?;
                        if wake.last_delivery.as_deref() != Some("backpressured") {
                            wake.last_delivery = Some("backpressured".into());
                            save_wake(tx, &wake)?;
                            fired.push(wake);
                        }
                    }
                }
            }
            Ok(Outcome::Wakes(fired))
        }
        Operation::WakeVerified { id, now } => {
            let mut wake = load_wake(tx, &id)?;
            confirm_start(tx, &mut wake, false, now)?;
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::ProcessStarted { id, pid, now } => {
            let mut wake = load_wake(tx, &id)?;
            if pid <= 1 {
                return Err(error("process start receipt does not match its intent"));
            }
            wake.pid = Some(pid);
            confirm_start(tx, &mut wake, true, now)?;
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::ProcessMatched { id, line, now } => {
            let mut wake = load_wake(tx, &id)?;
            // One occurrence per armed condition; rearming is explicit.
            if wake.state != "running" || wake.matched_at_ms.is_some() {
                return Ok(Outcome::Wakes(vec![]));
            }
            wake.matched_at_ms = Some(now);
            let confinement = wake.detail["confinement"].as_str().unwrap_or("confined");
            let mut matched = occurrence(
                &wake.room_id,
                &wake.agent_id,
                &wake.id,
                &format!("{}-match", wake.id),
                "process_output_matched",
                serde_json::json!({"task_id":wake.task_id,"wake_id":wake.id,"kind":"process","label":wake.label,"match_text":wake.match_text,"line":line,"confinement":confinement}),
            );
            if load(tx, &wake.task_id)?.state == ExecutionState::Done {
                matched.payload["after_turn"] = true.into();
            }
            let e = event(tx, matched)?;
            record_fire(tx, &mut wake, &e, now)?;
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::ProcessExited {
            id,
            exit_code,
            tail,
            now,
        } => settle_process_exit(tx, id, exit_code, tail, now, false),
        Operation::ProcessTimedOut {
            id,
            exit_code,
            tail,
            now,
        } => settle_process_exit(tx, id, exit_code, tail, now, true),
        Operation::WakeOccurred {
            id,
            occurrence: occurrence_id,
            kind,
            payload,
            summary,
            end,
            now,
        } => {
            let mut wake = load_wake(tx, &id)?;
            if kind.is_empty() || LEDGER_KINDS.contains(&kind.as_str()) {
                return Err(error("occurrence kind is reserved for the ledger"));
            }
            if terminal(&wake) {
                return Ok(Outcome::Wakes(vec![]));
            }
            if wake.kind == "interaction"
                && kind == "interaction_resolved"
                && payload["status"] == "answered"
                && wake.next_due_ms.is_some_and(|deadline| deadline <= now)
            {
                return Err(error("question deadline elapsed"));
            }
            if let Some(summary) = summary {
                if summary.len() > SUMMARY_LIMIT {
                    return Err(error("wake summary limit"));
                }
                wake.summary = crate::secret_redaction::redact_secrets(&summary).into_owned();
            }
            // Row 868: a driver's command end carries its exit code, read on the wake like a
            // watched process's.
            if let Some(code) = payload["exit_code"]
                .as_i64()
                .and_then(|c| i32::try_from(c).ok())
            {
                wake.exit_code = Some(code);
            }
            let mut payload = match payload {
                serde_json::Value::Object(fields) => fields,
                other => serde_json::Map::from_iter([("detail".to_owned(), other)]),
            };
            payload.insert("task_id".into(), wake.task_id.clone().into());
            payload.insert("wake_id".into(), wake.id.clone().into());
            payload.insert("kind".into(), wake.kind.clone().into());
            payload.insert("label".into(), wake.label.clone().into());
            let payload = serde_json::Value::Object(payload);
            let Some(end) = end else {
                // A replayed occurrence is one admission.
                let seen: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4)", params![wake.room_id,wake.agent_id,wake.id,occurrence_id], |r| r.get(0)).map_err(sql)?;
                if wake.state != "running" || seen {
                    return Ok(Outcome::Wakes(vec![]));
                }
                let e = event(
                    tx,
                    occurrence(
                        &wake.room_id,
                        &wake.agent_id,
                        &wake.id,
                        &occurrence_id,
                        &kind,
                        payload,
                    ),
                )?;
                record_fire(tx, &mut wake, &e, now)?;
                return Ok(Outcome::Wakes(vec![wake]));
            };
            if wake.state == "cancelling" && end != WakeEnd::Lost {
                let mut t = load(tx, &wake.task_id)?;
                if let Some(o) = t.obligations.iter_mut().find(|o| o.id == id) {
                    o.status = "cancelled".into();
                    o.dispatch_state = "cancelled".into();
                }
                t.revision += 1;
                save(tx, &t)?;
                cancel_settle(tx, &mut wake, now)?;
                let mut t = load(tx, &wake.task_id)?;
                if wake.detail[CANCEL_ASKED_BY_OWNER] == true {
                    handle_cancel_receipt(tx, &wake)?;
                    if super::settled_waits::close_if_last_owner_cancel(tx, &mut t)? {
                        t.revision += 1;
                        save(tx, &t)?;
                        mark_owner_wait_closed(&mut wake);
                    }
                    record_owner_cancel_work_notice(tx, &wake)?;
                } else if t.state != ExecutionState::Waiting
                    || wake.detail[CANCEL_ASKED_BY_AGENT] == true
                {
                    handle_cancel_receipt(tx, &wake)?;
                }
                return Ok(Outcome::Wakes(vec![wake]));
            }
            wake.next_due_ms = None;
            wake.state = if end == WakeEnd::Lost {
                "lost"
            } else {
                "exited"
            }
            .into();
            let mut payload = payload;
            payload["end"] = match end {
                WakeEnd::Succeeded => "succeeded",
                WakeEnd::Failed => "failed",
                WakeEnd::Unknown => "unknown",
                WakeEnd::Lost => "lost",
            }
            .into();
            settle_source(
                tx,
                &mut wake,
                occurrence_id,
                end == WakeEnd::Succeeded,
                payload,
                now,
                true,
            )?;
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::CancelOwnerWake { id, room, owner } => {
            let mut wake = load_wake(tx, &id)?;
            let mut task = load(tx, &wake.task_id)?;
            if wake.room_id != room
                || task.room_id != room
                || task.owner_user_id != owner
                || owner.is_empty()
            {
                return Err(error("stale or foreign owner wake cancellation"));
            }
            if terminal(&wake) && wake.state != "cancelled" {
                return Err(DaemonError::MachineRequest {
                    code: WAIT_ALREADY_ENDED_CODE.into(),
                    message: format!(
                        "{} already ended as {}; reload its current state",
                        wake.kind, wake.state
                    ),
                });
            }
            // Row 868 + Row 3029: the person ending one wait source never starts a turn by itself.
            // A physical source (watched process or placed job) settles on supervisor exit
            // confirmation; any non-physical source settles right here with its cancel receipt
            // handled, `notice = true` for the agent's next turn, and closes the wait quietly if
            // no other live source remains on a non-goal wait.
            let mut notice = task.state != ExecutionState::Waiting;
            if !terminal(&wake) && wake.state != "cancelling" {
                // A watched process or placed job settles once its supervisor confirms exit.
                let physical = wake.state != "scheduled"
                    && (wake.kind == "process"
                        || (wake.kind == "job"
                            && super::leased_processes::read_wake_binding(tx, &id)?.is_some()));
                if physical {
                    wake.state = "cancelling".into();
                    if task.state == ExecutionState::Waiting
                        && (wake.detail.is_null() || wake.detail.is_object())
                    {
                        wake.detail[CANCEL_ASKED_BY_OWNER] = true.into();
                    }
                    save_wake(tx, &wake)?;
                    retire_process_matches(tx, &mut wake)?;
                    if let Some(obligation) = task.obligations.iter_mut().find(|o| o.id == id) {
                        obligation.dispatch_state = "cancel_requested".into();
                    }
                } else {
                    // Work a non-waiting turn left running is the person's to stop without waking
                    // the agent: the cancel is on the retained obligation before the source
                    // settles, so the settlement tells no one.
                    if task.state != ExecutionState::Waiting {
                        if let Some(o) = task
                            .obligations
                            .iter_mut()
                            .find(|o| o.id == id && o.outlives_turn())
                        {
                            o.dispatch_state = "cancel_requested".into();
                            task.revision += 1;
                            save(tx, &task)?;
                        }
                    }
                    cancel_settle(tx, &mut wake, crate::session::unix_epoch_ms())?;
                    task = load(tx, &wake.task_id)?;
                    if let Some(obligation) = task.obligations.iter_mut().find(|o| o.id == id) {
                        obligation.status = "cancelled".into();
                        obligation.dispatch_state = "cancelled".into();
                    }
                    handle_cancel_receipt(tx, &wake)?;
                    notice = true;
                    if super::settled_waits::close_if_last_owner_cancel(tx, &mut task)? {
                        mark_owner_wait_closed(&mut wake);
                    }
                }
                task.revision += 1;
                save(tx, &task)?;
            }
            Ok(Outcome::OwnerCancelled {
                wakes: vec![wake],
                notice,
            })
        }
        Operation::CancelWake {
            id,
            task,
            prompt,
            pending,
        } => {
            let mut wake = load_wake(tx, &id)?;
            let caller = load(tx, &task)?;
            let mut t = load(tx, &wake.task_id)?;
            if let Some(prompt) = &prompt {
                current_source(&caller, prompt, &wake.kind)?;
                // A fresh user turn is its own task. It may cancel a retained
                // source of this same agent, without taking over that task.
                if caller.room_id != t.room_id
                    || caller.agent_id != t.agent_id
                    || caller.owner_user_id.is_empty()
                    || caller.owner_user_id != t.owner_user_id
                {
                    return Err(error(
                        "wake cancellation requires the owning agent and room",
                    ));
                }
            } else if caller.task_id != wake.task_id || !stop_cancels_wake(&t, &id) {
                return Err(error(
                    "only the owning turn or cancelling the agent's work cancels a wake",
                ));
            }
            if terminal(&wake) {
                // A02-S04: an ended source has nothing to stop, but task
                // cancellation still settles an obligation left unresolved
                // (a fire the task never handled).
                if prompt.is_none() {
                    if let Some(o) = t.obligations.iter_mut().find(|o| {
                        o.id == id && matches!(o.status.as_str(), "open" | "settling" | "failed")
                    }) {
                        o.status = "cancelled".into();
                        t.revision += 1;
                        save(tx, &t)?;
                    }
                }
                return Ok(Outcome::Wakes(vec![wake]));
            }
            // A watched process always settles on its physical exit.
            if pending || wake.kind == "process" {
                if wake.state == "scheduled" {
                    return Err(error("a scheduled wake has nothing to stop physically"));
                }
                // A stop request cannot settle an executing resource.
                wake.state = "cancelling".into();
                if prompt.is_some()
                    && wake.kind == "process"
                    && (wake.detail.is_null() || wake.detail.is_object())
                {
                    wake.detail[CANCEL_ASKED_BY_AGENT] = true.into();
                }
                if let Some(o) = t.obligations.iter_mut().find(|o| o.id == id) {
                    o.dispatch_state = "cancel_requested".into();
                }
                t.revision += 1;
                save(tx, &t)?;
                save_wake(tx, &wake)?;
                retire_process_matches(tx, &mut wake)?;
                return Ok(Outcome::Wakes(vec![wake]));
            }
            wake.state = "cancelled".into();
            wake.next_due_ms = None;
            match prompt {
                Some(_) => {
                    if let Some(o) = t.obligations.iter_mut().find(|o| o.id == id) {
                        o.status = "cancelled".into();
                    }
                    t.revision += 1;
                    save(tx, &t)?;
                    // Invalidate the original wait through its normal source
                    // outcome. Otherwise a successor cancels the clock while
                    // leaving the owning task asleep on its dead registration.
                    cancel_settle(tx, &mut wake, crate::session::unix_epoch_ms())?;
                    // The agent asked for this cancellation, from its own turn or a later
                    // one (row 470), so its receipt needs no handling and starts no turn.
                    handle_cancel_receipt(tx, &wake)?;
                }
                None => {
                    if !stop_cancels_wake(&t, &id) {
                        return Err(error(
                            "only the owning turn or cancelling the agent's work cancels a wake",
                        ));
                    }
                    cancel_settle(tx, &mut wake, crate::session::unix_epoch_ms())?;
                }
            }
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::SettleSupersededWake { id } => {
            let mut wake = load_wake(tx, &id)?;
            if terminal(&wake) {
                return Ok(Outcome::Wakes(vec![wake]));
            }
            let now = crate::session::unix_epoch_ms();
            let mut t = load(tx, &wake.task_id)?;
            if let Some(o) = t.obligations.iter_mut().find(|o| o.id == id) {
                o.status = "cancelled".into();
            }
            t.revision += 1;
            save(tx, &t)?;
            cancel_settle(tx, &mut wake, now)?;
            handle_cancel_receipt(tx, &wake)?;
            let mut t = load(tx, &wake.task_id)?;
            if super::settled_waits::finish(tx, &mut t, now, None)? {
                t.revision += 1;
                save(tx, &t)?;
            }
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::CancelOwnerWait {
            task,
            room,
            owner,
            started_at_ms,
        } => {
            let mut t = load(tx, &task)?;
            if t.room_id != room || t.owner_user_id != owner || owner.is_empty() {
                return Err(error("stale or foreign owner wait cancellation"));
            }
            let wait = match &t.wait {
                Some(wait)
                    if t.state == ExecutionState::Waiting
                        && wait.started_at_ms == started_at_ms =>
                {
                    wait.clone()
                }
                _ => {
                    // Row 1256 / 2725: detached wakes (live timers/processes on any non-Waiting
                    // task, matching `detached_wakes` in agent_liveness.rs) project
                    // `wait_started_at_ms = wake.created_at_ms`; allow CancelOwnerWait to cancel
                    // matching live detached wakes cleanly without rejecting with stale wait or
                    // disturbing sub-agent/delegate obligations.
                    if t.state != ExecutionState::Waiting && t.goal.is_none() {
                        let mut q = tx
                            .prepare(
                                "SELECT payload FROM agent_wakes WHERE task_id=?1 ORDER BY rowid",
                            )
                            .map_err(sql)?;
                        let rows: Vec<AgentWake> = q
                            .query_map([&t.task_id], |r| r.get::<_, String>(0))
                            .map_err(sql)?
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(sql)?
                            .into_iter()
                            .map(|raw| decode(&raw))
                            .collect::<Result<Vec<_>, _>>()?;
                        let mut matching: Vec<AgentWake> = rows
                            .into_iter()
                            .filter(|w| {
                                !terminal(w)
                                    && w.state != "cancelling"
                                    && !matches!(w.kind.as_str(), "owner_wait" | "interaction")
                                    && w.created_at_ms == started_at_ms
                            })
                            .collect();
                        if !matching.is_empty() {
                            let now = crate::session::unix_epoch_ms();
                            for wake in &mut matching {
                                let physical = wake.state != "scheduled"
                                    && (wake.kind == "process"
                                        || (wake.kind == "job"
                                            && super::leased_processes::read_wake_binding(
                                                tx, &wake.id,
                                            )?
                                            .is_some()));
                                if physical {
                                    wake.state = "cancelling".into();
                                    save_wake(tx, wake)?;
                                    retire_process_matches(tx, wake)?;
                                } else {
                                    if let Some(o) = t
                                        .obligations
                                        .iter_mut()
                                        .find(|o| o.id == wake.id && o.outlives_turn())
                                    {
                                        o.dispatch_state = "cancel_requested".into();
                                    }
                                    cancel_settle(tx, wake, now)?;
                                    handle_cancel_receipt(tx, wake)?;
                                }
                                if let Some(obligation) =
                                    t.obligations.iter_mut().find(|o| o.id == wake.id)
                                {
                                    if physical {
                                        obligation.dispatch_state = "cancel_requested".into();
                                    } else {
                                        obligation.status = "cancelled".into();
                                        obligation.dispatch_state = "cancelled".into();
                                    }
                                }
                            }
                            t.revision += 1;
                            save(tx, &t)?;
                            return Ok(Outcome::OwnerCancelled {
                                wakes: matching,
                                notice: true,
                            });
                        }
                    }
                    return Err(DaemonError::MachineRequest {
                        code: WAIT_ALREADY_ENDED_CODE.into(),
                        message: "the wait has already ended; reload its current state".into(),
                    });
                }
            };
            if t.goal.is_some() {
                return Err(error(
                    "a goal's wait ends with its goal; stop the goal instead",
                ));
            }
            // Dead registrations are what keep the sources' last outcomes from waking the agent.
            // Include already-dead registrations named by this wait too so a watch that ended (and
            // may already have been purged from `agent_wakes`) still cancels its obligation.
            let mut sources = Vec::new();
            let mut wait_obligations = Vec::new();
            for mut reg in registrations(tx, &t.task_id)? {
                if !wait.registration_ids.contains(&reg.id) {
                    continue;
                }
                if reg.live {
                    reg.live = false;
                    tx.execute(
                        "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                        params![reg.id, encode(&reg)?],
                    )
                    .map_err(sql)?;
                }
                if let Some(oid) = reg.obligation_id {
                    wait_obligations.push(oid);
                }
                sources.push(reg.source_id);
            }
            for o in &mut t.obligations {
                if !o.requires_resolution() {
                    continue;
                }
                let in_wait = wait_obligations.iter().any(|id| id == &o.id)
                    || wait
                        .registration_ids
                        .iter()
                        .any(|id| id == &format!("completion-{}", o.id))
                    || o.completion_source()
                        .is_some_and(|s| sources.iter().any(|x| x == s));
                let stale_source =
                    o.status != "open" || (o.reports_after_turn() && !wake_is_live(tx, &o.id)?);
                if in_wait || stale_source {
                    o.status = "cancelled".into();
                    o.dispatch_state = "cancelled".into();
                }
            }
            if t.obligations
                .iter()
                .any(AgentObligation::requires_resolution)
            {
                return Err(DaemonError::MachineRequest {
                    code: WAIT_HAS_OTHER_OPEN_WORK_CODE.into(),
                    message: "the agent has other open work; cancel the agent's work to end it"
                        .into(),
                });
            }
            super::settled_waits::close(tx, &mut t, CANCELLED_WAIT_REASON.into())?;
            t.revision += 1;
            save(tx, &t)?;
            let now = crate::session::unix_epoch_ms();
            let mut stopped = Vec::new();
            for source in sources {
                let Ok(mut wake) = load_wake(tx, &source) else {
                    continue;
                };
                if terminal(&wake) {
                    continue;
                }
                if wake.kind == "process" {
                    // A watched process settles on its physical exit.
                    wake.state = "cancelling".into();
                    save_wake(tx, &wake)?;
                    retire_process_matches(tx, &mut wake)?;
                } else {
                    cancel_settle(tx, &mut wake, now)?;
                }
                stopped.push(wake);
            }
            // The wait itself ended and its registrations are dead: no yield hears the cancel.
            Ok(Outcome::OwnerCancelled {
                wakes: stopped,
                notice: true,
            })
        }
        Operation::WakeAlerted { id, sequence } => {
            let mut wake = load_wake(tx, &id)?;
            super::wake_receipts::alerted(tx, &id, sequence)?;
            if wake.last_sequence == Some(sequence) {
                wake.alerted_sequence = Some(sequence);
            }
            save_wake(tx, &wake)?;
            Ok(Outcome::Wakes(vec![wake]))
        }
        Operation::RetireWakes {
            room,
            agent,
            now,
            deadline,
        } => {
            let removed = |r: &str, a: &str| r == room && agent.as_deref().is_none_or(|x| x == a);
            // The recipient is going away, or its time limit ended, so its tasks can never progress.
            for mut t in room_tasks(tx, &room, agent.as_deref())? {
                if removed(&t.room_id, &t.agent_id) {
                    if matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled) {
                        match registrations(tx, &t.task_id) {
                            Ok(regs) => {
                                for mut reg in regs {
                                    if reg.live {
                                        reg.live = false;
                                        tx.execute(
                                            "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                                            params![reg.id, encode(&reg)?],
                                        )
                                        .map_err(sql)?;
                                    }
                                }
                            }
                            Err(_) => {
                                quarantine::registrations(tx, &t.task_id)?;
                                tx.execute(
                                    "DELETE FROM agent_registration_labels WHERE registration_id IN (SELECT id FROM agent_registrations WHERE task_id=?1)",
                                    [&t.task_id],
                                )
                                .map_err(sql)?;
                                tx.execute(
                                    "DELETE FROM agent_registrations WHERE task_id=?1",
                                    [&t.task_id],
                                )
                                .map_err(sql)?;
                            }
                        }
                        continue;
                    }
                    let reason = if deadline {
                        super::supervision::CancelReason::Deadline
                    } else {
                        super::supervision::CancelReason::Owner
                    };
                    super::supervision::cancel_intent(tx, &mut t, reason)?;
                    if !deadline {
                        t.reason = super::ROOM_ENDED_OR_AGENT_REMOVED_REASON.into();
                    }
                    t.revision += 1;
                    save(tx, &t)?;
                }
            }
            let mut retired = vec![];
            for mut wake in wakes_in(tx, ARMED)? {
                if !removed(&wake.room_id, &wake.agent_id) {
                    continue;
                }
                if wake.state == "scheduled" {
                    cancel_settle(tx, &mut wake, now)?;
                } else {
                    if wake.state != "cancelling" {
                        wake.state = "cancelling".into();
                        save_wake(tx, &wake)?;
                    }
                    retire_process_matches(tx, &mut wake)?;
                }
                retired.push(wake);
            }
            // Settle unresolved deliveries, including in-flight attempts, before
            // the timeout sweep can create a Blocked task for a removed recipient.
            let mut q = tx.prepare("SELECT agent_id,sequence FROM agent_inbox WHERE room_id=?1 AND (json_extract(payload,'$.state') IN ('pending','submitting','uncertain','blocked') OR json_extract(payload,'$.reply_requested')=1)").map_err(sql)?;
            let unsettled = q
                .query_map([&room], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })
                .map_err(sql)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql)?;
            drop(q);
            for (a, seq) in unsettled.into_iter().filter(|(a, _)| removed(&room, a)) {
                let seq = u64::try_from(seq).map_err(|_| error("corrupt inbox sequence"))?;
                let mut e = get_event(tx, &room, &a, seq)?;
                if matches!(
                    e.state.as_str(),
                    "pending" | "submitting" | "uncertain" | "blocked"
                ) {
                    e.state = "expired".into();
                    save_event(tx, &e)?;
                    record_delivery(tx, &e)?;
                }
                super::replies::recipient_removed(tx, &e, now)?;
            }
            Ok(Outcome::Wakes(retired))
        }
        _ => Err(error("invalid wake operation")),
    }
}

/// Mirrors the inbox receipt of a wake's latest occurrence onto the wake.
pub fn record_delivery(tx: &Transaction<'_>, e: &InboxEvent) -> Result<(), DaemonError> {
    let now = crate::session::unix_epoch_ms();
    super::wake_receipts::delivery(tx, e, now)?;
    let payload:Option<String>=tx.query_row("SELECT payload FROM agent_wakes WHERE room_id=?1 AND agent_id=?2 AND id=?3 AND json_extract(payload,'$.last_sequence')=?4",params![e.room_id,e.agent_id,e.source_id,sql_integer(e.sequence)?],|r|r.get(0)).optional().map_err(sql)?;
    let Some(payload) = payload else {
        return Ok(());
    };
    let mut wake: AgentWake = decode(&payload)?;
    wake.last_delivery = Some(e.state.clone());
    if matches!(e.state.as_str(), "accepted" | "acknowledged" | "handled") {
        wake.last_delivered_at_ms.get_or_insert(now);
    }
    if matches!(e.state.as_str(), "acknowledged" | "handled") {
        wake.last_acknowledged_at_ms.get_or_insert(now);
    }
    save_wake(tx, &wake)
}

fn settle_process_exit(
    tx: &Transaction<'_>,
    id: String,
    exit_code: Option<i32>,
    tail: String,
    now: u64,
    timed_out: bool,
) -> Result<Outcome, DaemonError> {
    let mut wake = load_wake(tx, &id)?;
    if terminal(&wake) {
        return Ok(Outcome::Wakes(vec![]));
    }
    if wake.state == "cancelling" && exit_code.is_some() {
        let mut t = load(tx, &wake.task_id)?;
        if let Some(o) = t.obligations.iter_mut().find(|o| o.id == id) {
            o.status = "cancelled".into();
            o.dispatch_state = "cancelled".into();
        }
        t.revision += 1;
        save(tx, &t)?;
        wake.exit_code = exit_code;
        cancel_settle(tx, &mut wake, now)?;
        let mut t = load(tx, &wake.task_id)?;
        // Row 868 + Row 3029: a stop someone asked for ends the wait source without starting a
        // turn (whether other sources remain or this was the last source of a non-goal wait), or
        // when no yield waits on it, or when the agent asked for the stop itself (row 1738).
        if wake.detail[CANCEL_ASKED_BY_OWNER] == true {
            handle_cancel_receipt(tx, &wake)?;
            if super::settled_waits::close_if_last_owner_cancel(tx, &mut t)? {
                t.revision += 1;
                save(tx, &t)?;
                mark_owner_wait_closed(&mut wake);
            }
            record_owner_cancel_work_notice(tx, &wake)?;
        } else if t.state != ExecutionState::Waiting || wake.detail[CANCEL_ASKED_BY_AGENT] == true {
            handle_cancel_receipt(tx, &wake)?;
        }
        return Ok(Outcome::Wakes(vec![wake]));
    }
    wake.state = if exit_code.is_some() {
        "exited"
    } else {
        "lost"
    }
    .into();
    wake.exit_code = exit_code;
    let confinement = wake.detail["confinement"].as_str().unwrap_or("confined");
    let mut answer = serde_json::json!({
        "wake_id": wake.id,
        "kind": "process",
        "label": wake.label,
        "exit_code": exit_code,
        "process_lost": exit_code.is_none(),
        "output_tail": tail,
        "confinement": confinement,
    });
    if timed_out {
        answer["timed_out"] = serde_json::Value::Bool(true);
    }
    settle_source(
        tx,
        &mut wake,
        format!("{id}-exit"),
        !timed_out && exit_code == Some(0),
        answer,
        now,
        true,
    )?;
    Ok(Outcome::Wakes(vec![wake]))
}
