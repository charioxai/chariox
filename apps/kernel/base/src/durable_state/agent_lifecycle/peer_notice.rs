// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Evidence that travels with a followed turn. A relay retry uses the same
//! facts even if the agent has since taken up another task.
use super::{finish_notice::Notify, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerNotice {
    pub prompt: String,
    pub continuing: bool,
    pub replaced: bool,
    pub started_by_creator: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requesters: BTreeMap<String, Notify>,
    pub notify: Option<Notify>,
}

/// Resolve the original task, not just its most recent continuation. An
/// agent follow hears intermediate turns as well as the terminal occurrence.
pub(super) fn facts(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    occurrence: &str,
    kernel: Option<&str>,
) -> Result<Option<PeerNotice>, DaemonError> {
    let Some(id) = occurrence.strip_prefix("task-terminal-") else {
        return Ok(None);
    };
    let row: Option<String> = tx
        .query_row(
            "SELECT payload FROM agent_tasks WHERE room_id=?1 AND agent_id=?2 AND task_id=?3",
            params![room, agent, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let (task, intermediate) = if let Some(raw) = row {
        (decode::<AgentTaskExecution>(&raw)?, false)
    } else if let Some(prompt) = id.strip_prefix("turn-") {
        let Some(task) = for_turn(tx, room, agent, prompt)? else {
            return Ok(None);
        };
        (task, true)
    } else {
        return Ok(None);
    };
    let replaced: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_wait_takeovers WHERE task_id=?1)",
            [&task.task_id],
            |row| row.get(0),
        )
        .map_err(sql)?;
    let mut requesters = BTreeMap::<String, Notify>::new();
    let mut notify = task.notify;
    let spawn = format!("spawn-prompt-{agent}");
    let mut started_by_creator = task.task_id == spawn;
    let earlier = if intermediate {
        Vec::new()
    } else {
        wait_takeovers::tasks_ended_in(tx, &task)?
    };
    for id in std::iter::once(&task.task_id).chain(&earlier) {
        if id != &task.task_id {
            let prior = load(tx, id)?;
            started_by_creator |= *id == spawn;
            if let Some(choice) = prior
                .notify
                .or_else(|| (*id == spawn).then_some(Notify::Results))
            {
                notify = Some(notify.map_or(choice, |mode| mode.combine(choice)));
            }
        }
        for ((_, sender), choice) in finish_notice::requesters(tx, room, agent, id, kernel)? {
            requesters
                .entry(sender)
                .and_modify(|mode| *mode = mode.combine(choice))
                .or_insert(choice);
        }
    }
    let continuing = intermediate
        || task
            .obligations
            .iter()
            .any(|o| o.status == "open" && o.outlives_turn());
    Ok(Some(PeerNotice {
        prompt: task.prompt_id,
        continuing,
        replaced,
        started_by_creator,
        requesters,
        notify,
    }))
}

pub(super) fn attach(
    notice: &PeerNotice,
    heard_by: super::transitions::EndHeardBy,
    agent: &str,
    payload: &mut serde_json::Value,
) {
    use super::transitions::EndHeardBy;
    let creator = matches!(
        heard_by,
        EndHeardBy::Creator | EndHeardBy::CreatorAndFollower
    );
    if let Some(mode) = notice.requesters.get(agent).copied().or_else(|| {
        (creator && (notice.started_by_creator || notice.notify.is_some()))
            .then(|| notice.notify.unwrap_or_default())
    }) {
        payload["notify"] = serde_json::json!(mode);
    } else if heard_by == EndHeardBy::Creator {
        payload["unrelated_turn"] = true.into();
    }
    if notice.replaced {
        payload["replaced"] = true.into();
    }
    if notice.continuing {
        payload["waiting"] = true.into();
    }
}

/// A waiting child reports a turn through the peer inbox. Its eventual
/// child_finished remains the only event that can settle the delegation.
pub(super) fn waiting_child(
    tx: &Transaction<'_>,
    parent: WaitingChild,
    source: &str,
    id: &str,
    facts: &PeerNotice,
) -> Result<(), DaemonError> {
    let mode = facts
        .requesters
        .get(&parent.agent)
        .copied()
        .or(facts.notify);
    if mode.is_none() && !facts.started_by_creator {
        return Ok(());
    }
    let followed: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
            AND source_id=?3 AND occurrence_id=?4)",
            params![parent.room, parent.agent, source, id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if followed {
        return Ok(());
    }
    let mut payload = serde_json::json!({
        "child_task_id": parent.task, "child_alias": parent.alias,
        "success": true, "event": "turn_ended", "waiting": true,
        "turn": {"agent_id": source, "turn_ref": facts.prompt},
        "notify": mode.unwrap_or_default(),
    });
    if facts.replaced {
        payload["replaced"] = true.into();
    }
    event(
        tx,
        occurrence(
            &parent.room,
            &parent.agent,
            source,
            id,
            "peer_event",
            payload,
        ),
    )?;
    Ok(())
}
