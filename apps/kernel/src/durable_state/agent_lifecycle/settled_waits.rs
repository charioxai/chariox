//! Completion of a retained wait after its last outcome has been handled.
use super::*;

/// Whether `task` waits on nothing more: every source it waited on ended and every outcome was
/// handled.
pub(super) fn is_settled(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
) -> Result<bool, DaemonError> {
    if task.state != ExecutionState::Waiting
        || task.goal.is_some()
        || task.pending_prompt_id.is_some()
        || task
            .obligations
            .iter()
            .any(AgentObligation::requires_resolution)
    {
        return Ok(false);
    }
    let Some(wait) = task.wait.as_ref() else {
        return Ok(false);
    };
    sources_settled(tx, task, wait)
}

pub(super) fn sources_settled(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
) -> Result<bool, DaemonError> {
    let regs = registrations(tx, &task.task_id)?;
    if regs
        .iter()
        .any(|reg| reg.live && wait.registration_ids.contains(&reg.id))
    {
        return Ok(false);
    }
    Ok(!unread_outcome(tx, task, wait)?)
}

/// `closing_turn` is the turn whose handling or end makes this call, if any.
///
/// The turn that handled the newest outcome keeps the wait open until it ends
/// (`finish_agent_waits`), however long it takes. Any other turn of the agent may still be
/// handling an outcome it read without being named, so it holds the wait too, but only up to the
/// wait's time limit: a task can stay Working after its turn ended. What the agent's other tasks
/// wait for is theirs, and what this task still waits for keeps it unsettled.
pub(super) fn finish(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    now: u64,
    closing_turn: Option<&str>,
) -> Result<bool, DaemonError> {
    if !is_settled(tx, task)? || handler_goes_on(tx, task, None)? {
        return Ok(false);
    }
    let in_time = task
        .wait
        .as_ref()
        .and_then(|wait| wait.deadline_ms)
        .is_some_and(|deadline| now < deadline);
    if in_time
        && live_tasks(tx, &task.room_id, &task.agent_id)?
            .iter()
            .any(|other| other.task_id != task.task_id && other.state == ExecutionState::Working)
    {
        return Ok(false);
    }
    end(tx, task, closing_turn)?;
    Ok(true)
}

/// `finish` at the end of `turn`, whether its own task ends with it or goes on (a goal, a
/// background command): a turn that is only queued behind it holds nothing, unless it is the
/// correction of the turn that handled the wait's newest outcome.
pub(super) fn finish_at_turn_end(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    turn: &str,
) -> Result<bool, DaemonError> {
    if !is_settled(tx, task)? || handler_goes_on(tx, task, Some(turn))? {
        return Ok(false);
    }
    end(tx, task, Some(turn))?;
    Ok(true)
}

/// The turn `event` was delivered to, as the one that handles it, or none once that turn is over. A
/// turn that ended with a background command running leaves its task Working under the same prompt,
/// and the command's notification turn uses that prompt again: what was already there when the turn
/// ended is handled late, unless `reader` is that notification turn.
pub(super) fn handling_turn(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    reader: Option<&InboxReader>,
) -> Result<Option<String>, DaemonError> {
    let Some(turn) = event
        .target_prompt_id
        .as_deref()
        .or(event.prompt_id.as_deref())
    else {
        return Ok(None);
    };
    let over = reader.is_none_or(|reader| reader.prompt != turn)
        && tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_tasks t JOIN agent_held_turn_ends h
                 ON h.task_id=t.task_id AND h.prompt_id=?3
                 WHERE t.room_id=?1 AND t.agent_id=?2 AND t.prompt_id=?3 AND h.through_sequence>=?4)",
                params![
                    event.room_id,
                    event.agent_id,
                    turn,
                    sql_integer(event.sequence)?
                ],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql)?;
    Ok((!over).then(|| turn.to_owned()))
}

/// Whether the turn that handled the newest outcome of `task` still runs or is to be corrected.
/// `ended` is the turn that ends now, if any: it is over although its task may stay Working.
fn handler_goes_on(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    ended: Option<&str>,
) -> Result<bool, DaemonError> {
    let handler: Option<String> = tx
        .query_row(
            "SELECT outcome_turn_prompt_id FROM agent_tasks WHERE task_id=?1",
            [&task.task_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?
        .flatten();
    let Some(handler) = handler.filter(|handler| ended != Some(handler.as_str())) else {
        return Ok(false);
    };
    Ok(live_tasks(tx, &task.room_id, &task.agent_id)?
        .iter()
        .any(|other| {
            other.task_id != task.task_id
                && other.state == ExecutionState::Working
                && (other.prompt_id == handler
                    || other.pending_prompt_id.as_deref() == Some(handler.as_str()))
        }))
}

fn end(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    closing_turn: Option<&str>,
) -> Result<(), DaemonError> {
    close(tx, task, RESOLVED_WAIT_REASON.into())?;
    // The turn that handled the newest outcome answers for the wait only when its own handling or
    // end closes it. A sweep, or another turn's end, closes it later: the wait answers for itself.
    tx.execute(
        "UPDATE agent_tasks SET outcome_turn_prompt_id=NULL \
         WHERE task_id=?1 AND outcome_turn_prompt_id IS NOT ?2",
        params![task.task_id, closing_turn],
    )
    .map_err(sql)?;
    Ok(())
}

pub(super) fn close(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    reason: String,
) -> Result<(), DaemonError> {
    // A pending deadline/recheck is no longer work once the wait has ended.
    // Admitted or uncertain deliveries retain their normal reconciliation.
    let mut query = tx.prepare(
        "SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2
         AND (NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed'))
         AND json_valid(payload)
         AND json_extract(payload,'$.kind') IN ('deadline_reached','wait_recheck')
         AND json_extract(payload,'$.state')='pending'
         AND (json_extract(payload,'$.payload.task_id')=?3
              OR EXISTS(SELECT 1 FROM json_each(json_extract(payload,'$.payload.task_ids')) WHERE value=?3))"
    ).map_err(sql)?;
    let sequences = query
        .query_map(params![task.room_id, task.agent_id, task.task_id], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for sequence in sequences {
        let sequence = u64::try_from(sequence).map_err(|_| error("corrupt inbox sequence"))?;
        super::delivery::apply(
            tx,
            Operation::Expire {
                room: task.room_id.clone(),
                agent: task.agent_id.clone(),
                sequence,
            },
        )?;
    }
    task.state = ExecutionState::Done;
    task.wait = None;
    task.reason = reason;
    Ok(())
}

/// The turn that ended is corrected once: that correction finishes what the turn handled, so the
/// waits whose outcomes it handled stay open for it and take its answer.
pub(super) fn handling_goes_on(
    tx: &Transaction<'_>,
    turn: &AgentTaskExecution,
) -> Result<(), DaemonError> {
    tx.execute(
        "UPDATE agent_tasks SET outcome_turn_prompt_id=?4 \
         WHERE room_id=?1 AND agent_id=?2 AND outcome_turn_prompt_id=?3",
        params![
            turn.room_id,
            turn.agent_id,
            turn.prompt_id,
            turn.pending_prompt_id
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// A turn that ends may have been the one that handled another task's outcomes.
pub(super) fn finish_agent_waits(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    ended_turn: &str,
) -> Result<(), DaemonError> {
    loop {
        let mut finished = false;
        for mut task in live_tasks(tx, room, agent)? {
            if finish_at_turn_end(tx, &mut task, ended_turn)? {
                task.revision += 1;
                save(tx, &task)?;
                finished = true;
            }
        }
        if !finished {
            break;
        }
    }
    // What still waits is not answered by this turn any more, and is not held by its task.
    tx.execute(
        "UPDATE agent_tasks SET outcome_turn_prompt_id=NULL WHERE room_id=?1 AND agent_id=?2 \
         AND outcome_turn_prompt_id=?3 AND (state IS NULL OR state NOT IN ('done','cancelled'))",
        params![room, agent, ended_turn],
    )
    .map_err(sql)?;
    Ok(())
}

/// Whether an outcome of the wait's task or sources is still to be handled by the agent. A source
/// can have no obligation (an observation), or its obligation can already be cancelled: its
/// outcome still belongs to the waiting agent. The settlement of the wait and the sweep's recheck
/// of an ended source both ask this, so a recheck never stands in for an outcome on its way.
pub(super) fn unread_outcome(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
) -> Result<bool, DaemonError> {
    let regs = registrations(tx, &task.task_id)?;
    // An obligation still identifies its outcome if its registration disappeared.
    let orphaned_sources = if wait
        .registration_ids
        .iter()
        .any(|id| !regs.iter().any(|reg| &reg.id == id))
    {
        task.obligations
            .iter()
            .filter_map(AgentObligation::completion_source)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox i
         WHERE i.room_id=?1 AND i.agent_id=?2
         AND (NOT json_valid(i.payload) OR json_extract(i.payload,'$.state') NOT IN ('handled','expired','failed'))
         AND json_valid(i.payload)
         AND json_extract(i.payload,'$.kind') IN ('source_completed','source_lost','child_finished','peer_event')
         AND (json_extract(i.payload,'$.payload.task_id')=?3
              OR EXISTS(SELECT 1 FROM json_each(json_extract(i.payload,'$.payload.task_ids')) WHERE value=?3)
              OR EXISTS(SELECT 1 FROM json_each(?5) WHERE value=i.source_id
                  OR value=json_extract(i.payload,'$.payload.child_task_id'))
              OR EXISTS(SELECT 1 FROM agent_registrations r WHERE r.task_id=?3
                  AND r.id IN (SELECT value FROM json_each(?4))
                  AND (r.source_id=i.source_id OR r.source_id=json_extract(i.payload,'$.payload.child_task_id')))))",
        params![task.room_id, task.agent_id, task.task_id, encode(&wait.registration_ids)?, encode(&orphaned_sources)?],
        |row| row.get(0),
    )
    .map_err(sql)
}
