// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A notice can be readable without being a reason to start a turn. Make the
//! choice at admission, when the assignment and the sending turn are known.
use super::*;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notify {
    #[default]
    Results,
    EveryTurn,
    InboxOnly,
}

impl InboxEvent {
    pub fn quiet_notice(&self) -> bool {
        self.kind == MESSAGE_DELIVERED
            || (matches!(self.kind.as_str(), "child_finished" | "peer_event")
                && self.payload["quiet"] == true)
    }
}

/// A retry of an occurrence must match the original evidence. Its delivery
/// decision is local to the inbox and must survive later changes of task.
pub(super) fn retain_decision(previous: &InboxEvent, incoming: &mut InboxEvent) {
    if previous.kind != incoming.kind
        || !matches!(
            previous.kind.as_str(),
            "child_finished" | "child_blocked" | "peer_event" | MESSAGE_DELIVERED
        )
    {
        return;
    }
    if let Some(fields) = incoming.payload.as_object_mut() {
        // The same peer end may arrive through a second follow after the
        // creator follow closed. Which task asked is local to the recipient.
        let keys: &[&str] = if previous.kind == "peer_event" {
            &["quiet", "wake_summary", "unrelated_turn", "notify"]
        } else {
            &["quiet", "wake_summary"]
        };
        for &key in keys {
            if let Some(value) = previous.payload.get(key) {
                fields.insert(key.into(), value.clone());
            } else {
                fields.remove(key);
            }
        }
    }
}

fn already_sent(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    // Only an urgent delivery at the end of this turn can stand in for
    // its result. Compare arrival and finish on the receiving clock.
    let now = sql_integer(crate::session::unix_epoch_ms())?;
    let since = now.saturating_sub(10_000);
    if e.kind == "peer_event" && e.source_id.contains('/') {
        let mut parts = e.source_id.splitn(3, '/');
        let (Some(kernel), Some(room), Some(agent), Some(prompt)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            e.payload["turn"]["turn_ref"].as_str(),
        ) else {
            return Ok(false);
        };
        return tx
            .query_row(
                "SELECT EXISTS(
            SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3
            AND json_valid(payload) AND json_extract(payload,'$.kind')='message'
            AND json_extract(payload,'$.payload.sender_room_id')=?4
            AND json_extract(payload,'$.payload.sender_prompt_id')=?5
            AND json_extract(payload,'$.urgent')=1
            AND json_extract(payload,'$.arrived_at_ms') BETWEEN ?6 AND ?7
            AND json_extract(payload,'$.state') NOT IN ('failed','expired'))",
                params![
                    e.room_id,
                    e.agent_id,
                    format!("peer:{kernel}:{agent}"),
                    room,
                    prompt,
                    since,
                    now
                ],
                |r| r.get(0),
            )
            .map_err(sql);
    }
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

/// A turn may have begun with a batch, received a steer, or read a
/// pending brief from its inbox. Keep the sender of every such brief.
fn briefs(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    task: &str,
    kernel: Option<&str>,
) -> Result<Vec<InboxEvent>, DaemonError> {
    let mut statement = tx.prepare_cached(
        "WITH prompts(id) AS (SELECT ?3 UNION SELECT prompt_id FROM agent_tasks
          WHERE room_id=?1 AND agent_id=?2 AND task_id=?3)
         SELECT payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence IN (
           SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
             AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') END IN (SELECT id FROM prompts)
           UNION SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
             AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.target_prompt_id') END IN (SELECT id FROM prompts)
           UNION SELECT sequence FROM agent_inbox WHERE steered_task=?3
             AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.target_prompt_id') END IS NOT NULL
           UNION SELECT sequence FROM agent_inbox_shown WHERE read_task=?3)
         AND json_valid(payload) AND json_extract(payload,'$.kind')='message'
         AND json_extract(payload,'$.payload.sender_kernel_id') IS ?4
         AND json_extract(payload,'$.state') NOT IN ('failed','expired')
         ORDER BY sequence"
    ).map_err(sql)?;
    let rows = statement
        .query_map(params![room, agent, task, kernel], |r| {
            r.get::<_, String>(0)
        })
        .map_err(sql)?;
    rows.map(|row| decode(&row.map_err(sql)?)).collect()
}

impl Notify {
    // One result may complete several tasks. It must reach every caller who
    // asked to hear about any one of them.
    pub(super) fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::EveryTurn, _) | (_, Self::EveryTurn) => Self::EveryTurn,
            (Self::Results, _) | (_, Self::Results) => Self::Results,
            _ => Self::InboxOnly,
        }
    }
}

/// Within one task the last explicit choice of each sender wins.
pub(super) fn requesters(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    task: &str,
    kernel: Option<&str>,
) -> Result<std::collections::BTreeMap<(String, String), Notify>, DaemonError> {
    let mut modes = std::collections::BTreeMap::new();
    for brief in briefs(tx, room, agent, task, kernel)? {
        let sender = if kernel.is_some() {
            let Some(id) = brief.payload["sender_agent_id"].as_str() else {
                continue;
            };
            id
        } else {
            &brief.source_id
        };
        let from = brief.payload["sender_room_id"].as_str().unwrap_or(room);
        let mode = modes
            .entry((from.to_owned(), sender.to_owned()))
            .or_default();
        if let Some(choice) = brief.payload.get("notify").filter(|v| v.is_string()) {
            *mode = serde_json::from_value(choice.clone()).unwrap_or_default();
        }
    }
    Ok(modes)
}

pub(super) fn assignment(
    tx: &Transaction<'_>,
    e: &InboxEvent,
) -> Result<Option<Notify>, DaemonError> {
    let p = &e.payload;
    if p["unrelated_turn"] == true {
        return Ok(None);
    }
    let choice = p
        .get("notify")
        .filter(|v| v.is_string())
        .map(|v| serde_json::from_value::<Notify>(v.clone()).unwrap_or_default());
    if e.kind == "peer_event" {
        return Ok(Some(choice.unwrap_or_default()));
    }
    let Some(task) = p["child_task_id"].as_str() else {
        return Ok(None);
    };
    let mut mode = task_assignment(tx, e, task, choice)?;
    if let Some(earlier) = p["ends_earlier_tasks"].as_array() {
        for id in earlier.iter().filter_map(Value::as_str) {
            let prior = load(tx, id)?;
            if let Some(other) = task_assignment(tx, e, id, prior.notify)? {
                mode = Some(mode.map_or(other, |m| m.combine(other)));
            }
        }
    }
    Ok(mode)
}

fn task_assignment(
    tx: &Transaction<'_>,
    e: &InboxEvent,
    task: &str,
    choice: Option<Notify>,
) -> Result<Option<Notify>, DaemonError> {
    let room = e.payload["child_room_id"].as_str().unwrap_or(&e.room_id);
    let modes = requesters(tx, room, &e.source_id, task, None)?;
    if let Some(mode) = modes.get(&(e.room_id.clone(), e.agent_id.clone())) {
        return Ok(Some(*mode));
    }
    // Spawn dispatches its first prompt directly, without a message row.
    if choice.is_some() || task == format!("spawn-prompt-{}", e.source_id) {
        return Ok(Some(choice.unwrap_or_default()));
    }
    // A delegate may have started directly at spawn without an inbox message.
    let bound:bool=tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_tasks parent,
            json_each(CASE WHEN json_valid(parent.payload) THEN parent.payload END,'$.obligations') ob
            WHERE parent.room_id=?1 AND parent.agent_id=?2 AND parent.obligated=1
              AND json_extract(ob.value,'$.kind')='delegate'
              AND json_extract(ob.value,'$.resource_id')=?3
              AND json_extract(ob.value,'$.completion_task_id')=?4)",
        params![e.room_id,e.agent_id,e.source_id,task],|r|r.get(0)).map_err(sql)?;
    Ok(bound.then_some(Notify::Results))
}

// A successful turn that left work behind can have two occurrences.
// Every-turn followers have already heard that turn at the first one.
fn already_told_turn(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    if e.kind != "peer_event" || e.payload["waiting"] == true {
        return Ok(false);
    }
    let Some(prompt) = e.payload["turn"]["turn_ref"].as_str() else {
        return Ok(false);
    };
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
         AND source_id=?3 AND occurrence_id=?4 AND json_extract(payload,'$.kind')='peer_event'
         AND json_extract(payload,'$.payload.notify')='every_turn'
         AND coalesce(json_extract(payload,'$.payload.quiet'),0)<>1)",
        params![
            e.room_id,
            e.agent_id,
            e.source_id,
            format!("task-terminal-turn-{prompt}")
        ],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn outcome_label(p: &Value) -> &'static str {
    if p["deadline_reached"] == true {
        return "time limit reached";
    }
    match p["outcome"]["kind"].as_str() {
        Some("model_refused") => "refused by its provider",
        Some("usage_limit") => "usage limit reached",
        Some("stream_ended" | "interrupted_by_restart" | "cancelled") => "turn interrupted",
        Some("provider_crashed") => "provider stopped",
        _ => "failed",
    }
}

pub(super) fn record(tx: &Transaction<'_>, e: &mut InboxEvent) -> Result<(), DaemonError> {
    if !matches!(
        e.kind.as_str(),
        "child_finished" | "child_blocked" | "peer_event" | MESSAGE_DELIVERED
    ) || !e.payload.is_object()
    {
        return Ok(());
    }
    if e.kind == "child_finished" && e.payload["child_task_id"].as_str().is_none() {
        return Ok(());
    }
    let p = &e.payload;
    let (quiet, label) = match e.kind.as_str() {
        MESSAGE_DELIVERED => (true, "message delivered"),
        "child_blocked" if p["usage_stop"] == true => (false, "usage limit reached"),
        "child_blocked" if p["work_pending"] == true => (false, "blocked with work pending"),
        "child_blocked" => (false, "task still open, nothing running or scheduled"),
        _ if p["replaced"] == true
            || p["continues_in_task"]
                .as_str()
                .is_some_and(|id| !id.is_empty()) =>
        {
            (true, "waiting in a newer task")
        }
        _ if p["success"] == false || p["deadline_reached"] == true => (false, outcome_label(p)),
        _ if p["worked_since"] == true && assignment(tx, e)?.is_none() => {
            (true, "earlier turn ended")
        }
        _ if already_told_turn(tx, e)? => (true, "turn already reported"),
        _ if already_sent(tx, e)? => (true, "result sent by message"),
        _ => {
            let assignment = assignment(tx, e)?;
            let assigned = assignment.is_some();
            let mode = assignment.unwrap_or_default();
            let running = p["background_work_still_running"]
                .as_array()
                .is_some_and(|work| !work.is_empty())
                || p["waiting"] == true;
            let quiet = match mode {
                Notify::Results => !assigned || running,
                Notify::EveryTurn => false,
                Notify::InboxOnly => true,
            };
            (
                quiet,
                if running {
                    "work continues"
                } else if assigned {
                    "result"
                } else {
                    "turn ended"
                },
            )
        }
    };
    let alias = p["child_alias"]
        .as_str()
        .or_else(|| p["child_agent_id"].as_str())
        .or_else(|| p["turn"]["agent_id"].as_str())
        .unwrap_or(&e.source_id);
    let name: String = alias
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect();
    e.payload["wake_summary"] = format!("{name}: {label}").into();
    if quiet {
        e.payload["quiet"] = true.into()
    } else if let Some(fields) = e.payload.as_object_mut() {
        fields.remove("quiet");
    }
    Ok(())
}
