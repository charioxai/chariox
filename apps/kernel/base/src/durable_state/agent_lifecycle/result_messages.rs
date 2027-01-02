// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Track messages eligible to replace a result. Only the sequence, arrival
//! time and local sending run are needed. The inbox retains the message.
use super::*;

const MESSAGE_WINDOW_MS: i64 = 10_000;

// Only the original sender can make a message stand in for its result.
// Releasing a queued message changes delivery urgency but never enters it here.
pub(super) fn remember_urgent(
    tx: &Transaction<'_>,
    sequence: u64,
    now: u64,
) -> Result<(), DaemonError> {
    let now = sql_integer(now)?;
    tx.execute(
        "DELETE FROM agent_result_messages WHERE arrived NOT BETWEEN ?1 AND ?2",
        params![now.saturating_sub(MESSAGE_WINDOW_MS), now],
    )
    .map_err(sql)?;
    tx.execute(
        "INSERT INTO agent_result_messages(sequence,arrived) VALUES(?1,?2)",
        params![sql_integer(sequence)?, now],
    )
    .map_err(sql)?;
    Ok(())
}

impl DurableKernelStateStore {
    /// A later tool is new work even if it runs within the same millisecond.
    /// Fence by sequence so a concurrent, later send remains eligible.
    pub fn continued_after_message(
        &self,
        run: &str,
        continued: impl FnOnce(u64) -> Result<bool, DaemonError>,
    ) -> Result<(), DaemonError> {
        let recent: Option<(i64, i64)> = self
            .lock_connection("agent.result_messages")?
            .query_row(
                "SELECT sequence,arrived FROM agent_result_messages
                 WHERE run_id=?1 AND arrived>=?2 ORDER BY sequence DESC LIMIT 1",
                params![
                    run,
                    sql_integer(crate::session::unix_epoch_ms())? - MESSAGE_WINDOW_MS
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        if let Some((through, arrived)) = recent.and_then(|(through, arrived)| {
            Some((u64::try_from(through).ok()?, u64::try_from(arrived).ok()?))
        }) {
            if continued(arrived)? {
                self.agent_lifecycle(Operation::ContinuedAfterMessage {
                    run: run.into(),
                    through,
                })?;
            }
        }
        Ok(())
    }
}

pub(super) fn already_sent(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    // Only an urgent delivery at the end of a local turn (where post-message tools/work are
    // observable on this kernel) can stand in for its result. Cross-kernel peer events cannot
    // observe sender-side work after the message, so they are never silenced here.
    if e.kind == "peer_event" && e.source_id.contains('/') {
        return Ok(false);
    }
    let now = sql_integer(crate::session::unix_epoch_ms())?;
    let since = now.saturating_sub(MESSAGE_WINDOW_MS);
    let Some(task) = e.payload["child_task_id"].as_str() else {
        return Ok(false);
    };
    // A task can span many turns. A message on a previous turn does not
    // replace this turn's result. The recipient can be in a different Room.
    tx.query_row(
        "SELECT EXISTS (
        SELECT 1 FROM agent_delegation_messages sent
        JOIN agent_tasks t ON t.task_id=sent.task_id AND t.prompt_id=sent.prompt_id
        JOIN agent_inbox i ON i.sequence=sent.sequence
        JOIN agent_result_messages m ON m.sequence=sent.sequence
        WHERE sent.task_id=?1 AND i.room_id=?2 AND i.agent_id=?3 AND i.source_id=?4
        AND json_extract(i.payload,'$.kind')='message'
        AND json_extract(i.payload,'$.urgent')=1
        AND json_extract(i.payload,'$.arrived_at_ms') BETWEEN ?5 AND ?6
        AND json_extract(t.payload,'$.last_progress_at_ms')<=json_extract(i.payload,'$.arrived_at_ms')
        AND json_extract(i.payload,'$.state') NOT IN ('failed','expired'))",
        params![task, e.room_id, e.agent_id, e.source_id, since, now],
        |row| row.get(0),
    )
    .map_err(sql)
}
