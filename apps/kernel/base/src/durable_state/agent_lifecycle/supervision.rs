// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A02: source outcomes, sweeps and owner disposition.
use super::*;
/// A turn that ended with a watched process, job, terminal watch or delegate still open left it
/// supervised (see `AgentObligation::outlives_turn`); its end closes that work. The agent hears of
/// a process as an event of its own, marked `after_turn`: the task that started it is done. A
/// delegate's end reaches its parent as `child_finished`.
fn close_outlived(
    tx: &Transaction<'_>,
    t: &mut AgentTaskExecution,
    held: Vec<Registration>,
    source: &str,
    occurrence: &str,
    success: bool,
    public_answer: &Option<serde_json::Value>,
) -> Result<(), DaemonError> {
    let mut told_elsewhere = true;
    let mut closed = false;
    for o in &mut t.obligations {
        if o.completion_source() == Some(source)
            && o.outlives_turn()
            && !(success
                && o.kind == "delegate"
                && o.dispatch_state == "accepted"
                && o.completion_task_id.is_none())
        {
            o.status = "satisfied".into();
            told_elsewhere &= o.kind == "delegate" || o.dispatch_state == "cancel_requested";
            closed = true;
        }
    }
    if !closed {
        return Ok(());
    }
    for mut reg in held {
        if reg.source_id == source && reg.live {
            reg.live = false;
            tx.execute(
                "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                params![reg.id, encode(&reg)?],
            )
            .map_err(sql)?;
        }
    }
    if !told_elsewhere {
        let mut told = super::transitions::source_end(
            t,
            source,
            occurrence,
            success,
            public_answer,
            super::transitions::EndHeardBy::Waiter,
            None,
        );
        told.payload["after_turn"] = true.into();
        event(tx, told)?;
    }
    t.revision += 1;
    save(tx, t)
}

/// Set on an end that the correction prompt names, with the calls that settle it.
const NAMED_IN_CORRECTION: &str = "named_in_correction";

/// The ends of `t`'s watched work that no turn has read. A stop the agent or the person asked for
/// is no such end: it starts no turn (row 868).
fn unread_ends(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
) -> Result<Vec<InboxEvent>, DaemonError> {
    let mut ends = Vec::new();
    let sources = t
        .obligations
        .iter()
        .filter(|o| o.reports_after_turn() && !o.stop_requested())
        .filter_map(|o| o.completion_source());
    for source in sources {
        let unread: Vec<i64> = tx
            .prepare(
                "SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3
                 AND json_extract(payload,'$.kind') IN ('source_completed','source_lost')
                 AND json_extract(payload,'$.state')='pending'
                 AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=agent_inbox.sequence)",
            )
            .and_then(|mut query| {
                query
                    .query_map(params![t.room_id, t.agent_id, source], |row| row.get(0))?
                    .collect()
            })
            .map_err(sql)?;
        for sequence in unread {
            let sequence = u64::try_from(sequence).map_err(|_| error("corrupt inbox sequence"))?;
            ends.push(get_event(tx, &t.room_id, &t.agent_id, sequence)?);
        }
    }
    Ok(ends)
}

/// `t` gets its correction turn, whose prompt names every end that is there by now.
pub fn name_unread_ends_in_correction(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
) -> Result<(), DaemonError> {
    for mut end in unread_ends(tx, t)? {
        end.payload[NAMED_IN_CORRECTION] = true.into();
        save_event(tx, &end)?;
    }
    Ok(())
}

/// `t`'s last turn is over, Done or Blocked. The end of watched work that came while that turn ran
/// and that no turn has read reaches the agent as an event of its own; left tied to the ended task
/// it would expire unread (row 2129). An end the correction prompt named starts no further turn.
pub fn tell_unread_ends_after_turn(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
) -> Result<(), DaemonError> {
    for mut end in unread_ends(tx, t)? {
        if end.payload[NAMED_IN_CORRECTION] != true {
            end.payload["after_turn"] = true.into();
            save_event(tx, &end)?;
        }
    }
    Ok(())
}

/// Ends the open delegate obligations of `t` that `release` picks, and the registrations that
/// follow them: the delegate is gone or no longer this task's. A task parked on one of them wakes
/// to see it ended.
fn release_delegates(
    tx: &Transaction<'_>,
    room: &str,
    mut t: AgentTaskExecution,
    source: &str,
    occurrence_kind: &str,
    release: impl Fn(&AgentObligation) -> bool,
) -> Result<(), DaemonError> {
    let mut released = Vec::new();
    for o in &mut t.obligations {
        if o.kind == "delegate" && o.status == "open" && release(o) {
            o.status = "cancelled".into();
            o.dispatch_state = "cancelled".into();
            released.push(o.id.clone());
        }
    }
    if released.is_empty() {
        return Ok(());
    }
    for mut reg in registrations(tx, &t.task_id)? {
        if reg.live
            && reg
                .obligation_id
                .as_ref()
                .is_some_and(|id| released.contains(id))
        {
            reg.live = false;
            tx.execute(
                "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                params![reg.id, encode(&reg)?],
            )
            .map_err(sql)?;
            if t.wait
                .as_ref()
                .is_some_and(|w| w.registration_ids.contains(&reg.id))
            {
                event(
                    tx,
                    occurrence(
                        room,
                        &t.agent_id,
                        source,
                        &format!("{occurrence_kind}-{}-{}", reg.id, t.revision),
                        "source_lost",
                        serde_json::json!({"task_id":t.task_id,"registration_id":reg.id}),
                    ),
                )?;
            }
        }
    }
    t.revision += 1;
    save(tx, &t)
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    let peer_only = matches!(&op, Operation::PeerTurnEnded { .. });
    let parent = match &op {
        Operation::PeerTurnEnded { parent, .. } => parent.clone(),
        _ => None,
    };
    let incoming = match &op {
        Operation::PeerReported { notice, .. } => notice.clone(),
        _ => None,
    };
    match op {
        Operation::Progress {
            task,
            prompt,
            receipt,
            now,
        } => {
            let mut t = load(tx, &task)?;
            current(&t, &prompt)?;
            let inserted=tx.execute("INSERT INTO agent_progress_receipts VALUES(?1,?2,?3) ON CONFLICT(task_id,receipt_id) DO NOTHING",params![task,receipt,sql_integer(now)?]).map_err(sql)?;
            if inserted != 0 {
                t.last_progress_at_ms = now;
                t.revision += 1;
                save(tx, &t)?;
            }
            Ok(Outcome::Task(t))
        }
        Operation::DelegateUnavailable {
            room,
            agent,
            reason,
            now,
        } => {
            replies::recipient_lost(tx, &room, &agent, now, Some(&reason.answer(&agent)))?;
            Ok(Outcome::Saved)
        }
        Operation::ReleaseSpawn { room, source } => {
            // An agent that is gone follows nobody.
            for t in room_tasks(tx, &room, Some(&source))? {
                for mut reg in registrations(tx, &t.task_id)? {
                    if reg.peer && reg.live {
                        reg.live = false;
                        tx.execute(
                            "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                            params![reg.id, encode(&reg)?],
                        )
                        .map_err(sql)?;
                    }
                }
            }
            for t in source_tasks(tx, &room, &source)? {
                release_delegates(tx, &room, t, &source, "spawn-released", |o| {
                    o.completion_task_id.is_none()
                        && o.resource_id.as_deref() == Some(source.as_str())
                })?;
            }
            Ok(Outcome::Saved)
        }
        Operation::ReleaseMovedDelegate { parent, delegate } => {
            tx.execute(
                "INSERT INTO agent_moved_delegates(delegate_id) VALUES(?1) ON CONFLICT DO NOTHING",
                params![delegate],
            )
            .map_err(sql)?;
            for t in obligated_agent_tasks(tx, &parent)? {
                let room = t.room_id.clone();
                release_delegates(tx, &room, t, &delegate, "delegate-moved", |o| {
                    o.resource_id.as_deref() == Some(delegate.as_str())
                })?;
            }
            Ok(Outcome::Saved)
        }
        Operation::SpawnReceipt {
            parent,
            delegate,
            obligation,
        } => {
            super::transitions::apply(
                tx,
                Operation::DispatchReceipt {
                    id: obligation.clone(),
                    accepted: true,
                    resource: Some(delegate.clone()),
                },
            )?;
            let moved: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_moved_delegates WHERE delegate_id=?1)",
                    params![delegate],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if moved {
                for t in obligated_agent_tasks(tx, &parent)? {
                    let room = t.room_id.clone();
                    release_delegates(tx, &room, t, &delegate, "delegate-moved", |o| {
                        o.id == obligation
                    })?;
                }
            }
            Ok(Outcome::Saved)
        }
        Operation::WorkerResultsReturned {
            room,
            parent,
            returned,
            handled,
            now,
        } => {
            for sequence in handled {
                super::delivery::apply(
                    tx,
                    Operation::Ack {
                        room: room.clone(),
                        agent: parent.clone(),
                        sequence,
                        handled: true,
                        reader: None,
                        now,
                    },
                )?;
            }
            for ReturnedWorkerTask { task, task_room } in returned {
                tx.execute(
                    "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success)
                     VALUES(?1,?2,?3,1) ON CONFLICT(room_id,source_id,occurrence_id) DO NOTHING",
                    params![room, format!("worker-result-returned:{task}"), parent],
                )
                .map_err(sql)?;
                tx.execute(
                    "UPDATE agent_source_occurrences SET success=1,public_answer=NULL
                     WHERE room_id=?1 AND source_id=?2 AND occurrence_id='published' AND success=0",
                    params![task_room, publication_source(&task)],
                )
                .map_err(sql)?;
            }
            Ok(Outcome::Saved)
        }
        Operation::ClaimTaskPublication {
            room,
            task,
            mut delivery,
            terminal,
        } => {
            // Row 2594: if the conversation was deleted and purged while a background sweep was
            // in flight, do not re-insert task publication or terminal outcome rows for it.
            let task_exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_tasks WHERE task_id = ?1 AND room_id = ?2 LIMIT 1)",
                    params![task, room],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if !task_exists {
                return Ok(Outcome::Saved);
            }
            let settling = terminal.is_some();
            if let Some(terminal) = terminal {
                apply(tx, *terminal)?;
            }
            // `success` 0 holds the claim not yet delivered, with what to deliver beside it.
            crate::secret_redaction::redact_json_secrets(&mut delivery);
            tx.execute(
                "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer)
                 VALUES(?1,?2,'published',0,?3) ON CONFLICT(room_id,source_id,occurrence_id)
                 DO UPDATE SET success=0,public_answer=excluded.public_answer
                 WHERE ?4 AND success=1 AND public_answer='{\"progress\":true}'",
                params![room, publication_source(&task), encode(&delivery)?, settling],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::TaskPublished { room, task, event } => {
            let settled: Option<bool> = tx.query_row(
                "SELECT terminal_outcome_recorded FROM agent_tasks WHERE task_id=?1 AND room_id=?2",
                params![task,room], |row| row.get(0)
            ).optional().map_err(sql)?;
            let Some(settled) = settled else {
                return Ok(Outcome::Saved);
            };
            // Only a quiet progress report for an assigned result leaves a
            // second telling due. Record that fact atomically with the event.
            let mut progress = false;
            if let Some(mut e) = event {
                if e.payload["success"] == true
                    && e.payload["deadline_reached"] != true
                    && e.payload["continues_in_task"].is_null()
                    && e.payload["background_work_still_running"]
                        .as_array()
                        .is_some_and(|v| !v.is_empty())
                    && finish_notice::assignment(tx, &e)? == Some(finish_notice::Notify::Results)
                {
                    if settled {
                        // The terminal claim won the race with this delivery.
                        e.payload
                            .as_object_mut()
                            .unwrap()
                            .remove("background_work_still_running");
                    } else {
                        progress = true;
                        e.occurrence_id = format!("child-progress-{task}");
                    }
                }
                super::event(tx, e)?;
            }
            tx.execute(
                "UPDATE agent_source_occurrences SET success=1,public_answer=?3
                 WHERE room_id=?1 AND source_id=?2 AND occurrence_id='published'",
                params![
                    room,
                    publication_source(&task),
                    progress.then_some(r#"{"progress":true}"#)
                ],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::PeerTurnEnded {
            parent: _,
            mut public_answer,
            room,
            agent: source,
            occurrence: id,
            success,
            now,
        }
        | Operation::PeerReported {
            mut public_answer,
            room,
            source,
            occurrence: id,
            success,
            now,
            ..
        }
        | Operation::SourceOutcome {
            mut public_answer,
            room,
            source,
            occurrence: id,
            success,
            now,
        } => {
            // Source completion does not advance the task's separate progress clock.
            let _completion_observed_at_ms = now;
            if let Some(answer) = public_answer.as_mut() {
                crate::secret_redaction::redact_json_secrets(answer);
                let job: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_wakes WHERE id=?1 AND room_id=?2 AND json_extract(payload,'$.kind')='job')", params![source, room], |row| row.get(0)).map_err(sql)?;
                let limit = if job {
                    256 * 1024
                } else if super::replies::is_reply_outcome(&id) {
                    super::replies::OUTCOME_LIMIT
                } else {
                    8_192
                };
                if encode(answer)?.len() > limit {
                    return Err(error("public answer excerpt limit"));
                }
            }
            // The turn can end before the task. Keep one occurrence so that completing the
            // task later reaches its waiters without sending a second turn to followers.
            let encoded_answer = public_answer.as_ref().map(encode).transpose()?;
            let mut notice = if source.contains('/') {
                incoming
            } else {
                super::peer_notice::facts(tx, &room, &source, &id, None)?
            };
            let first = tx.execute(
                "INSERT INTO agent_source_occurrences(room_id,source_id,occurrence_id,success,public_answer,peer_only,notice)
                 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(room_id,source_id,occurrence_id) DO NOTHING",
                params![room,source,id,success,encoded_answer,peer_only,notice.as_ref().map(encode).transpose()?],
            ).map_err(sql)? != 0;
            if !first {
                let (prior_success, answer, turn_only,stored_notice): (bool, Option<String>, bool,Option<String>) = tx
                    .query_row(
                        "SELECT success,public_answer,peer_only,notice FROM agent_source_occurrences
                     WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
                        params![room, source, id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?,r.get(3)?)),
                    )
                    .map_err(sql)?;
                notice = stored_notice.map(|s| decode(&s)).transpose()?;
                if prior_success != success {
                    return Err(error("conflicting terminal source occurrence"));
                }
                if peer_only {
                    return Ok(Outcome::Saved);
                }
                if turn_only {
                    tx.execute(
                        "UPDATE agent_source_occurrences SET peer_only=0, public_answer=COALESCE(public_answer,?4)
                         WHERE room_id=?1 AND source_id=?2 AND occurrence_id=?3",
                        params![room,source,id,encoded_answer],
                    ).map_err(sql)?;
                }
                if answer.is_some() || !turn_only {
                    public_answer = answer.map(|v| decode(&v)).transpose()?;
                }
            }
            if id == format!("task-terminal-{source}") {
                tx.execute(
                    "UPDATE agent_tasks SET terminal_outcome_recorded=1 WHERE room_id=?1 AND task_id=?2",
                    params![room, source],
                ).map_err(sql)?;
            }
            let tasks = source_tasks(tx, &room, &source)?;
            // One receipt per recipient: how an agent hears this end is chosen once for it, before
            // any of its tasks' follows change below, so all of them write the same receipt. Only
            // the creator gets the complete public answer.
            let mut roles = std::collections::BTreeMap::new();
            if public_answer.is_some() || notice.is_some() {
                let recipients: std::collections::BTreeSet<_> =
                    tasks.iter().map(|t| (&t.room_id, &t.agent_id)).collect();
                for (room, agent) in recipients {
                    let role = super::created_peers::hearing(tx, room, agent, &source, None)?;
                    roles.insert((room.clone(), agent.clone()), role);
                }
            }
            let role = |t: &AgentTaskExecution| {
                roles
                    .get(&(t.room_id.clone(), t.agent_id.clone()))
                    .copied()
                    .unwrap_or(super::transitions::EndHeardBy::Follower)
            };
            for mut t in tasks {
                let held = registrations(tx, &t.task_id);
                if peer_only {
                    // An agent follow survives every turn. Leave the task, including any
                    // delegation to this same agent, exactly as it was.
                    if held?
                        .iter()
                        .any(|reg| reg.peer && reg.live && reg.source_id == source)
                    {
                        let heard_by = role(&t);
                        event(
                            tx,
                            super::transitions::source_end(
                                &t,
                                &source,
                                &id,
                                success,
                                &public_answer,
                                heard_by,
                                notice.as_ref(),
                            ),
                        )?;
                    }
                    continue;
                }
                // A finished task is done with its sources, unless it still follows this peer or
                // ended while this source was running.
                // Row 1216: a person's card outlives a cancelled task too.
                let outlived_card = t.state == ExecutionState::Cancelled
                    && t.obligations.iter().any(|o| {
                        o.completion_source() == Some(source.as_str())
                            && o.is_person_card()
                            && o.outlives_turn()
                    });
                if (t.state == ExecutionState::Done || outlived_card)
                    && !held.as_ref().is_ok_and(|held| {
                        first
                            && held
                                .iter()
                                .any(|reg| reg.peer && reg.live && reg.source_id == source)
                    })
                {
                    if let Ok(held) = held {
                        close_outlived(tx, &mut t, held, &source, &id, success, &public_answer)?;
                    }
                    continue;
                }
                let registrations = match held {
                    Ok(regs) => regs,
                    Err(_) => {
                        quarantine::registrations(tx, &t.task_id)?;
                        t.state = ExecutionState::Blocked;
                        t.blocked_revision = t.revision + 1;
                        t.reason =
                            "Source registration is corrupt; restore the exact receipt or cancel"
                                .into();
                        t.revision += 1;
                        save(tx, &t)?;
                        continue;
                    }
                };
                // The owner was asked only because the turn ended with this work still open; its
                // success answers that, and no model is left to acknowledge it.
                let turn_end_block = success && super::transitions::blocked_by_its_turn_end(&t);
                // Its turn is over all the same: the agent hears of watched work in a new turn, but
                // not of work the person cancelled or a timer that ended without firing.
                let mut after_turn = super::transitions::blocked_by_its_turn_end(&t)
                    && t.obligations.iter().any(|o| {
                        o.completion_source() == Some(&source)
                            && o.status == "open"
                            && o.dispatch_state != "cancel_requested"
                            && o.reports_after_turn()
                            && (success || o.kind != "timer")
                    });
                let mut changed = false;
                for o in &mut t.obligations {
                    if o.completion_source() == Some(&source)
                        && o.status == "open"
                        && !(success
                            && o.kind == "delegate"
                            && o.dispatch_state == "accepted"
                            && o.completion_task_id.is_none())
                    {
                        o.status = if t.state == ExecutionState::Cancelled {
                            "cancelled"
                        } else if turn_end_block {
                            "satisfied"
                        } else if success {
                            "settling"
                        } else {
                            "failed"
                        }
                        .into();
                        // The reply of an asked agent is news too; a child's end has its own event.
                        after_turn |=
                            turn_end_block && o.kind != "delegate" && !o.reports_after_turn();
                        changed = true;
                    }
                }
                let obligations_changed = changed;
                let mut peers_ended = false;
                for mut reg in registrations {
                    if reg.source_id == source
                        && reg.live
                        && (!reg.peer || first)
                        && !(success && super::delegation::unbound(&t, &reg))
                    {
                        peers_ended |= reg.peer;
                        if !super::peer_follows::outlives(tx, &reg, &id)? {
                            reg.live = false;
                            tx.execute(
                                "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                                params![reg.id, encode(&reg)?],
                            )
                            .map_err(sql)?;
                        }
                        changed = true;
                    }
                }
                if turn_end_block
                    && !t
                        .obligations
                        .iter()
                        .any(AgentObligation::requires_resolution)
                {
                    t.state = ExecutionState::Done;
                    t.reason.clear();
                }
                if changed {
                    let mut e = super::transitions::source_end(
                        &t,
                        &source,
                        &id,
                        success,
                        &public_answer,
                        if !peers_ended || obligations_changed {
                            super::transitions::EndHeardBy::Waiter
                        } else {
                            role(&t)
                        },
                        notice.as_ref(),
                    );
                    // A wake that only names an ended or blocked task is retired; this is still news.
                    if after_turn {
                        e.payload["after_turn"] = true.into();
                    }
                    let told = event(tx, e)?;
                    // The child's end was already handled through its child_finished, or the
                    // run's end told by the agent's notification of it, so its receipt arrives
                    // handled: it settles what it reports as a handled ack does.
                    if told.state == "handled"
                        && (folded_into_handled_child_end(tx, &told)? || run_end_told(tx, &told)?)
                    {
                        for o in &mut t.obligations {
                            if o.completion_source() == Some(&source)
                                && matches!(o.status.as_str(), "failed" | "settling")
                            {
                                o.status = "satisfied".into();
                            }
                        }
                    }
                    t.revision += 1;
                    save(tx, &t)?;
                }
            }
            if first {
                if let (Some(parent), Some(facts)) = (parent, &notice) {
                    super::peer_notice::waiting_child(tx, parent, &source, &id, facts)?;
                }
                super::peer_follows::turn_ended(
                    tx,
                    &room,
                    &source,
                    &id,
                    success,
                    public_answer.as_ref(),
                    now,
                )?;
            }
            if peer_only {
                return Ok(Outcome::Saved);
            }
            replies::forward_to_sender_room(
                tx,
                &room,
                &source,
                &id,
                success,
                public_answer.clone(),
                now,
            )?;
            replies::reconcile_source(tx, &room, &source)?;
            if !success && !id.starts_with("task-terminal-") {
                replies::recipient_lost(tx, &room, &source, now, public_answer.as_ref())?;
            }
            Ok(Outcome::Saved)
        }
        Operation::Sweep {
            now,
            busy_recipients,
            vault_wait_recipients,
            held_work,
        } => {
            let mut changed = vec![];
            let mut folded = false;
            for mut t in waiting_tasks(tx)? {
                // An earlier task's wait folded into a newer one in this pass: read the saved task.
                if folded {
                    if let Ok(fresh) = load(tx, &t.task_id) {
                        t = fresh;
                    }
                }
                if t.state == ExecutionState::Waiting {
                    let mut regs = match registrations(tx, &t.task_id) {
                        Ok(regs) => regs,
                        Err(_) => {
                            quarantine::registrations(tx, &t.task_id)?;
                            t.state = ExecutionState::Blocked;
                            t.blocked_revision = t.revision + 1;
                            t.reason="Source registration is corrupt; owner must restore the exact source receipt".into();
                            t.revision += 1;
                            save(tx, &t)?;
                            changed.push(t);
                            continue;
                        }
                    };
                    super::settled_waits::retire_gone_wake_registrations(tx, &t, &mut regs)?;
                    if super::settled_waits::finish(tx, &mut t, now, None)? {
                        t.revision += 1;
                        save(tx, &t)?;
                        changed.push(t);
                        continue;
                    }
                    let next_check_in = t.goal.as_ref().and_then(|goal| goal.next_check_in_ms);
                    let source_deadline = if let Some(wait) = t.wait.as_ref() {
                        wakes::source_deadline(tx, &t, &wait.registration_ids)?
                    } else {
                        None
                    };
                    let settled = super::settled_waits::is_settled(tx, &t)?;
                    // Row 470: a wait of timers and watches that times out beside a newer task of
                    // the same agent starts no turn of its own; the newer task holds the agent.
                    let timing_out = t.goal.is_none()
                        && !settled
                        && t.wait.as_ref().is_some_and(|w| {
                            w.deadline_ms.is_some_and(|d| d <= now)
                                && now >= w.started_at_ms
                                && now >= w.last_checked_at_ms
                                && w.registration_ids
                                    .iter()
                                    .all(|id| regs.iter().any(|r| &r.id == id && r.live))
                        });
                    if timing_out {
                        match super::folded_waits::timed_out(tx, &t)? {
                            super::folded_waits::Timeout::Own => {}
                            super::folded_waits::Timeout::Quiet => continue,
                            super::folded_waits::Timeout::Folded => {
                                folded = true;
                                changed.push(load(tx, &t.task_id)?);
                                continue;
                            }
                        }
                    }
                    if super::settled_waits::finish_expired_or_watch_gone(
                        tx, &mut t, &mut regs, now,
                    )? {
                        t.revision += 1;
                        save(tx, &t)?;
                        changed.push(t);
                        continue;
                    }
                    let unread = match t.wait.as_ref() {
                        Some(w) => super::settled_waits::unread_outcome(tx, &t, w)?,
                        None => false,
                    };
                    if let Some(w) = t.wait.as_mut() {
                        let clock_rollback = now < w.last_checked_at_ms;
                        w.last_checked_at_ms = w.last_checked_at_ms.max(now);
                        let dead = w
                            .registration_ids
                            .iter()
                            .any(|id| !regs.iter().any(|r| &r.id == id && r.live));
                        let check_in = next_check_in.filter(|due| {
                            *due <= now
                                && source_deadline.is_none_or(|deadline| deadline > now)
                                && !dead
                                && now >= w.started_at_ms
                                && !clock_rollback
                        });
                        // An unread outcome is the wake when its source already ended.
                        let needs_wake = if dead {
                            !unread
                        } else {
                            w.deadline_ms.is_some_and(|deadline| deadline <= now)
                                || now < w.started_at_ms
                                || clock_rollback
                                || check_in.is_some()
                        };
                        // A settled wait held back by the agent's other work has nothing to re-check.
                        if !settled && needs_wake {
                            let kind = if dead {
                                "wait_recheck"
                            } else {
                                "deadline_reached"
                            };
                            let occurrence_id = check_in.map_or_else(
                                || format!("wait-{}-{kind}", w.started_at_ms),
                                |due| format!("{}{due}", super::goals::CHECK_IN_OCCURRENCE_PREFIX),
                            );
                            let e = occurrence(
                                &t.room_id,
                                &t.agent_id,
                                &t.task_id,
                                &occurrence_id,
                                kind,
                                serde_json::json!({"task_id":t.task_id,"reason":"re-evaluate"}),
                            );
                            event(tx, e)?;
                        }
                        save(tx, &t)?;
                    }
                }
            }
            // Outside recipients (room '') are pulled by their holders, never delivered here.
            let mut q=tx.prepare("SELECT sequence,room_id,agent_id,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id>'' AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.state') NOT IN ('accepted','acknowledged','handled','expired','failed') ELSE 1 END ORDER BY sequence").map_err(sql)?;
            let rows = q
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })
                .map_err(sql)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql)?;
            drop(q);
            let mut events = vec![];
            for (sequence, room, agent, source, id, payload) in rows {
                match decode_inbox(sequence, &room, &agent, &source, &id, &payload) {
                    Ok(e) => events.push(e),
                    Err(_) => {
                        quarantine::retain(tx, "delivery", &sequence.to_string(), &payload)?;
                        let mut e = occurrence(
                            &room,
                            &agent,
                            &source,
                            &id,
                            "delivery_corrupt",
                            serde_json::json!({"diagnostic":"receipt quarantined; owner reconciliation required"}),
                        );
                        e.sequence =
                            u64::try_from(sequence).map_err(|_| error("corrupt inbox sequence"))?;
                        e.state = "blocked".into();
                        save_event(tx, &e)?;
                        let mut t = quarantine::task(
                            format!("delivery-{sequence}"),
                            room,
                            agent,
                            format!("delivery-{sequence}"),
                        );
                        t.reason="Delivery receipt is quarantined; never replay it without exact reconciliation".into();
                        save(tx, &t)?;
                        changed.push(t);
                    }
                }
            }
            for mut e in events {
                if e.state == "pending"
                    && (matches!(e.kind.as_str(), "work_cancelled" | "access_ended")
                        || e.quiet_notice())
                {
                    continue;
                }
                if e.state == "submitting"
                    && e.submit_epoch.is_none()
                    && e.provider_run_id.is_none()
                    && e.target_prompt_id.is_none()
                    && vault_wait_recipients
                        .iter()
                        .any(|(room, agent)| room == &e.room_id && agent == &e.agent_id)
                {
                    // Waiting for owner input before I/O does not consume a provider receipt window.
                    e.attempted_at_ms = Some(now);
                    save_event(tx, &e)?;
                    continue;
                }
                let mut owner_held = false;
                if refused_wake(&e) {
                    for task in live_tasks(tx, &e.room_id, &e.agent_id)? {
                        if task.state == ExecutionState::Blocked
                            && task.wait.is_some()
                            && delivery_belongs_to_task(tx, &e, &task)?
                        {
                            owner_held = true;
                            break;
                        }
                    }
                }
                if owner_held {
                    continue;
                }
                let mut clock_quarantined = false;
                let mut start_failure = None;
                let deadline_start = if e.state == "pending" {
                    // Busy refusals are normal queueing, not missing receipts.
                    // The next idle refusal starts a new bounded window.
                    if busy_recipients
                        .iter()
                        .any(|(room, agent)| room == &e.room_id && agent == &e.agent_id)
                        || held_work.iter().any(|(room, agent, work)| {
                            room == &e.room_id
                                && agent == &e.agent_id
                                && !super::work_correlated(&e, work)
                        })
                    {
                        tx.execute(
                            "DELETE FROM agent_inbox_refusals WHERE sequence=?1",
                            [sql_integer(e.sequence)?],
                        )
                        .map_err(sql)?;
                        super::start_failures::clear(tx, e.sequence)?;
                        continue;
                    }
                    // A start that keeps failing has its own budget: attempts with growing
                    // pauses, not the refusal window of an agent that merely did not answer.
                    start_failure = super::start_failures::get(tx, e.sequence)?;
                    if let Some(failure) = &start_failure {
                        if failure.attempts < super::start_failures::START_ATTEMPTS {
                            continue;
                        }
                    }
                    let at = tx.query_row(
                        "SELECT first_refused_at_ms, typeof(first_refused_at_ms) || ':' || hex(CAST(first_refused_at_ms AS BLOB)) FROM agent_inbox_refusals WHERE sequence=?1",
                        [sql_integer(e.sequence)?],
                        |r| Ok((r.get::<_, i64>(0), r.get::<_, String>(1)?)),
                    ).optional().map_err(sql)?;
                    match at {
                        None => None,
                        Some((Ok(at), _)) if at >= 0 => Some(at as u64),
                        Some((_, raw)) => {
                            // Preserve type and bytes, even for unreadable text.
                            // Only this event enters the existing owner block.
                            quarantine::retain(tx, "refusal-clock", &e.sequence.to_string(), &raw)?;
                            clock_quarantined = true;
                            None
                        }
                    }
                } else {
                    e.attempted_at_ms
                };
                if e.state == "pending"
                    && (clock_quarantined
                        || start_failure.is_some()
                        || deadline_start.is_some_and(|at| {
                            // Receipt time can advance during Sweep's awaited pre-work.
                            // Tolerate that race (and small clock rollbacks), but
                            // still block clocks beyond the delivery window.
                            at > now.saturating_add(DELIVERY_TIMEOUT_MS)
                                || now.saturating_sub(at) >= DELIVERY_TIMEOUT_MS
                        }))
                {
                    // A delivery with a provider attempt but no receipt is settled by the
                    // kernel before this sweep (`settle_interrupted_deliveries`). What is
                    // left refused before any provider I/O, so nothing is unconfirmed.
                    // The reason names the start error once the attempts are spent.
                    let refusal_reason = match &start_failure {
                        Some(failure) => format!(
                            "Wake delivery failed: the agent could not start after {} attempts: {}.",
                            failure.attempts, failure.error
                        ),
                        None => "Wake delivery failed: the agent could not start.".to_owned(),
                    };
                    if !clock_quarantined {
                        if matches!(e.kind.as_str(), "deadline_reached" | "wait_recheck") {
                            // The wait can only produce this occurrence once. Keep a refused
                            // wake deliverable so the wait resumes after the workspace returns.
                            tx.execute(
                                "UPDATE agent_inbox_refusals SET first_refused_at_ms=?2 WHERE sequence=?1",
                                params![sql_integer(e.sequence)?, sql_integer(now)?],
                            )
                            .map_err(sql)?;
                            continue;
                        }
                        super::delivery_failure::fail_undelivered(
                            tx,
                            &mut e,
                            DelegateGoneReason::FailedStart,
                            now,
                        )?;
                        settle_refused_wake(tx, &e, &mut changed, now, &refusal_reason)?;
                        continue;
                    }
                    let reason = format!(
                        "Delivery {} refusal clock is quarantined; owner must restore authoritative state or cancel",
                        e.sequence
                    );
                    e.state = "blocked".into();
                    save_event(tx, &e)?;
                    // Only the task this delivery belongs to waits on its
                    // reconciliation; unrelated work of the recipient continues.
                    let mut matched = false;
                    for mut t in live_tasks(tx, &e.room_id, &e.agent_id)? {
                        if t.room_id == e.room_id
                            && t.agent_id == e.agent_id
                            && !matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled)
                            && delivery_belongs_to_task(tx, &e, &t)?
                        {
                            matched = true;
                            if t.state == ExecutionState::Blocked {
                                continue;
                            }
                            t.state = ExecutionState::Blocked;
                            t.blocked_revision = t.revision + 1;
                            t.reason = reason.clone();
                            t.revision += 1;
                            save(tx, &t)?;
                            record_block_cause(tx, &t, true)?;
                            changed.push(t);
                        }
                    }
                    if !matched {
                        let id = format!("delivery-{}", e.sequence);
                        let mut task = new_task(e.room_id, e.agent_id, id, e.provider_run_id, now);
                        task.state = ExecutionState::Blocked;
                        task.blocked_revision = task.revision;
                        task.reason = reason;
                        save(tx, &task)?;
                        record_block_cause(tx, &task, true)?;
                        changed.push(task);
                    }
                }
            }
            Ok(Outcome::Swept(changed))
        }
        Operation::CancelTask {
            task,
            owner,
            revision,
        } => cancel_task(tx, &task, &owner, revision, CancelReason::Owner),
        Operation::CancelTaskByAgent {
            task,
            owner,
            revision,
        } => cancel_task(tx, &task, &owner, revision, CancelReason::Agent),
        Operation::HandOverOwnerStop { task, revision } => {
            let mut stopped = load(tx, &task)?;
            if stopped.revision == revision && stopped.stopped_by_owner() {
                stopped.reason = HANDING_OVER_REASON.into();
                stopped.revision += 1;
                save(tx, &stopped)?;
            }
            Ok(Outcome::Task(stopped))
        }
        Operation::KeepOwnerStop { task, revision } => {
            let mut stopped = load(tx, &task)?;
            if stopped.revision == revision && stopped.handing_over() {
                stopped.reason = OWNER_CANCELLED_REASON.into();
                stopped.revision += 1;
                save(tx, &stopped)?;
            }
            Ok(Outcome::Saved)
        }
        Operation::LiftOwnerStop { task, revision } => {
            let mut stopped = load(tx, &task)?;
            if stopped.revision == revision && stopped.handing_over() {
                stopped.reason = HANDED_OVER_REASON.into();
                stopped.revision += 1;
                save(tx, &stopped)?;
            }
            Ok(Outcome::Saved)
        }
        Operation::NoteTurnCancel { task, initiator } => {
            let mut t = load(tx, &task)?;
            let noted = match initiator {
                CancelInitiator::Owner => OWNER_CANCELLED_REASON,
                CancelInitiator::Agent if t.reason == OWNER_CANCELLED_REASON => {
                    OWNER_CANCELLED_REASON
                }
                CancelInitiator::Agent => AGENT_CANCELLED_REASON,
            };
            if !matches!(
                t.state,
                ExecutionState::Done | ExecutionState::Cancelled | ExecutionState::Blocked
            ) && t.pending_prompt_id.is_none()
                && t.reason != noted
            {
                t.reason = noted.into();
                save(tx, &t)?;
            }
            Ok(Outcome::Task(t))
        }
        Operation::RetireRestartFailure {
            task,
            revision,
            later_prompt,
            now,
        } => {
            let mut t = load(tx, &task)?;
            // Admission must not abandon a goal, owned work, or an uncertain receipt. The rows of
            // the later turn itself are its own delivery, not work left behind.
            let unresolved: bool = tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') IS NOT ?3 AND (json_extract(payload,'$.state') IN ('blocked','submitting','uncertain') OR (json_extract(payload,'$.state')='pending' AND {WAKE_KIND})) ELSE 1 END)"),
                params![t.room_id, t.agent_id, later_prompt], |r| r.get(0),
            ).map_err(sql)?;
            // A Blocked task is not waiting: its pending prompt and wait are what its ended
            // attempt left behind, and a wait on a live source shows as a live registration.
            // Only an interrupted attempt is superseded: a block the agent raised for its owner
            // (a question, a decision) stays until the owner answers it.
            if t.state != ExecutionState::Blocked
                || t.blocked_revision != revision
                || !is_interrupted_block(tx, &t)?
                || t.owns_unfinished_work()
                || unresolved
                || registrations(tx, &t.task_id)?.iter().any(|r| r.live)
            {
                return Ok(Outcome::Task(t));
            }
            // An interrupted wake turn keeps the wait and wake prompt it was dispatched with;
            // with its source settled and handled nothing can consume them.
            t.wait = None;
            t.pending_prompt_id = None;
            t.state = ExecutionState::Cancelled;
            t.reason = "Superseded by a later turn of the same agent; it holds no open work".into();
            t.pending_prompt_id = None;
            t.wait = None;
            t.last_progress_at_ms = now;
            t.revision += 1;
            save(tx, &t)?;
            Ok(Outcome::Task(t))
        }
        Operation::AnswerTaskQuestion {
            room,
            task,
            revision,
            reply,
            now,
        } => {
            let mut t = load(tx, &task)?;
            if t.room_id != room
                || t.state != ExecutionState::Blocked
                || t.blocked_revision != revision
                || t.owner_action != Some(TaskOwnerAction::Question)
            {
                return Err(error("task question has already closed"));
            }
            let Some(reply) = reply else {
                return apply(
                    tx,
                    Operation::OwnerResponse {
                        task,
                        revision,
                        resume: false,
                        initiator: CancelInitiator::Owner,
                        now,
                    },
                );
            };
            super::goals::clock(&mut t, now);
            let source = format!("owner-question-{task}-{revision}");
            let answer = event(
                tx,
                occurrence(
                    &room,
                    &t.agent_id,
                    &source,
                    "answered",
                    "source_completed",
                    serde_json::json!({
                        "task_id":task,
                        "success":true,
                        "public_answer":{
                            "kind":"interaction","status":"answered",
                            "question":t.reason,"reply":reply,
                        }
                    }),
                ),
            )?;
            // The source has already ended. Its registration ties the pending
            // receipt to the retained wait until the original turn settles.
            let registration = Registration {
                id: format!("completion-{source}"),
                task_id: task,
                source_id: answer.source_id,
                obligation_id: None,
                source_cursor: 0,
                live: false,
                peer: false,
            };
            tx.execute(
                "INSERT INTO agent_registrations VALUES(?1,?2,?3)",
                params![
                    registration.id,
                    registration.task_id,
                    encode(&registration)?
                ],
            )
            .map_err(sql)?;
            // The existing inbox admission binds this receipt to the same task.
            // Its retry restores this wait if a provider refuses before I/O.
            t.state = ExecutionState::Waiting;
            t.owner_action = None;
            t.pending_prompt_id = None;
            t.last_progress_at_ms = now;
            t.wait = Some(AgentWait {
                registration_ids: vec![registration.id],
                deadline_ms: Some(now.saturating_add(DEFAULT_WAIT_TIMEOUT_MS)),
                started_at_ms: now,
                inbox_cursor: answer.sequence.saturating_sub(1),
                last_checked_at_ms: now,
            });
            t.reason = "The owner answered the question; the answer is in the inbox".into();
            t.revision += 1;
            save(tx, &t)?;
            Ok(Outcome::Task(t))
        }
        Operation::OwnerResponse {
            task,
            revision,
            resume,
            initiator,
            now,
        } => {
            let mut t = load(tx, &task)?;
            if t.state != ExecutionState::Blocked || t.blocked_revision != revision {
                return Err(error("owner response is stale"));
            }
            let quarantined:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_lifecycle_quarantine WHERE kind='task' AND id=?1)",[&task],|r|r.get(0)).map_err(sql)?;
            if resume && quarantined {
                return Err(error(
                    "quarantined obligation coverage must be restored before resume; explicit cancellation remains available",
                ));
            }
            if resume {
                registrations(tx, &t.task_id)?;
            }
            let mut q = tx.prepare("SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND json_extract(payload,'$.state') IN ('blocked','submitting','uncertain')").map_err(sql)?;
            let deliveries = q
                .query_map(params![t.room_id, t.agent_id], |r| r.get::<_, i64>(0))
                .map_err(sql)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql)?;
            drop(q);
            // Only this task's own unsettled deliveries hold its Resume: another turn's message
            // on its way in keeps its place in the agent's queue either way.
            for sequence in deliveries {
                let mut event = get_event(
                    tx,
                    &t.room_id,
                    &t.agent_id,
                    u64::try_from(sequence).map_err(|_| error("corrupt delivery sequence"))?,
                )?;
                if !delivery_belongs_to_task(tx, &event, &t)? {
                    continue;
                }
                if resume {
                    return Err(error(format!(
                        "unconfirmed delivery of inbox event {} to task {} must receive its exact provider receipt or be explicitly cancelled before resume",
                        event.sequence, t.task_id
                    )));
                }
                event.state = "failed".into();
                save_event(tx, &event)?;
            }
            let retry_wake = resume && t.wait.is_some() && pending_refused_wake(tx, &t)?;
            let blocked_revision = t.blocked_revision;
            super::goals::clock(&mut t, now);
            t.state = if retry_wake {
                ExecutionState::Waiting
            } else if resume {
                ExecutionState::Working
            } else {
                ExecutionState::Cancelled
            };
            if !resume {
                let reason = if initiator == CancelInitiator::Agent {
                    CancelReason::Agent
                } else {
                    CancelReason::Owner
                };
                cancel_intent(tx, &mut t, reason)?;
            }
            t.owner_action = None;
            if !retry_wake {
                t.wait = None;
            }
            t.revision += 1;
            if resume {
                if let Some(g) = &mut t.goal {
                    g.paused = false;
                    g.continuation_sequence += 1;
                    g.next_check_in_ms = None;
                }
                t.pending_prompt_id = if retry_wake {
                    None
                } else {
                    Some(format!(
                        "{}{}-{}",
                        super::goals::OWNER_RESUME_PROMPT_PREFIX,
                        t.task_id,
                        t.revision
                    ))
                };
                t.last_progress_at_ms = now;
                if let Some(goal) = &t.goal {
                    audit::audit(
                        tx,
                        "goal.owner_resume",
                        &t.task_id,
                        serde_json::json!({
                            "task_id":t.task_id, "goal_id":goal.id,
                            "objective_revision":goal.objective_revision,
                            "prompt_id":t.pending_prompt_id, "action":"resume",
                            "blocked_revision":blocked_revision, "resumed_revision":t.revision,
                            "at_ms":now,
                        }),
                    )?;
                }
            }
            save(tx, &t)?;
            Ok(Outcome::Task(t))
        }
        _ => Err(error("invalid supervision operation")),
    }
}
/// Shown to the person on the Stopped stripe; the supervised cancellation state itself stays in the task's obligations.
pub const OWNER_CANCELLED_REASON: &str = "Stopped by you";
/// An agent's cancel ends the turn; the agent stays reachable, so this is not `stopped_by_owner`.
pub const AGENT_CANCELLED_REASON: &str = "Stopped by an agent";
/// The agent's time limit ended this task; clearing or extending the limit makes it reachable again.
pub const DEADLINE_CANCELLED_REASON: &str = "deadline reached";
/// The owner's Stop ended this task, and the agent is moving to a new parent: it stays stopped
/// until the moved team runs within the new parent's limits.
pub const HANDING_OVER_REASON: &str = "Stopped by you, moving to a new parent";
/// The owner's Stop ended this task, and the agent then got a new parent: it is reachable again.
pub const HANDED_OVER_REASON: &str = "Stopped by you, then given a new parent";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    Owner,
    Agent,
    Deadline,
}

impl CancelReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Owner => OWNER_CANCELLED_REASON,
            Self::Agent => AGENT_CANCELLED_REASON,
            Self::Deadline => DEADLINE_CANCELLED_REASON,
        }
    }
}

fn cancel_task(
    tx: &Transaction<'_>,
    task: &str,
    owner: &str,
    revision: u64,
    reason: CancelReason,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, task)?;
    if t.owner_user_id.is_empty() || t.owner_user_id != owner || t.revision != revision {
        return Err(error(
            "stale or foreign owner cancellation; reload the agent in its owning room and retry",
        ));
    }
    match t.state {
        // A failure can have cancelled it already and left its diagnostic as the reason. An
        // accepted Stop is still a decision to stop: record it, or nothing that goes on with a
        // failed turn (a usage-limit resume) can tell the cancel from the failure.
        ExecutionState::Cancelled => {
            // The owner's Stop while the agent moves to a new parent ends that handover: the
            // agent stays stopped, and the move's completion no longer lifts it.
            if !t.cancelled_on_purpose() || (reason == CancelReason::Owner && t.handing_over()) {
                t.reason = reason.as_str().into();
                t.revision += 1;
                save(tx, &t)?;
            }
        }
        // The turn is over and stays so: Stop only ends the work it left running. The owner's Stop
        // still keeps the agent stopped, as for any turn it ends.
        ExecutionState::Done => {
            if cancel_retained_work(&mut t) {
                if reason == CancelReason::Owner {
                    t.reason = OWNER_CANCELLED_REASON.into();
                    keep_agent_stopped(tx, &t)?;
                }
                t.revision += 1;
                save(tx, &t)?;
            }
        }
        _ => {
            cancel_intent(tx, &mut t, reason)?;
            t.revision += 1;
            save(tx, &t)?;
        }
    }
    Ok(Outcome::Task(t))
}
/// Message delivery reads the stop from the agent's newest task, so an owner's Stop of an older
/// task that retains work marks the newest finished one too; the owner's next prompt starts a
/// newer task and ends the stop.
fn keep_agent_stopped(
    tx: &Transaction<'_>,
    stopped: &AgentTaskExecution,
) -> Result<(), DaemonError> {
    let Some(mut newest) = super::tasks_where(
        tx,
        "room_id=?1 AND agent_id=?2",
        params![stopped.room_id, stopped.agent_id],
    )?
    .pop() else {
        return Ok(());
    };
    if newest.task_id != stopped.task_id
        && matches!(
            newest.state,
            ExecutionState::Done | ExecutionState::Cancelled
        )
        && newest.reason != OWNER_CANCELLED_REASON
    {
        newest.reason = OWNER_CANCELLED_REASON.into();
        newest.revision += 1;
        save(tx, &newest)?;
    }
    Ok(())
}
/// Asks for the end of the work a Done task retains; its end closes the obligation without
/// waking the agent, whom Stop told to stand down. A person's card is no work: the person still
/// answers it (row 1216).
fn cancel_retained_work(task: &mut AgentTaskExecution) -> bool {
    let mut any = false;
    for obligation in task
        .obligations
        .iter_mut()
        .filter(|o| o.outlives_turn() && !o.is_person_card())
    {
        obligation.dispatch_state = "cancel_requested".into();
        any = true;
    }
    any
}
/// Cancels `task` and retires its registrations and obligations under `reason`.
pub fn cancel_intent(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    reason: CancelReason,
) -> Result<(), DaemonError> {
    super::goals::clock(task, crate::session::unix_epoch_ms());
    if let Some(g) = &mut task.goal {
        g.next_check_in_ms = None;
    }
    task.state = ExecutionState::Cancelled;
    task.wait = None;
    task.reason = reason.as_str().into();
    for obligation in &mut task.obligations {
        // Row 1216: the person's open card is not work the cancel ends; its answer still wakes
        // the agent.
        if obligation.is_person_card() && obligation.status == "open" {
            continue;
        }
        if matches!(obligation.status.as_str(), "failed" | "settling")
            || matches!(obligation.kind.as_str(), "reply" | "message")
        {
            obligation.status = "cancelled".into();
        } else if matches!(obligation.status.as_str(), "open" | "settling") {
            obligation.dispatch_state = "cancel_requested".into();
        }
    }
    let regs = match registrations(tx, &task.task_id) {
        Ok(regs) => regs,
        Err(_) => {
            quarantine::registrations(tx, &task.task_id)?;
            // Explicit cancellation invalidates subscriptions, while the task's
            // resource obligations remain supervised until physical settlement.
            tx.execute(
                "DELETE FROM agent_registration_labels WHERE registration_id IN (SELECT id FROM agent_registrations WHERE task_id=?1)",
                [&task.task_id],
            )
            .map_err(sql)?;
            tx.execute(
                "DELETE FROM agent_registrations WHERE task_id=?1",
                [&task.task_id],
            )
            .map_err(sql)?;
            Vec::new()
        }
    };
    for mut registration in regs {
        // Cancelling the turn does not stop the agent following a peer.
        if registration.peer {
            continue;
        }
        registration.live = false;
        tx.execute(
            "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
            params![registration.id, encode(&registration)?],
        )
        .map_err(sql)?;
    }
    let notice = occurrence(
        &task.room_id,
        &task.agent_id,
        &task.task_id,
        "owner-cancelled",
        "work_cancelled",
        serde_json::json!({
            "cancelled_work_id": task.task_id,
            "reason": task.reason,
            "message": match reason {
                CancelReason::Agent => {
                    "Another agent cancelled this work and everything it kept open. Keep it cancelled; a message from an agent is new work."
                }
                CancelReason::Deadline => {
                    "The agent's time limit ended this work and everything it kept open. Keep it cancelled until the limit is extended or cleared and new work starts."
                }
                CancelReason::Owner => {
                    "The owner cancelled this work and everything it kept open. Keep it cancelled unless the owner starts new work."
                }
            },
        }),
    );
    // A cancellation is context for the next turn, never a new turn that
    // revives stopped work. It remains in the inbox until the agent handles it.
    event(tx, notice)?;
    Ok(())
}

// An uncertain receipt blocks recipient dispatch, but abandoning it is an
// exact task disposition. Cancelling unrelated work cannot release this fence.
fn delivery_belongs_to_task(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    task: &AgentTaskExecution,
) -> Result<bool, DaemonError> {
    if task.task_id == format!("delivery-{}", event.sequence)
        || event
            .payload
            .get("task_id")
            .and_then(serde_json::Value::as_str)
            == Some(task.task_id.as_str())
        || event
            .payload
            .get("task_ids")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str() == Some(task.task_id.as_str()))
            })
    {
        return Ok(true);
    }
    for prompt in [
        event.target_prompt_id.as_deref(),
        event.prompt_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if for_turn(tx, &event.room_id, &event.agent_id, prompt)?
            .is_some_and(|bound| bound.task_id == task.task_id)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A terminal receipt cannot leave its source outcome waiting for a turn.
fn settle_refused_wake(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    changed: &mut Vec<AgentTaskExecution>,
    now: u64,
    reason: &str,
) -> Result<(), DaemonError> {
    if !event.is_source_outcome() {
        return Ok(());
    }
    for mut task in live_tasks(tx, &event.room_id, &event.agent_id)? {
        if task.state != ExecutionState::Waiting || !delivery_belongs_to_task(tx, event, &task)? {
            continue;
        }
        let mut released = false;
        for obligation in &mut task.obligations {
            if matches!(obligation.status.as_str(), "settling" | "failed")
                && obligation
                    .completion_source()
                    .is_some_and(|source| event.reports_source(source))
            {
                obligation.status = "cancelled".into();
                released = true;
            }
        }
        let finished = super::settled_waits::finish(tx, &mut task, now, None)?;
        if finished {
            task.state = ExecutionState::Cancelled;
            task.reason = reason.to_owned();
        }
        if released || finished {
            task.revision += 1;
            save(tx, &task)?;
            changed.push(task);
        }
    }
    Ok(())
}

fn refused_wake(event: &InboxEvent) -> bool {
    event.state == "pending"
        && event.kind != "message"
        && event.attempted_at_ms.is_some()
        && event.submit_epoch.is_none()
}

fn pending_refused_wake(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
) -> Result<bool, DaemonError> {
    let mut query = tx.prepare("SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND json_extract(payload,'$.state')='pending'").map_err(sql)?;
    let sequences = query
        .query_map(params![task.room_id, task.agent_id], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    for sequence in sequences {
        let event = get_event(
            tx,
            &task.room_id,
            &task.agent_id,
            u64::try_from(sequence).map_err(|_| error("corrupt inbox sequence"))?,
        )?;
        if refused_wake(&event) && delivery_belongs_to_task(tx, &event, task)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Records why `t` is Blocked at its current `blocked_revision`: an interrupted attempt the kernel
/// blocked (a later turn may supersede it), or a block for the owner (never superseded).
pub fn record_block_cause(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
    interrupted: bool,
) -> Result<(), DaemonError> {
    if interrupted && t.state == ExecutionState::Blocked {
        tx.execute(
            "INSERT INTO agent_interrupted_blocks(task_id,blocked_revision) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET blocked_revision=excluded.blocked_revision",
            params![t.task_id, sql_integer(t.blocked_revision)?],
        )
    } else {
        tx.execute(
            "DELETE FROM agent_interrupted_blocks WHERE task_id=?1",
            params![t.task_id],
        )
    }
    .map_err(sql)?;
    Ok(())
}

/// Whether `t`'s current block is an interrupted attempt the kernel recorded.
pub fn is_interrupted_block(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
) -> Result<bool, DaemonError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_interrupted_blocks WHERE task_id=?1 AND blocked_revision=?2)",
        params![t.task_id, sql_integer(t.blocked_revision)?],
        |r| r.get(0),
    )
    .map_err(sql)
}
