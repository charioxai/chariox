// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Which answers an agent was told: the end of an agent it started, and the reply of one it asked.
use super::*;

impl DurableStateStore {
    /// Whether an event in the inbox of `agent` carries the public answer `answerer` gave in
    /// `prompt`. Read through the inbox's source index, not over the agent's whole history.
    pub(crate) fn agent_was_told_answer(
        &self,
        room: &str,
        agent: &str,
        answerer: &AgentTaskExecution,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let db = self.lock_connection("agent.lifecycle.told_answer")?;
        db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id IN (?3,?4)
             AND CASE WHEN json_valid(payload) THEN
                 json_extract(payload,'$.payload.public_answer.agent_id')=?3
                 AND json_extract(payload,'$.payload.public_answer.prompt_id')=?5 END)",
        )
        .map_err(sql)?
        .query_row(
            params![room, agent, answerer.agent_id, answerer.task_id, prompt],
            |row| row.get(0),
        )
        .map_err(sql)
    }
}
