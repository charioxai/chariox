// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Completion of a retained wait after its last outcome has been handled.
use super::*;

/// Whether `task` waits on nothing more: every source it waited on ended and every outcome was
/// handled.
pub fn is_settled(tx: &Transaction<'_>, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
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

pub fn sources_settled(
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
pub fn finish(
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
pub fn finish_at_turn_end(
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
pub fn handling_turn(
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

pub fn close(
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
    for obligation in &mut task.obligations {
        if obligation.requires_resolution() && !obligation.outlives_turn() {
            obligation.status = "cancelled".into();
            obligation.dispatch_state = "cancelled".into();
        }
    }
    task.state = ExecutionState::Done;
    task.wait = None;
    task.reason = reason;
    Ok(())
}

/// Closes a non-goal waiting task quietly in the same transaction when an owner cancel
/// (`CancelOwnerWake`, `EndOwnerFollow`, or supervisor confirmation of an owner-cancelled
/// process/job) leaves nothing live in the wait: no live registration in `wait.registration_ids`,
/// no open obligation requiring resolution, no non-terminal wake on the task, and no unread
/// non-cancel outcome. Any still-pending owner-cancel `source_lost` receipts of the same wait
/// (including from an earlier Stop of the person) are expired so the agent is not woken.
pub fn close_if_last_owner_cancel(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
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
    let Some(wait) = task.wait.clone() else {
        return Ok(false);
    };
    let regs = registrations(tx, &task.task_id)?;
    if regs
        .iter()
        .any(|reg| reg.live && wait.registration_ids.contains(&reg.id))
    {
        return Ok(false);
    }
    let has_live_wake: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_wakes WHERE task_id=?1 \
             AND CASE WHEN json_valid(payload) \
                 THEN json_extract(payload,'$.state') NOT IN ('fired','exited','lost','cancelled') \
                 ELSE 1 END)",
            [&task.task_id],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if has_live_wake {
        return Ok(false);
    }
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
    let wait_reg_ids = encode(&wait.registration_ids)?;
    let orphaned_json = encode(&orphaned_sources)?;
    let owner_cancel_predicate = "json_extract(i.payload,'$.kind')='source_lost' \
        AND json_extract(i.payload,'$.state')='pending' \
        AND (json_extract(i.payload,'$.payload.public_answer.cancelled')=1 \
             OR json_extract(i.payload,'$.payload.owner_cancelled')=1)";
    let wait_match_predicate = "(json_extract(i.payload,'$.payload.task_id')=?3 \
        OR EXISTS(SELECT 1 FROM json_each(json_extract(i.payload,'$.payload.task_ids')) WHERE value=?3) \
        OR ((json_extract(i.payload,'$.payload.task_id') IS NULL \
             OR json_extract(i.payload,'$.payload.task_id')=?3) \
            AND (json_extract(i.payload,'$.payload.registration_id') IS NULL \
                 OR json_extract(i.payload,'$.payload.registration_id') IN (SELECT value FROM json_each(?4))) \
            AND (EXISTS(SELECT 1 FROM json_each(?5) WHERE value=i.source_id \
                     OR value=json_extract(i.payload,'$.payload.child_task_id')) \
                 OR EXISTS(SELECT 1 FROM agent_registrations r WHERE r.task_id=?3 \
                     AND r.id IN (SELECT value FROM json_each(?4)) \
                     AND (r.source_id=i.source_id \
                          OR r.source_id=json_extract(i.payload,'$.payload.child_task_id'))))))";
    let has_other_unread_outcome: bool = tx
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM agent_inbox i \
                 WHERE i.room_id=?1 AND i.agent_id=?2 \
                 AND CASE WHEN json_valid(i.payload) THEN \
                     json_extract(i.payload,'$.state') NOT IN ('handled','expired','failed') \
                     AND json_extract(i.payload,'$.kind') IN ('source_completed','source_lost','child_finished','peer_event') \
                     AND {wait_match_predicate} \
                     AND NOT ({owner_cancel_predicate}) \
                 ELSE 1 END)"
            ),
            params![
                task.room_id,
                task.agent_id,
                task.task_id,
                wait_reg_ids,
                orphaned_json
            ],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if has_other_unread_outcome {
        return Ok(false);
    }
    let mut query = tx
        .prepare(&format!(
            "SELECT i.sequence FROM agent_inbox i \
             WHERE i.room_id=?1 AND i.agent_id=?2 \
             AND CASE WHEN json_valid(i.payload) THEN \
                 {wait_match_predicate} \
                 AND {owner_cancel_predicate} \
             ELSE 0 END"
        ))
        .map_err(sql)?;
    let cancel_sequences = query
        .query_map(
            params![
                task.room_id,
                task.agent_id,
                task.task_id,
                wait_reg_ids,
                orphaned_json
            ],
            |row| row.get::<_, i64>(0),
        )
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(query);
    for sequence in cancel_sequences {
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
    close(tx, task, CANCELLED_WAIT_REASON.into())?;
    Ok(true)
}

/// Removes `registration_id` from `task.wait.registration_ids` after an owner cancel when at
/// least one other waited registration remains. Leaving a dead owner-cancelled registration on a
/// still-open wait causes `Operation::Sweep` to see `dead && !unread` and emit a spurious
/// `wait_recheck` turn.
pub fn prune_owner_cancelled_registration(
    task: &mut AgentTaskExecution,
    registration_id: &str,
) -> bool {
    let Some(wait) = task.wait.as_mut() else {
        return false;
    };
    let had_target = wait.registration_ids.iter().any(|id| id == registration_id);
    let has_other = wait.registration_ids.iter().any(|id| id != registration_id);
    if !had_target || !has_other {
        return false;
    }
    wait.registration_ids.retain(|id| id != registration_id);
    true
}

/// The turn that ended is corrected once: that correction finishes what the turn handled, so the
/// waits whose outcomes it handled stay open for it and take its answer.
pub fn handling_goes_on(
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
pub fn finish_agent_waits(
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
pub fn unread_outcome(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
) -> Result<bool, DaemonError> {
    outcome_exists(tx, task, wait, false)
}

/// Whether an outcome of the wait's task or sources is still pending delivery or in flight
/// (`pending`, `submitting`, `uncertain`, `blocked`), as opposed to already delivered (`accepted`
/// or `acknowledged`) and never going to start another turn on its own.
pub fn in_flight_outcome(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
) -> Result<bool, DaemonError> {
    outcome_exists(tx, task, wait, true)
}

fn outcome_exists(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
    in_flight_only: bool,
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
    let state_predicate = if in_flight_only {
        "(NOT json_valid(i.payload) OR json_extract(i.payload,'$.state') IN ('pending','submitting','uncertain','blocked'))"
    } else {
        "(NOT json_valid(i.payload) OR json_extract(i.payload,'$.state') NOT IN ('handled','expired','failed'))"
    };
    tx.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox i
             WHERE i.room_id=?1 AND i.agent_id=?2
             AND {state_predicate}
             AND json_valid(i.payload)
             AND json_extract(i.payload,'$.kind') IN ('source_completed','source_lost','child_finished','peer_event')
             AND (json_extract(i.payload,'$.payload.task_id')=?3
                  OR EXISTS(SELECT 1 FROM json_each(json_extract(i.payload,'$.payload.task_ids')) WHERE value=?3)
                  OR EXISTS(SELECT 1 FROM json_each(?5) WHERE value=i.source_id
                      OR value=json_extract(i.payload,'$.payload.child_task_id'))
                  OR EXISTS(SELECT 1 FROM agent_registrations r WHERE r.task_id=?3
                      AND r.id IN (SELECT value FROM json_each(?4))
                      AND (r.source_id=i.source_id OR r.source_id=json_extract(i.payload,'$.payload.child_task_id')))))"
        ),
        params![
            task.room_id,
            task.agent_id,
            task.task_id,
            encode(&wait.registration_ids)?,
            encode(&orphaned_sources)?
        ],
        |row| row.get(0),
    )
    .map_err(sql)
}

/// Retires any live registration on `task` whose wake-backed watch (`timer`, `process`, `job`,
/// `terminal`, `adopted_process`) is already terminal or missing from `agent_wakes`.
pub fn retire_gone_wake_registrations(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    regs: &mut [Registration],
) -> Result<(), DaemonError> {
    for reg in regs.iter_mut() {
        if !reg.live {
            continue;
        }
        let is_wake_obligation = task.obligations.iter().any(|o| {
            o.reports_after_turn()
                && (reg.obligation_id.as_deref() == Some(o.id.as_str())
                    || reg.id == format!("completion-{}", o.id))
        });
        if is_wake_obligation && !super::wakes::wake_is_live(tx, &reg.source_id)? {
            reg.live = false;
            tx.execute(
                "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                params![reg.id, encode(reg)?],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitWakeState {
    Absent,
    InFlight,
    Settled,
}

/// State of the sweep's unique `deadline_reached` or `wait_recheck` event for `wait`:
/// - `Absent`: not emitted yet;
/// - `InFlight`: pending/submitting/uncertain/blocked, or `accepted` on a still-working turn;
/// - `Settled`: acknowledged/handled/expired/failed, or `accepted` on an ended turn (so no
///   second sweep event can ever be delivered for this wait).
fn wait_wake_state(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    wait: &AgentWait,
    kind: &str,
) -> Result<WaitWakeState, DaemonError> {
    let occurrence_id = format!("wait-{}-{kind}", wait.started_at_ms);
    let payload: Option<String> = tx
        .query_row(
            "SELECT payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4",
            params![task.room_id, task.agent_id, task.task_id, occurrence_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let Some(payload) = payload else {
        return Ok(WaitWakeState::Absent);
    };
    let event: InboxEvent = decode(&payload)?;
    match event.state.as_str() {
        "acknowledged" | "handled" | "expired" | "failed" => Ok(WaitWakeState::Settled),
        "accepted" => {
            let active_turn = event
                .target_prompt_id
                .as_deref()
                .or(event.prompt_id.as_deref());
            let Some(prompt) = active_turn else {
                return Ok(WaitWakeState::Settled);
            };
            let running = live_tasks(tx, &task.room_id, &task.agent_id)?
                .iter()
                .any(|other| {
                    other.state == ExecutionState::Working
                        && (other.prompt_id == prompt
                            || other.pending_prompt_id.as_deref() == Some(prompt))
                });
            Ok(if running {
                WaitWakeState::InFlight
            } else {
                WaitWakeState::Settled
            })
        }
        _ => Ok(WaitWakeState::InFlight),
    }
}

/// Closes a non-goal waiting task when its wait can never wake it again:
/// 1. All watched sources are gone, no outcome or sweep wake is in flight, and the wait's deadline has passed;
/// 2. All watched sources are gone, no outcome or sweep wake is in flight, and `wait_recheck` already settled;
/// 3. The wait's deadline has passed, no outcome or sweep wake is in flight, and `deadline_reached` already settled.
///
/// Never preempts a running turn that is still handling the wait's newest outcome (row 1854).
pub fn finish_expired_or_watch_gone(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    regs: &mut [Registration],
    now: u64,
) -> Result<bool, DaemonError> {
    if task.state != ExecutionState::Waiting
        || task.goal.is_some()
        || task.pending_prompt_id.is_some()
        || handler_goes_on(tx, task, None)?
    {
        return Ok(false);
    }
    let Some(wait) = task.wait.clone() else {
        return Ok(false);
    };
    let clock_rollback = now < wait.last_checked_at_ms;
    let deadline_passed = wait.deadline_ms.is_some_and(|deadline| deadline <= now)
        && now >= wait.started_at_ms
        && !clock_rollback;
    let all_dead = wait
        .registration_ids
        .iter()
        .all(|id| !regs.iter().any(|r| &r.id == id && r.live));
    if in_flight_outcome(tx, task, &wait)? {
        return Ok(false);
    }
    let recheck = wait_wake_state(tx, task, &wait, "wait_recheck")?;
    let timeout = wait_wake_state(tx, task, &wait, "deadline_reached")?;
    if recheck == WaitWakeState::InFlight || timeout == WaitWakeState::InFlight {
        return Ok(false);
    }
    let reason = if all_dead && deadline_passed {
        EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON
    } else if all_dead && recheck == WaitWakeState::Settled {
        EXPIRED_WAIT_WATCH_GONE_REASON
    } else if deadline_passed && timeout == WaitWakeState::Settled {
        EXPIRED_WAIT_DEADLINE_REASON
    } else {
        return Ok(false);
    };
    for reg in regs.iter_mut() {
        if !wait.registration_ids.contains(&reg.id) {
            continue;
        }
        if reg.live {
            reg.live = false;
            tx.execute(
                "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                params![reg.id, encode(reg)?],
            )
            .map_err(sql)?;
        }
    }
    for o in &mut task.obligations {
        if !o.requires_resolution() {
            continue;
        }
        let stale_source = o.status != "open"
            || (o.reports_after_turn() && !super::wakes::wake_is_live(tx, &o.id)?);
        if stale_source {
            o.status = "cancelled".into();
            o.dispatch_state = "cancelled".into();
        }
    }
    close(tx, task, reason.into())?;
    Ok(true)
}

fn is_expired_or_adopted_wait_close_reason(reason: &str) -> bool {
    matches!(
        reason,
        EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON
            | EXPIRED_WAIT_WATCH_GONE_REASON
            | EXPIRED_WAIT_DEADLINE_REASON
    ) || reason.starts_with("adopted by work ")
}

fn repair_done_wait_obligations(
    id: &str,
    room: &str,
    agent: &str,
    prompt: &str,
    raw: &str,
) -> Option<AgentTaskExecution> {
    let mut original = decode::<AgentTaskExecution>(raw).ok()?;
    if original.task_id != id
        || original.room_id != room
        || original.agent_id != agent
        || original.prompt_id != prompt
        || original.state != ExecutionState::Done
        || original.wait.is_some()
        || !is_expired_or_adopted_wait_close_reason(&original.reason)
        || !original
            .obligations
            .iter()
            .any(|o| o.requires_resolution() && !o.outlives_turn())
    {
        return None;
    }
    for obligation in &mut original.obligations {
        if obligation.requires_resolution() && !obligation.outlives_turn() {
            obligation.status = "cancelled".into();
            obligation.dispatch_state = "cancelled".into();
        }
    }
    let encoded = encode(&original).ok()?;
    decode_task(id, room, agent, prompt, &encoded).ok()
}

/// Row 2986: on kernel start, recover any task row that an earlier release closed as an expired
/// or adopted wait while leaving a non-outliving obligation (such as `reply-*`) open, causing
/// `decode_task` to quarantine the row and leave its agent Blocked. Genuinely corrupt rows are
/// left quarantined untouched.
pub fn repair_quarantined_expired_waits(db: &mut Connection) -> Result<(), DaemonError> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)?;
    let quarantined: Vec<(String, String, String, String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT q.id, t.room_id, t.agent_id, t.prompt_id, q.payload, t.payload
                 FROM agent_lifecycle_quarantine q
                 JOIN agent_tasks t ON t.task_id = q.id
                 WHERE q.kind = 'task'",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        rows
    };
    for (id, room, agent, prompt, quarantined_payload, current_payload) in quarantined {
        let Ok(current) = decode::<AgentTaskExecution>(&current_payload) else {
            continue;
        };
        if current.state != ExecutionState::Blocked
            || !current.reason.contains("agent_lifecycle_quarantine")
        {
            continue;
        }
        let Some(mut repaired) =
            repair_done_wait_obligations(&id, &room, &agent, &prompt, &quarantined_payload)
        else {
            continue;
        };
        repaired.revision = repaired.revision.max(current.revision) + 1;
        write_task(&tx, &repaired, Some(&current))?;
        tx.execute(
            "DELETE FROM agent_lifecycle_quarantine WHERE kind='task' AND id=?1",
            [&id],
        )
        .map_err(sql)?;
    }

    let unswept: Vec<(String, String, String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT task_id, room_id, agent_id, prompt_id, payload
                 FROM agent_tasks
                 WHERE json_valid(payload) AND json_extract(payload, '$.state') = 'done'",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        rows
    };
    for (id, room, agent, prompt, payload) in unswept {
        if decode_task(&id, &room, &agent, &prompt, &payload).is_ok() {
            continue;
        }
        let Some(mut repaired) =
            repair_done_wait_obligations(&id, &room, &agent, &prompt, &payload)
        else {
            continue;
        };
        repaired.revision += 1;
        write_task(&tx, &repaired, None)?;
    }

    tx.commit().map_err(sql)
}
