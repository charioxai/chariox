//! Row 599: an agent that started a run and follows it is woken once by the run's end, either by
//! the run's notification or by its start's receipt. One durable decision per agent and run end
//! says which: each side claims it in its own writer commit, and the first claim holds.
use rusqlite::{params, Connection, OptionalExtension, Transaction};

const NOTIFICATION: &str = "notification";
const RECEIPT: &str = "receipt";

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_run_end_wakes (
          room_id TEXT NOT NULL, agent_id TEXT NOT NULL, run_id TEXT NOT NULL,
          wake TEXT NOT NULL, claimed_at_ms INTEGER NOT NULL,
          PRIMARY KEY(room_id,agent_id,run_id));",
    )
}

/// The subscriptions of `agent` in `room` that carry a notification of `run`'s end not yet
/// admitted as its prompt: the occurrence is in transit, neither paused nor parked.
pub(super) fn in_transit(
    db: &Connection,
    room: &str,
    agent: &str,
    run: &str,
    now: u64,
) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT s.automation_id FROM app_outbox o JOIN app_automations s
           ON s.automation_id=o.automation_id AND s.source_kind='workflow_completion'
         WHERE o.source_kind='workflow_completion' AND o.occurrence_id=?3
           AND o.state IN ('retryable','accepted') AND o.expires_at_ms>?4
           AND o.queued_prompt_id IS NULL AND s.status='active'
           AND json_extract(s.notification_json,'$.target_kind')='agent'
           AND json_extract(s.notification_json,'$.session_id')=?1
           AND json_extract(s.notification_json,'$.endpoint_id')=?2
           AND NOT EXISTS(SELECT 1 FROM notification_subscription_settings x
             WHERE x.subscription_id=s.automation_id AND (x.paused<>0 OR x.parked_reason IS NOT NULL))",
    )?
    .query_map(params![room, agent, run, now as i64], |row| row.get(0))?
    .collect()
}

/// Whether `agent`'s notification of `run`'s end was admitted as its prompt or steered into its
/// turn: that admission is what woke it.
pub(crate) fn notification_admitted(
    db: &Connection,
    room: &str,
    agent: &str,
    run: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_outbox o JOIN app_automations s
           ON s.automation_id=o.automation_id AND s.source_kind='workflow_completion'
         WHERE o.source_kind='workflow_completion' AND o.occurrence_id=?3
           AND o.queued_session_id=?1 AND o.queued_prompt_id IS NOT NULL
           AND json_extract(s.notification_json,'$.target_kind')='agent'
           AND json_extract(s.notification_json,'$.session_id')=?1
           AND json_extract(s.notification_json,'$.endpoint_id')=?2)",
        params![room, agent, run],
        |row| row.get(0),
    )
}

/// The run end a receipt's not yet admitted notification would wake its agent for.
struct NotifiedRunEnd {
    room: String,
    agent: String,
    run: String,
    subscription: String,
}

/// The agent and run end a receipt's not yet admitted notification would wake.
fn notified_run_end(
    tx: &Transaction<'_>,
    receipt_id: &str,
) -> rusqlite::Result<Option<NotifiedRunEnd>> {
    tx.query_row(
        "SELECT json_extract(s.notification_json,'$.session_id'),
                json_extract(s.notification_json,'$.endpoint_id'), o.occurrence_id, o.automation_id
         FROM app_outbox o JOIN app_automations s
           ON s.automation_id=o.automation_id AND s.source_kind='workflow_completion'
         WHERE o.receipt_id=?1 AND o.source_kind='workflow_completion'
           AND o.state IN ('accepted','retryable') AND o.queued_prompt_id IS NULL
           AND json_extract(s.notification_json,'$.target_kind')='agent'",
        [receipt_id],
        |row| {
            Ok(NotifiedRunEnd {
                room: row.get(0)?,
                agent: row.get(1)?,
                run: row.get(2)?,
                subscription: row.get(3)?,
            })
        },
    )
    .optional()
}

/// Claims the wake of `(room, agent, run)` for `wake` unless the other side holds it; returns
/// the holder.
fn claim(
    tx: &Transaction<'_>,
    (room, agent, run): (&str, &str, &str),
    wake: &str,
    now: u64,
) -> rusqlite::Result<String> {
    tx.execute(
        "INSERT INTO agent_run_end_wakes VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
        params![room, agent, run, wake, now as i64],
    )?;
    tx.query_row(
        "SELECT wake FROM agent_run_end_wakes WHERE room_id=?1 AND agent_id=?2 AND run_id=?3",
        params![room, agent, run],
        |row| row.get(0),
    )
}

/// Before the router admits the notification of `receipt_id`: true when it may wake the agent.
/// When the start's receipt already woke it, the occurrence is delivered without a prompt, and
/// its row in the agent's inbox, written by the router before this claim, ends handled with its
/// payload: the receipt told the agent, the row keeps what the notification carried.
pub(super) fn claim_for_notification(
    tx: &Transaction<'_>,
    receipt_id: &str,
    now: u64,
) -> rusqlite::Result<bool> {
    let Some(end) = notified_run_end(tx, receipt_id)? else {
        return Ok(true);
    };
    if claim(tx, (&end.room, &end.agent, &end.run), NOTIFICATION, now)? == NOTIFICATION {
        return Ok(true);
    }
    tx.execute(
        "UPDATE app_outbox SET state='delivered' WHERE receipt_id=?1
           AND state IN ('accepted','retryable') AND queued_prompt_id IS NULL",
        [receipt_id],
    )?;
    tx.execute(
        "UPDATE agent_inbox SET payload=json_set(payload,'$.state','handled')
         WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4
           AND json_extract(payload,'$.kind')='notification'
           AND json_extract(payload,'$.state')='accepted'",
        params![end.room, end.agent, end.subscription, end.run],
    )?;
    Ok(false)
}

/// The router admitted no prompt for `receipt_id` this time: its claim no longer holds the
/// wake, so a trigger switched off leaves the start's receipt to wake the agent.
pub(super) fn release_for_notification(
    tx: &Transaction<'_>,
    receipt_id: &str,
) -> rusqlite::Result<()> {
    let Some(end) = notified_run_end(tx, receipt_id)? else {
        return Ok(());
    };
    if notification_admitted(tx, &end.room, &end.agent, &end.run)? {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM agent_run_end_wakes WHERE room_id=?1 AND agent_id=?2 AND run_id=?3 AND wake=?4",
        params![end.room, end.agent, end.run, NOTIFICATION],
    )?;
    Ok(())
}

/// Before the sweep writes the receipt of `run`'s end for `agent`: true when it may. A claim the
/// notification holds keeps the receipt waiting while that notification is on its way; once it
/// is admitted the receipt arrives handled, and when it is neither the receipt takes the wake.
pub(super) fn claim_for_receipt(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    run: &str,
    now: u64,
) -> rusqlite::Result<bool> {
    if claim(tx, (room, agent, run), RECEIPT, now)? == RECEIPT
        || notification_admitted(tx, room, agent, run)?
    {
        return Ok(true);
    }
    if !in_transit(tx, room, agent, run, now)?.is_empty() {
        return Ok(false);
    }
    tx.execute(
        "UPDATE agent_run_end_wakes SET wake=?4,claimed_at_ms=?5
         WHERE room_id=?1 AND agent_id=?2 AND run_id=?3",
        params![room, agent, run, RECEIPT, now as i64],
    )?;
    Ok(true)
}

/// Decisions outlive both of their sides by the outbox's own 30 days.
pub(super) fn prune(tx: &Transaction<'_>, now: u64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM agent_run_end_wakes WHERE claimed_at_ms<=?1",
        [now.saturating_sub(30 * 86_400_000) as i64],
    )?;
    Ok(())
}
