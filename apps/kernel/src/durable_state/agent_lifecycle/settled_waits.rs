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
pub(super) fn finish(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    now: u64,
    closing_turn: Option<&str>,
) -> Result<bool, DaemonError> {
    if !is_settled(tx, task)? {
        return Ok(false);
    }
    // A declared wait window can let a receipt turn finish before the parent
    // hears the outcome. Once the window ends, sibling work cannot hold it open.
    if task
        .wait
        .as_ref()
        .and_then(|wait| wait.deadline_ms)
        .is_some_and(|deadline| now < deadline)
    {
        for other in live_tasks(tx, &task.room_id, &task.agent_id)? {
            if other.task_id != task.task_id && !is_settled(tx, &other)? {
                return Ok(false);
            }
        }
    }
    close(tx, task, RESOLVED_WAIT_REASON.into())?;
    // The turn that handled the newest outcome answers for the wait only when its own handling or
    // end closes it. A sweep, or another turn's end, closes it later: the wait answers for itself.
    tx.execute(
        "UPDATE agent_tasks SET outcome_turn_prompt_id=NULL \
         WHERE task_id=?1 AND outcome_turn_prompt_id IS NOT ?2",
        params![task.task_id, closing_turn],
    )
    .map_err(sql)?;
    Ok(true)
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

/// A turn that ends may have been the work that held back another task's finished wait.
pub(super) fn finish_agent_waits(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    now: u64,
    ended_turn: &str,
) -> Result<(), DaemonError> {
    loop {
        let mut finished = false;
        for mut task in live_tasks(tx, room, agent)? {
            if finish(tx, &mut task, now, Some(ended_turn))? {
                task.revision += 1;
                save(tx, &task)?;
                finished = true;
            }
        }
        if !finished {
            return Ok(());
        }
    }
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
