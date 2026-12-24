// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Which answers an agent was told: the end of an agent it started, and the reply of one it asked.
use super::*;

impl DurableKernelStateStore {
    /// Whether an event in the inbox of `agent` carries the public answer `answerer` gave in
    /// `prompt`. Read through the inbox's source index, not over the agent's whole history.
    pub(crate) fn agent_was_told_answer(
        &self,
        room: &str,
        agent: &str,
        answerer: &AgentTaskExecution,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        const TOLD: &str = "CASE WHEN json_valid(payload) THEN
             json_extract(payload,'$.payload.public_answer.agent_id')=?3
             AND json_extract(payload,'$.payload.public_answer.prompt_id')=?5 END";
        let db = self.lock_connection("agent.lifecycle.told_answer")?;
        // The reply to a request comes from the request itself, `agent-event-<agent>-<sequence>`;
        // the turn that answered can run under another id. '.' is the character after '-'.
        let mut told = db
            .prepare_cached(&format!(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
                 AND source_id IN (?3,?4) AND {TOLD})
             OR EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
                 AND source_id>'agent-event-'||?3||'-' AND source_id<'agent-event-'||?3||'.' AND {TOLD})",
        ))
        .map_err(sql)?;
        told.query_row(
            params![room, agent, answerer.agent_id, answerer.task_id, prompt],
            |row| row.get(0),
        )
        .map_err(sql)
    }
}

/// Outcomes of `task`'s sources that no turn has read reach the agent by themselves: `task` ends
/// here, and a wake that only names an ended task is retired.
pub(super) fn tell_after_turn(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
) -> Result<(), DaemonError> {
    for source in task
        .obligations
        .iter()
        .filter(|o| o.status == "settling")
        .filter_map(AgentObligation::completion_source)
    {
        tx.execute(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.payload.after_turn',json('true'))
             WHERE room_id=?1 AND agent_id=?2 AND source_id=?3
             AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.state')='pending'
                 AND json_extract(payload,'$.kind') IN ('source_completed','source_lost')
                 AND json_extract(payload,'$.payload.task_id')=?4 END
             AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence)",
            params![task.room_id, task.agent_id, source, task.task_id],
        )
        .map_err(sql)?;
    }
    Ok(())
}
