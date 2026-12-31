// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A turn bound to a reply request settles it once when the turn ends.
use super::*;

const OUTCOME_OCCURRENCE: &str = "reply-terminal-";
/// Bytes of a request's outcome as JSON: the reply its recipient sent, whole, and the kernel's ids.
pub const OUTCOME_LIMIT: usize = MESSAGE_LIMIT + 4_096;

/// Whether `occurrence` is the outcome of a message that asked for a reply.
pub fn is_reply_outcome(occurrence: &str) -> bool {
    occurrence.starts_with(OUTCOME_OCCURRENCE)
}

/// A named reply is committed with the ordinary outgoing message. A sequence
/// alone conveys no authority: both endpoints must match the original request.
pub fn settle_named_reply(tx: &Transaction<'_>, reply: &InboxEvent) -> Result<(), DaemonError> {
    let Some((sequence, text)) = reply.payload["message"]
        .as_str()
        .and_then(|message| message.strip_prefix("Reply to message "))
        .and_then(|message| message.split_once(':'))
        .and_then(|(sequence, text)| {
            Some((
                u64::try_from(sequence.parse::<i64>().ok()?).ok()?,
                text.trim(),
            ))
        })
        .filter(|(_, text)| !text.is_empty())
    else {
        return Ok(());
    };
    let Some(room) = reply.payload["sender_room_id"].as_str() else {
        return Ok(());
    };
    let Some(request) = super::delivery::find_event(tx, room, &reply.source_id, sequence)? else {
        return Ok(());
    };
    if !request.reply_requested
        || request.kind != "message"
        || request.source_id != reply.agent_id
        || request.payload["sender_room_id"]
            .as_str()
            .unwrap_or(&request.room_id)
            != reply.room_id
        || !request.payload["sender_kernel_id"].is_null()
    {
        return Ok(());
    }
    // The sender chose its length: the reply arrives whole, as the message does.
    settle_request(
        tx,
        &request,
        crate::session::unix_epoch_ms(),
        true,
        Some(serde_json::json!({"agent_id": reply.source_id, "excerpt": text})),
    )
}

pub fn withdraw(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
    now: u64,
) -> Result<(), DaemonError> {
    let recipient = tx
        .query_row(
            "SELECT room_id,agent_id FROM agent_inbox WHERE sequence=?1 AND source_id=?2
             AND COALESCE(json_extract(payload,'$.payload.sender_room_id'),room_id)=?3
             AND json_extract(payload,'$.payload.sender_kernel_id') IS NULL
             AND json_extract(payload,'$.kind')='message'
             AND json_extract(payload,'$.reply_requested')=1",
            params![sql_integer(sequence)?, agent, room],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sql)?;
    let Some((recipient_room, recipient_agent)) = recipient else {
        return Err(error("No reply request you sent has this message ID."));
    };
    let request = get_event(tx, &recipient_room, &recipient_agent, sequence)?;
    settle_request(
        tx,
        &request,
        now,
        true,
        Some(serde_json::json!({"kind": "reply_withdrawn", "excerpt": "Reply request withdrawn."})),
    )
}

pub fn bind(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    target: Option<&str>,
    prompt: &str,
) -> Result<(), DaemonError> {
    if !event.reply_requested {
        return Ok(());
    }
    let sequence = sql_integer(event.sequence)?;
    tx.execute(
        "DELETE FROM agent_reply_turns WHERE sequence=?1",
        [sequence],
    )
    .map_err(sql)?;
    forget_turn_outcome(tx, sequence)?;
    let (task, started_by_request) = if let Some(target) = target {
        let task = for_turn(tx, &event.room_id, &event.agent_id, target)?
            .ok_or_else(|| error("steered reply request requires an admitted receiver task"))?;
        (task.task_id, false)
    } else {
        // The ordinary message task already uses the request as its source.
        // A leased retry starts that task with a different transport prompt.
        if prompt == request_source(event) {
            return Ok(());
        }
        (prompt.to_owned(), true)
    };
    tx.execute(
        "INSERT INTO agent_reply_turns VALUES(?1,?2,?3)",
        params![sequence, task, started_by_request],
    )
    .map_err(sql)?;
    Ok(())
}

/// Binds any unsettled reply requests of `original_task` onto an automatic repeat `repeat_task`.
pub fn bind_repeat(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    original_task: &str,
    repeat_task: &str,
) -> Result<(), DaemonError> {
    let mut query = tx
        .prepare(
            "SELECT i.sequence
             FROM agent_inbox i
             WHERE i.room_id=?1
               AND i.agent_id=?2
               AND json_valid(i.payload)
               AND json_extract(i.payload,'$.reply_requested')=1
               AND (
                   'agent-event-' || i.agent_id || '-' || i.sequence = ?3
                   OR EXISTS(
                       SELECT 1 FROM agent_reply_turns l
                       WHERE l.sequence=i.sequence AND l.task_id=?3 AND l.started_by_request=1
                   )
               )
               AND NOT EXISTS(
                   SELECT 1 FROM agent_source_occurrences o
                   WHERE o.room_id=i.room_id
                     AND o.source_id='agent-event-' || i.agent_id || '-' || i.sequence
               )",
        )
        .map_err(sql)?;
    let sequences = query
        .query_map(params![room, agent, original_task], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for sequence in &sequences {
        tx.execute(
            "INSERT INTO agent_reply_turns VALUES(?1,?2,1)
             ON CONFLICT(sequence) DO UPDATE SET task_id=excluded.task_id,started_by_request=1",
            params![sequence, repeat_task],
        )
        .map_err(sql)?;
        forget_turn_outcome(tx, *sequence)?;
    }
    if !sequences.is_empty() {
        // The repeat task now owns these reply requests; suppress publishing a cancelled terminal
        // outcome on the superseded original task so sweeps never report `source_lost` early.
        tx.execute(
            "UPDATE agent_tasks SET terminal_outcome_recorded=1 WHERE room_id=?1 AND task_id=?2",
            params![room, original_task],
        )
        .map_err(sql)?;
    }
    Ok(())
}

fn request_source(event: &InboxEvent) -> String {
    format!("agent-event-{}-{}", event.agent_id, event.sequence)
}

/// A message to another room lives in the recipient's room, so its reply outcome is recorded
/// there; the sender's task waits on the same source in the sender's own room.
pub fn forward_to_sender_room(
    tx: &Transaction<'_>,
    room: &str,
    source: &str,
    occurrence: &str,
    success: bool,
    public_answer: Option<serde_json::Value>,
    now: u64,
) -> Result<(), DaemonError> {
    let sender_room: Option<String> = tx
        .query_row(
            "SELECT json_extract(payload,'$.payload.sender_room_id') FROM agent_inbox WHERE room_id=?1 AND json_extract(payload,'$.kind')='message' AND 'agent-event-'||agent_id||'-'||sequence=?2",
            params![room, source],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(sql)?
        .flatten();
    match sender_room {
        Some(sender_room) if sender_room != room => super::supervision::apply(
            tx,
            Operation::SourceOutcome {
                now,
                room: sender_room,
                source: source.into(),
                occurrence: occurrence.into(),
                success,
                public_answer,
            },
        )
        .map(|_| ()),
        _ => Ok(()),
    }
}
/// Bind a request read during other work to that turn, so the turn's end
/// settles it without exposing the turn's answer. A steer whose turn ended while its delivery was
/// unresolved is read here by a later turn, which answers it in place of the outcome the ended
/// turn left. An ended turn that had seen the request keeps its outcome for when the later turn
/// sends the asker nothing. A read by an inbox tool call binds the request to the turn that call
/// ran in; one without a reader, an event quoted in a prompt, to the latest working task.
pub fn read_in_turn(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
    reader: Option<&InboxReader>,
) -> Result<(), DaemonError> {
    let asks_reply: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3 AND json_extract(payload,'$.reply_requested')=1 AND json_extract(payload,'$.kind')='message'
             AND (json_extract(payload,'$.state')='pending' OR (json_extract(payload,'$.state') IN ('submitting','uncertain') AND sequence IN (SELECT sequence FROM agent_reply_turn_outcomes))))",
            params![room, agent, sql_integer(sequence)?],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if !asks_reply {
        return Ok(());
    }
    // A validated reader names its task and the prompt still reading, whatever state the task
    // reached during that turn (blocked, or waiting once the owner answered its card).
    let receiver = live_tasks(tx, room, agent)?
        .into_iter()
        .rfind(|task| match reader {
            Some(reader) => task.task_id == reader.task && task.prompt_id == reader.prompt,
            None => task.state == ExecutionState::Working,
        });
    if let Some(task) = receiver {
        // The latest read of a still pending request names the turn whose end settles it.
        tx.execute(
            "INSERT INTO agent_reply_turns VALUES(?1,?2,0) ON CONFLICT(sequence) DO UPDATE SET task_id=excluded.task_id,started_by_request=0",
            params![sql_integer(sequence)?, task.task_id],
        )
        .map_err(sql)?;
        let sequence = sql_integer(sequence)?;
        tx.execute(
            "DELETE FROM agent_reply_turn_outcomes WHERE sequence=?1 AND NOT seen",
            [sequence],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE agent_reply_turn_outcomes SET reread=1 WHERE sequence=?1",
            [sequence],
        )
        .map_err(sql)?;
    }
    Ok(())
}

/// A request bound to another turn no longer takes the outcome of the turn it was bound to before.
fn forget_turn_outcome(tx: &Transaction<'_>, sequence: i64) -> Result<(), DaemonError> {
    tx.execute(
        "DELETE FROM agent_reply_turn_outcomes WHERE sequence=?1",
        [sequence],
    )
    .map_err(sql)?;
    Ok(())
}

pub fn reconcile_source(tx: &Transaction<'_>, room: &str, source: &str) -> Result<(), DaemonError> {
    let mut query = tx.prepare(
        "SELECT i.sequence,i.agent_id FROM agent_reply_turns l JOIN agent_inbox i ON i.sequence=l.sequence WHERE l.task_id=?1 AND i.room_id=?2",
    ).map_err(sql)?;
    let requests = query
        .query_map(params![source, room], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for (sequence, recipient) in requests {
        let sequence = u64::try_from(sequence).map_err(|_| error("corrupt reply sequence"))?;
        reconcile_event(tx, &get_event(tx, room, &recipient, sequence)?)?;
    }
    Ok(())
}
/// The end of the task bound to a request settles it once. A request the turn
/// only read, acknowledged or not, does not get a turn of its own afterwards.
pub fn reconcile_event(tx: &Transaction<'_>, event: &InboxEvent) -> Result<(), DaemonError> {
    if !reached_recipient(tx, event)? {
        return Ok(());
    }
    if let Some((success, answer)) = ended_turn_outcome(tx, event.sequence)? {
        return settle_request(
            tx,
            event,
            crate::session::unix_epoch_ms(),
            success,
            Some(answer),
        );
    }
    // A task that ended with a turn still running was ended in that turn, its last one.
    #[allow(clippy::type_complexity)]
    let proof: Option<(String, Option<String>, bool, bool, Option<String>)> = tx.query_row(
        "SELECT l.task_id,t.prompt_id,l.started_by_request,o.success,o.public_answer FROM agent_reply_turns l JOIN agent_source_occurrences o ON o.source_id=l.task_id AND o.room_id=?2 LEFT JOIN agent_tasks t ON t.task_id=l.task_id WHERE l.sequence=?1 AND o.occurrence_id='task-terminal-'||l.task_id",
        params![sql_integer(event.sequence)?,event.room_id],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
    ).optional().map_err(sql)?;
    let Some((task, prompt, started_by_request, turn_succeeded, answer)) = proof else {
        return Ok(());
    };
    let (success, answer) = if started_by_request && turn_succeeded {
        (true, answer.map(|value| decode(&value)).transpose()?)
    } else if started_by_request && answer.is_some() {
        (false, answer.map(|value| decode(&value)).transpose()?)
    } else {
        let (success, answer) =
            reader_turn_answer(tx, event, &task, prompt.as_deref(), turn_succeeded)?;
        (success, Some(answer))
    };
    settle_request(tx, event, crate::session::unix_epoch_ms(), success, answer)
}

/// The provider turn `prompt` of `task` ended, whether its task finished, parked, continued or
/// failed: each request read or steered into it settles now, so its asker never waits on later
/// work of the task.
pub fn turn_ended(
    tx: &Transaction<'_>,
    room: &str,
    task: &str,
    prompt: &str,
    succeeded: bool,
) -> Result<(), DaemonError> {
    let mut query = tx.prepare(
        "SELECT i.sequence,i.agent_id FROM agent_reply_turns l JOIN agent_inbox i ON i.sequence=l.sequence WHERE l.task_id=?1 AND i.room_id=?2 AND l.started_by_request=0",
    ).map_err(sql)?;
    let requests = query
        .query_map(params![task, room], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for (sequence, recipient) in requests {
        let sequence = u64::try_from(sequence).map_err(|_| error("corrupt reply sequence"))?;
        let event = get_event(tx, room, &recipient, sequence)?;
        let (success, answer) = reader_turn_answer(tx, &event, task, Some(prompt), succeeded)?;
        if reached_recipient(tx, &event)? {
            settle_request(
                tx,
                &event,
                crate::session::unix_epoch_ms(),
                success,
                Some(answer),
            )?;
        } else if matches!(event.state.as_str(), "submitting" | "uncertain") {
            // The turn may have read a steer whose receipt is still on its way; the receipt
            // settles the request with this turn's outcome, since the parked task never ends.
            // Only a turn that read it again after an earlier outcome replaces that outcome.
            tx.execute(
                "INSERT INTO agent_reply_turn_outcomes SELECT ?1,?2,?3,EXISTS(SELECT 1 FROM agent_inbox_shown WHERE sequence=?1),0 WHERE true
                 ON CONFLICT(sequence) DO UPDATE SET success=excluded.success,public_answer=excluded.public_answer,seen=excluded.seen,reread=0 WHERE reread",
                params![sql_integer(sequence)?, success, encode(&answer)?],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}

/// A turn held for a background call ended and its task stays Working for the notification turn,
/// which reuses the prompt. What the held turn read settles now; the messages it sent stay behind
/// this boundary, so none of them answers a request the notification turn reads.
pub fn held_turn_ended(
    tx: &Transaction<'_>,
    room: &str,
    task: &str,
    prompt: &str,
) -> Result<(), DaemonError> {
    turn_ended(tx, room, task, prompt, true)?;
    tx.execute(
        "INSERT INTO agent_held_turn_ends SELECT ?1,?2,COALESCE(MAX(sequence),0) FROM agent_inbox WHERE true
         ON CONFLICT(task_id) DO UPDATE SET prompt_id=excluded.prompt_id,through_sequence=excluded.through_sequence",
        params![task, prompt],
    )
    .map_err(sql)?;
    Ok(())
}

/// The outcome the bound turn left for a request whose delivery was unresolved when it ended,
/// unless a later turn has read the request since and settles it when it ends.
fn ended_turn_outcome(
    tx: &Transaction<'_>,
    sequence: u64,
) -> Result<Option<(bool, serde_json::Value)>, DaemonError> {
    turn_outcome(tx, sequence, false)
}

fn turn_outcome(
    tx: &Transaction<'_>,
    sequence: u64,
    reread: bool,
) -> Result<Option<(bool, serde_json::Value)>, DaemonError> {
    let outcome: Option<(bool, String)> = tx
        .query_row(
            "SELECT success,public_answer FROM agent_reply_turn_outcomes WHERE sequence=?1 AND reread=?2",
            params![sql_integer(sequence)?, reread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql)?;
    outcome
        .map(|(success, answer)| Ok((success, decode(&answer)?)))
        .transpose()
}

/// A reply request its recipient was given: admitted, or read while still pending.
fn reached_recipient(tx: &Transaction<'_>, event: &InboxEvent) -> Result<bool, DaemonError> {
    if !event.reply_requested {
        return Ok(false);
    }
    if matches!(
        event.state.as_str(),
        "accepted" | "acknowledged" | "handled"
    ) {
        return Ok(true);
    }
    if event.state != "pending" {
        return Ok(false);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox_shown WHERE sequence=?1)",
        [sql_integer(event.sequence)?],
        |row| row.get::<_, bool>(0),
    )
    .map_err(sql)
}

/// The outcome of a request read again by turn `prompt` of `task`: the message that turn sent the
/// asker, else the outcome an earlier turn that had seen the request left, else this turn's own.
fn reader_turn_answer(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    task: &str,
    prompt: Option<&str>,
    succeeded: bool,
) -> Result<(bool, serde_json::Value), DaemonError> {
    let answer = read_turn_answer(tx, event, task, prompt, succeeded)?;
    if answer.0 {
        return Ok(answer);
    }
    Ok(turn_outcome(tx, event.sequence, true)?.unwrap_or(answer))
}

/// The outcome of a request answered by turn `prompt` of `task`, a turn the request did not start.
/// The turn's final answer belongs to its own work; only a message it sent the asker answers the
/// request.
fn read_turn_answer(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    task: &str,
    prompt: Option<&str>,
    succeeded: bool,
) -> Result<(bool, serde_json::Value), DaemonError> {
    if !succeeded {
        return Ok((
            false,
            DelegateGoneReason::SourceLost.answer(&event.agent_id),
        ));
    }
    let message = match prompt {
        Some(prompt) => message_to_asker(tx, event, task, prompt)?,
        None => None,
    };
    Ok(match message {
        Some(answer) => (true, answer),
        None => (false, ReplyOutcome::no_answer(&event.agent_id)),
    })
}

/// The last message turn `prompt` of `task` sent the asker after the request, and after any earlier
/// held turn of the same prompt ended, as its public answer.
fn message_to_asker(
    tx: &Transaction<'_>,
    request: &InboxEvent,
    task: &str,
    prompt: &str,
) -> Result<Option<serde_json::Value>, DaemonError> {
    let asker_room = request.payload["sender_room_id"]
        .as_str()
        .unwrap_or(&request.room_id);
    let text: Option<String> = tx
        .query_row(
            "SELECT json_extract(i.payload,'$.payload.message') FROM agent_delegation_messages m JOIN agent_inbox i ON i.sequence=m.sequence
             WHERE m.task_id=?1 AND m.prompt_id=?6 AND i.sequence>?2 AND i.room_id=?3 AND i.agent_id=?4 AND i.source_id=?5
             AND i.sequence>COALESCE((SELECT through_sequence FROM agent_held_turn_ends WHERE task_id=?1 AND prompt_id=?6),0)
             AND json_extract(i.payload,'$.kind')='message'
             AND json_extract(i.payload,'$.payload.message') IS NOT NULL
             ORDER BY i.sequence DESC LIMIT 1",
            params![
                task,
                sql_integer(request.sequence)?,
                asker_room,
                request.source_id,
                request.agent_id,
                prompt
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ok(text.map(|text| serde_json::json!({"agent_id": request.agent_id, "excerpt": text.trim()})))
}

// Removal is terminal even when the recipient never admitted a receiving task.
pub fn recipient_removed(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    now: u64,
) -> Result<(), DaemonError> {
    recipient_unavailable(tx, event, now, DelegateGoneReason::Deleted)
}
/// The person declined a message before its recipient read it.
pub fn recipient_declined(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    now: u64,
) -> Result<(), DaemonError> {
    recipient_unavailable(tx, event, now, DelegateGoneReason::SourceLost)
}
pub fn recipient_unavailable(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    now: u64,
    reason: DelegateGoneReason,
) -> Result<(), DaemonError> {
    recipient_unavailable_with_detail(tx, event, now, reason, None)
}

pub fn recipient_unavailable_with_detail(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    now: u64,
    reason: DelegateGoneReason,
    detail: Option<&str>,
) -> Result<(), DaemonError> {
    if !event.reply_requested {
        return Ok(());
    }
    settle_request(
        tx,
        event,
        now,
        false,
        Some(reason.answer_with_detail(&event.agent_id, detail)),
    )
}

fn settle_request(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    now: u64,
    success: bool,
    public_answer: Option<serde_json::Value>,
) -> Result<(), DaemonError> {
    let source = request_source(event);
    // Settlement can race a delivery receipt or be replayed after restart.
    let settled: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2)",
        params![event.room_id, source], |row| row.get(0),
    ).map_err(sql)?;
    if !settled {
        if event.state == "pending" {
            // A terminal reply and removal from automatic retry must commit together.
            super::delivery::apply(
                tx,
                Operation::Expire {
                    room: event.room_id.clone(),
                    agent: event.agent_id.clone(),
                    sequence: event.sequence,
                },
            )?;
        }
        super::supervision::apply(
            tx,
            Operation::SourceOutcome {
                now,
                room: event.room_id.clone(),
                source,
                occurrence: format!("{OUTCOME_OCCURRENCE}{}", event.sequence),
                success,
                public_answer,
            },
        )?;
    }
    Ok(())
}
// Match the real recipient receipt, never parse an agent id out of a synthetic source.
pub fn recipient_lost(
    tx: &Transaction<'_>,
    room: &str,
    recipient: &str,
    now: u64,
    answer: Option<&serde_json::Value>,
) -> Result<(), DaemonError> {
    let reason = match answer
        .cloned()
        .and_then(|a| serde_json::from_value::<ReplyOutcome>(a).ok())
    {
        Some(ReplyOutcome::DelegateGone { reason, .. }) => reason,
        Some(ReplyOutcome::NoAnswer { .. }) | None => DelegateGoneReason::SourceLost,
    };
    let mut query = tx.prepare("SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND json_extract(payload,'$.reply_requested')=1").map_err(sql)?;
    let sequences = query
        .query_map(params![room, recipient], |r| r.get::<_, i64>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for sequence in sequences {
        let sequence = u64::try_from(sequence).map_err(|_| error("corrupt reply sequence"))?;
        recipient_unavailable(tx, &get_event(tx, room, recipient, sequence)?, now, reason)?;
    }
    Ok(())
}
