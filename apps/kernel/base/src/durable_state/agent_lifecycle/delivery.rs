// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02: inbox ordering and exact receipt policy.
use super::*;
use super::{QUEUED_MESSAGE, WAKE_KIND};
/// A receipt or submission binding for one row settles every row of its
/// batch: they share one prompt, so they share its exact outcome.
pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    if let Operation::StartFailed {
        room,
        agent,
        sequence,
        error,
        waits_on_owner,
        now,
    } = op
    {
        return apply_start_failed_batch(tx, &room, &agent, sequence, &error, waits_on_owner, now);
    }
    if let Operation::SettleInterruptedDelivery {
        room,
        agent,
        sequence,
        detail,
        now,
    } = op
    {
        let lead = get_event(tx, &room, &agent, sequence)?;
        if !matches!(lead.state.as_str(), "submitting" | "uncertain" | "blocked") {
            return Ok(Outcome::Event(lead));
        }
        // Snapshot siblings before mutating any row, since recovering a non-message lead clears
        // its prompt_id.
        let members = siblings(tx, &room, &agent, sequence)?;
        let settle_one = |row_sequence: u64, kind: &str| -> Result<Outcome, DaemonError> {
            if kind == "message" && detail.is_some() {
                let mut row = get_event(tx, &room, &agent, row_sequence)?;
                let _ = super::unread_steers::take_ended_target(tx, row.sequence)?;
                if row.state == "blocked" {
                    let id = format!("delivery-{}", row.sequence);
                    if let Some(mut task) = for_turn(tx, &row.room_id, &row.agent_id, &id)? {
                        if task.task_id == id
                            && task.state == ExecutionState::Blocked
                            && task.obligations.is_empty()
                        {
                            task.state = ExecutionState::Done;
                            task.reason = "Delivery receipt reconciled".into();
                            task.revision += 1;
                            save(tx, &task)?;
                        }
                    }
                }
                super::delivery_failure::fail_undelivered_with_detail(
                    tx,
                    &mut row,
                    DelegateGoneReason::InterruptedByRestart,
                    detail.as_deref(),
                    now,
                )?;
                return Ok(Outcome::Event(row));
            }
            let state = if kind == "message" {
                "failed"
            } else {
                "recovered"
            };
            apply_row(
                tx,
                Operation::Receipt {
                    room: room.clone(),
                    agent: agent.clone(),
                    sequence: row_sequence,
                    state: state.into(),
                    now,
                },
            )
        };
        let lead_outcome = settle_one(lead.sequence, &lead.kind)?;
        for member in members {
            let Some(row) = find_event(tx, &room, &agent, member)? else {
                continue;
            };
            if !matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked") {
                continue;
            }
            settle_one(row.sequence, &row.kind)?;
        }
        return Ok(lead_outcome);
    }
    let (room, agent, sequence) = match &op {
        Operation::Receipt {
            room,
            agent,
            sequence,
            ..
        }
        | Operation::BindSubmission {
            room,
            agent,
            sequence,
            ..
        } => (room.clone(), agent.clone(), *sequence),
        _ => return apply_row(tx, op),
    };
    if let Operation::BindSubmission {
        prompt,
        before_send: true,
        ..
    } = &op
    {
        let lead = get_event(tx, &room, &agent, sequence)?;
        match send_boundary(tx, &lead, prompt)? {
            SendBoundary::Send => {}
            SendBoundary::Withdrawn => {
                return Ok(Outcome::Event(get_event(tx, &room, &agent, sequence)?));
            }
            SendBoundary::Cut => return Ok(Outcome::Cut),
        }
    }
    let members = siblings(tx, &room, &agent, sequence)?;
    let lead = apply_row(tx, op.clone())?;
    for member in members {
        let Some(row) = find_event(tx, &room, &agent, member)? else {
            continue;
        };
        if !matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked") {
            continue;
        }
        let op = match op.clone() {
            Operation::Receipt {
                room,
                agent,
                state,
                now,
                ..
            } => Operation::Receipt {
                room,
                agent,
                sequence: member,
                state,
                now,
            },
            Operation::BindSubmission {
                room,
                agent,
                prompt,
                target,
                run,
                submit_epoch,
                now,
                before_send,
                ..
            } => Operation::BindSubmission {
                room,
                agent,
                sequence: member,
                prompt,
                target,
                run,
                submit_epoch,
                now,
                before_send,
            },
            _ => unreachable!(),
        };
        apply_row(tx, op)?;
    }
    Ok(lead)
}

fn apply_start_failed_row(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
    error: &str,
    waits_on_owner: bool,
    now: u64,
) -> Result<(InboxEvent, Option<super::start_failures::StartFailure>), DaemonError> {
    let Outcome::Event(e) = apply_row(
        tx,
        Operation::Receipt {
            room: room.into(),
            agent: agent.into(),
            sequence,
            state: "rejected".into(),
            now,
        },
    )?
    else {
        unreachable!()
    };
    let failure = if e.state == "pending" {
        Some(super::start_failures::record(
            tx,
            e.sequence,
            error,
            waits_on_owner,
            now,
        )?)
    } else {
        None
    };
    Ok((e, failure))
}

fn apply_start_failed_batch(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
    error: &str,
    waits_on_owner: bool,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let members = siblings(tx, room, agent, sequence)?;
    let (lead, mut worst) =
        apply_start_failed_row(tx, room, agent, sequence, error, waits_on_owner, now)?;
    let mut events = vec![lead];
    for member in members {
        let Some(row) = find_event(tx, room, agent, member)? else {
            continue;
        };
        if !matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked") {
            continue;
        }
        let (settled, failure) =
            apply_start_failed_row(tx, room, agent, member, error, waits_on_owner, now)?;
        events.push(settled);
        if let Some(candidate) = failure {
            if worst
                .as_ref()
                .is_none_or(|current| candidate.attempts > current.attempts)
            {
                worst = Some(candidate);
            }
        }
    }
    Ok(Outcome::StartFailed {
        events,
        failure: worst,
    })
}

/// A message still waiting for its recipient's next turn: neither urgent nor read.
fn queued_message(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
) -> Result<InboxEvent, DaemonError> {
    let e = get_event(tx, room, agent, sequence)?;
    let read: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox_shown WHERE sequence=?1)",
            [sql_integer(sequence)?],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if e.kind != "message" || e.state != "pending" || e.urgent || read {
        return Err(error("this message is no longer queued"));
    }
    Ok(e)
}

/// Whether `e` is a timer wake, either directly from its payload or from its `agent_wakes` row.
pub fn is_timer_event_in(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    if e.is_timer_event() {
        return Ok(true);
    }
    if !e.is_source_outcome() {
        return Ok(false);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_wakes WHERE id=?1 AND json_extract(payload,'$.kind')='timer')",
        [&e.source_id],
        |r| r.get(0),
    )
    .map_err(sql)
}

#[allow(clippy::too_many_arguments)]
fn try_attempt(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
    prompt: &str,
    target: Option<String>,
    run: Option<String>,
    now: u64,
    work: Option<String>,
    through: u64,
) -> Result<AttemptOutcome, DaemonError> {
    let mut e = get_event(tx, room, agent, sequence)?;
    if work
        .as_deref()
        .is_some_and(|work| !super::work_correlated(&e, work))
    {
        return Err(error("event is outside the authorized work binding"));
    }
    if e.kind == "message" {
        super::deadlines::ensure_before_deadline(tx, room, agent)?;
    }
    if e.state != "pending" {
        return Ok(AttemptOutcome::AlreadyAdmitted(e));
    }
    // An urgent row goes ahead of earlier non-urgent rows and quarantined `blocked` rows:
    // - while steering (`target.is_some()`), only an unattempted urgent row steers a
    //   running turn and preserves FIFO order with earlier unattempted urgent rows;
    // - while idle (`target.is_none()`), any pending urgent row (including one previously
    //   deferred or rejected) may pass held, backed-off or quarantined older rows.
    // In-flight (`submitting`) and unconfirmed (`uncertain`) deliveries still serialize first.
    let idle_urgent = target.is_none() && e.urgent;
    let steer_urgent = target.is_some() && e.urgent && e.attempted_at_ms.is_none();
    let urgent_bypass = idle_urgent || steer_urgent;
    let correlated = super::WORK_CORRELATED.replace("?3", "?5");
    let (earlier, in_flight): (i64, i64) = tx
        .query_row(
            &format!(
                "SELECT count(*), coalesce(sum(CASE WHEN json_valid(payload) AND json_extract(payload,'$.state') IN ('submitting','uncertain') THEN 1 ELSE 0 END), 0) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence<>?3 AND CASE WHEN json_valid(payload) THEN (?4=1 AND json_extract(payload,'$.state') IN ('submitting','uncertain')) OR (?4=0 AND json_extract(payload,'$.state') IN ('submitting','uncertain','blocked')) OR (sequence<?3 AND json_extract(payload,'$.state')='pending' AND {WAKE_KIND} AND NOT ({QUEUED_MESSAGE}) AND (?5 IS NULL OR {correlated}) AND (?4=0 OR (?6=1 AND json_extract(payload,'$.urgent')=1 AND json_extract(payload,'$.attempted_at_ms') IS NULL))) ELSE 1 END"
            ),
            params![
                room,
                agent,
                sql_integer(sequence)?,
                urgent_bypass,
                work,
                steer_urgent
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    if earlier != 0 {
        return Ok(AttemptOutcome::EarlierMustSettle {
            in_flight: in_flight != 0,
        });
    }
    // Owner Resume/correction already owns the next turn. Do not let
    // an idle inbox attempt race its admission into a second task.
    if target.is_none()
        && e.kind != "message"
        && continuing_tasks(tx, room, agent)?.iter().any(|t| {
            t.room_id == room
                && t.agent_id == agent
                && t.pending_prompt_id.is_some()
                && (e.payload["task_id"].as_str() == Some(t.task_id.as_str())
                    || e.payload["task_ids"].as_array().is_some_and(|ids| {
                        ids.iter().any(|id| id.as_str() == Some(t.task_id.as_str()))
                    }))
        })
    {
        return Ok(AttemptOutcome::ContinuationPending);
    }
    replies::bind(tx, &e, target.as_deref(), prompt)?;
    let mut slot = WakeSlot::new(live_tasks(tx, room, agent)?);
    slot.take(&e);
    admit(tx, &mut e, prompt, target.as_deref(), run.as_deref(), now)?;
    // One wake covers every row it may deliver; the rows share this
    // prompt and settle together through its receipt. A reply
    // request is answered by its own turn, so it is never batched,
    // and a prompt resumes one task, so a row that wakes a second
    // task starts the next wake (`agent_delivery_batch` plans the
    // same batch through the same slot).
    if !e.reply_requested {
        for mut member in recipient_events_between(tx, room, agent, e.sequence, through)? {
            if member.reply_requested {
                break;
            }
            if !batch_member(&member, target.is_some(), work.as_deref()) {
                continue;
            }
            if !slot.take(&member) {
                break;
            }
            admit(
                tx,
                &mut member,
                prompt,
                target.as_deref(),
                run.as_deref(),
                now,
            )?;
        }
    }
    Ok(AttemptOutcome::Admitted(e))
}

/// A wake whose prompt carried the event's text needs nothing more from the agent, unless the
/// event asks something of it: a decision, a reply, a loss, or an ended child limit.
fn settles_on_receipt(tx: &Transaction<'_>, e: &InboxEvent) -> Result<bool, DaemonError> {
    if e.reply_requested || e.needs_handling() || needs_answer(e) {
        return Ok(false);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox_shown WHERE sequence=?1)",
        [sql_integer(e.sequence)?],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn apply_row(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    match op {
        Operation::Send {
            task,
            prompt,
            event: e,
        } => {
            let mut t = load(tx, &task)?;
            super::working_questions::working_turn(tx, &mut t, &prompt)?;
            // A message to another room lives in the recipient's room and names the sender's.
            let sender_room = e.payload["sender_room_id"].as_str().unwrap_or(&e.room_id);
            if e.source_id != t.agent_id || sender_room != t.room_id || e.kind != "message" {
                return Err(error("message source binding invalid"));
            }
            let admitted = event(tx, e)?;
            tx.execute("INSERT INTO agent_delegation_messages VALUES(?1,?2,?3) ON CONFLICT(sequence) DO NOTHING",params![sql_integer(admitted.sequence)?,t.task_id,t.prompt_id]).map_err(sql)?;
            if admitted.reply_requested {
                let id = format!("reply-{}", admitted.sequence);
                if !t.obligations.iter().any(|o| o.id == id) {
                    let source = format!("agent-event-{}-{}", admitted.agent_id, admitted.sequence);
                    t.obligations.push(AgentObligation {
                        id: id.clone(),
                        kind: "reply".into(),
                        completion_task_id: None,
                        resource_id: Some(source.clone()),
                        status: "open".into(),
                        dispatch_state: "accepted".into(),
                    });
                    let reg = Registration {
                        id: format!("completion-{id}"),
                        task_id: t.task_id.clone(),
                        source_id: source,
                        obligation_id: Some(id),
                        source_cursor: 0,
                        live: true,
                        peer: false,
                    };
                    tx.execute(
                        "INSERT INTO agent_registrations VALUES(?1,?2,?3)",
                        params![reg.id, reg.task_id, encode(&reg)?],
                    )
                    .map_err(sql)?;
                    t.revision += 1;
                    save(tx, &t)?;
                }
            }
            replies::settle_named_reply(tx, &admitted)?;
            Ok(Outcome::Event(admitted))
        }
        Operation::WithdrawReply {
            room,
            agent,
            sequence,
            now,
        } => {
            replies::withdraw(tx, &room, &agent, sequence, now)?;
            Ok(Outcome::Saved)
        }
        Operation::BindReplyRepeat {
            room,
            agent,
            original_task,
            repeat_task,
        } => {
            replies::bind_repeat(tx, &room, &agent, &original_task, &repeat_task)?;
            Ok(Outcome::Saved)
        }
        Operation::Occur(e) => Ok(Outcome::Event(event(tx, e)?)),
        Operation::Attempt {
            room,
            agent,
            sequence,
            prompt,
            target,
            run,
            now,
            work,
            through,
        } => match try_attempt(
            tx, &room, &agent, sequence, &prompt, target, run, now, work, through,
        )? {
            AttemptOutcome::Admitted(e) => Ok(Outcome::Event(e)),
            AttemptOutcome::AlreadyAdmitted(_) => Err(error(
                "delivery is already admitted; reconcile its exact receipt",
            )),
            AttemptOutcome::EarlierMustSettle { .. } => {
                Err(error("earlier recipient delivery must settle first"))
            }
            AttemptOutcome::ContinuationPending => {
                Err(error("task continuation must settle before inbox delivery"))
            }
        },
        Operation::TryAttempt {
            room,
            agent,
            sequence,
            prompt,
            target,
            run,
            now,
            work,
            through,
        } => Ok(Outcome::Attempt(try_attempt(
            tx, &room, &agent, sequence, &prompt, target, run, now, work, through,
        )?)),
        Operation::MarkRead {
            room,
            agent,
            sequences,
            reader,
        } => {
            // Shown first: a reply request read while still pending is bound to the reading turn
            // before an urgent message is promoted out of pending below.
            apply_row(
                tx,
                Operation::MarkShown {
                    room: room.clone(),
                    agent: agent.clone(),
                    sequences: sequences.clone(),
                    reader,
                },
            )?;
            for sequence in &sequences {
                tx.execute(
                    "INSERT OR IGNORE INTO agent_inbox_read(sequence) SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3",
                    params![room, agent, sql_integer(*sequence)?],
                )
                .map_err(sql)?;
                let Some(mut event) = find_event(tx, &room, &agent, *sequence)? else {
                    continue;
                };
                if event.kind == "message" && event.state == "pending" && event.urgent {
                    // An explicit recipient read delivered the deferred message in this turn.
                    // Keep its acknowledgement pending without scheduling another turn.
                    event.state = "accepted".into();
                    save_event(tx, &event)?;
                    super::wakes::record_delivery(tx, &event)?;
                    notify_delayed_message_delivered(
                        tx,
                        &event,
                        true,
                        crate::session::unix_epoch_ms(),
                    )?;
                }
            }
            Ok(Outcome::Saved)
        }
        Operation::MarkShown {
            room,
            agent,
            sequences,
            reader,
        } => {
            for sequence in sequences {
                tx.execute(
                    "INSERT OR IGNORE INTO agent_inbox_shown(sequence) SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3",
                    params![room, agent, sql_integer(sequence)?],
                )
                .map_err(sql)?;
                super::replies::read_in_turn(tx, &room, &agent, sequence, reader.as_ref())?;
                // The turn it was delivered to has read it now. One still on its way can be refused,
                // and one that waits for a turn of its own still gets that turn.
                if let Some(event) = find_event(tx, &room, &agent, sequence)?
                    .filter(|event| event.state == "accepted")
                {
                    let now = crate::session::unix_epoch_ms();
                    super::wait_takeovers::end_got(tx, &event, None)?;
                    notify_delayed_message_delivered(tx, &event, false, now)?;
                    if settles_on_receipt(tx, &event)? {
                        let _ = apply_row(
                            tx,
                            Operation::Ack {
                                room: room.clone(),
                                agent: agent.clone(),
                                sequence,
                                handled: event.is_source_outcome(),
                                now,
                                reader: None,
                            },
                        )?;
                    }
                }
            }
            Ok(Outcome::Saved)
        }
        Operation::Expire {
            room,
            agent,
            sequence,
        } => {
            let mut e = get_event(tx, &room, &agent, sequence)?;
            if e.state != "pending" {
                return Err(error("cannot expire an admitted or uncertain delivery"));
            }
            e.state = "expired".into();
            save_event(tx, &e)?;
            super::wakes::record_delivery(tx, &e)?;
            Ok(Outcome::Event(e))
        }
        Operation::ReleaseQueuedMessage {
            room,
            agent,
            sequence,
        } => {
            super::deadlines::ensure_before_deadline(tx, &room, &agent)?;
            let mut e = queued_message(tx, &room, &agent, sequence)?;
            e.urgent = true;
            save_event(tx, &e)?;
            Ok(Outcome::Event(e))
        }
        Operation::CancelQueuedMessage {
            room,
            agent,
            sequence,
            now,
        } => {
            let mut e = queued_message(tx, &room, &agent, sequence)?;
            apply_row(
                tx,
                Operation::Expire {
                    room,
                    agent,
                    sequence,
                },
            )?;
            e.state = "expired".into();
            super::replies::recipient_declined(tx, &e, now)?;
            Ok(Outcome::Event(e))
        }
        Operation::Defer {
            room,
            agent,
            sequence,
            now,
        } => {
            let mut e = get_event(tx, &room, &agent, sequence)?;
            if e.state != "pending" {
                return Err(error("cannot defer an admitted attempt"));
            }
            // Unsupported steering stays queued for idle delivery; this marker
            // prevents repeated steering, but is not an admitted-attempt clock.
            e.attempted_at_ms.get_or_insert(now);
            save_event(tx, &e)?;
            super::wakes::record_delivery(tx, &e)?;
            Ok(Outcome::Event(e))
        }
        Operation::MarkDeliveryNotice {
            room,
            agent,
            sequence,
        } => {
            let Some(mut e) = find_event(tx, &room, &agent, sequence)? else {
                return Ok(Outcome::Saved);
            };
            if e.kind != "message" || !e.urgent || !e.payload["sender_kernel_id"].is_null() {
                return Ok(Outcome::Event(e));
            }
            if e.payload[super::NOTIFY_SENDER_ON_DELIVERY] != true {
                e.payload[super::NOTIFY_SENDER_ON_DELIVERY] = true.into();
                save_event(tx, &e)?;
            }
            if matches!(e.state.as_str(), "accepted" | "acknowledged" | "handled") {
                let via_inbox_read = e.prompt_id.is_none() && e.target_prompt_id.is_none();
                if via_inbox_read
                    || e.target_prompt_id.is_none()
                    || super::unread_steers::shown(tx, e.sequence)?
                {
                    notify_delayed_message_delivered(
                        tx,
                        &e,
                        via_inbox_read,
                        crate::session::unix_epoch_ms(),
                    )?;
                }
            }
            Ok(Outcome::Event(e))
        }
        Operation::NotifyMessageWaiting {
            room,
            agent,
            sequence,
            reason,
            now,
        } => {
            let Some(e) = find_event(tx, &room, &agent, sequence)? else {
                return Ok(Outcome::Saved);
            };
            if notify_delayed_message_waiting(tx, &e, &reason, now)? {
                Ok(Outcome::Event(e))
            } else {
                Ok(Outcome::Saved)
            }
        }
        Operation::NotifyUndeliveredMessages {
            room,
            agent,
            recipient_name,
            reason,
            now,
        } => {
            let notified = notify_undelivered_messages(
                tx,
                &room,
                agent.as_deref(),
                recipient_name.as_deref(),
                reason,
                now,
            )?;
            Ok(Outcome::Events(notified))
        }
        Operation::BindSubmission {
            room,
            agent,
            sequence,
            prompt,
            target,
            run,
            submit_epoch,
            now,
            ..
        } => {
            let mut e = get_event(tx, &room, &agent, sequence)?;
            if e.prompt_id.as_deref() != Some(&prompt)
                || e.target_prompt_id != target
                || !matches!(
                    e.state.as_str(),
                    "submitting"
                        | "uncertain"
                        | "blocked"
                        | "accepted"
                        | "acknowledged"
                        | "handled"
                )
            {
                return Err(error("submission does not match the admitted event prompt"));
            }
            // Provider I/O consumes the wait that Begin kept for this wake, and with it the
            // goal's next check-in on that wait: a send boundary that gives the task its wait
            // back finds both. A reconciled submission cannot consume a newer wait.
            if e.submit_epoch.is_none() && e.state == "submitting" {
                if let Some(mut task) = for_turn(tx, &room, &agent, &prompt)? {
                    if task.state == ExecutionState::Working
                        && !super::goals::is_check(&task, &prompt)
                        && task.wait.take().is_some()
                    {
                        if let Some(g) = &mut task.goal {
                            g.next_check_in_ms = None;
                        }
                        task.revision += 1;
                        save(tx, &task)?;
                    }
                }
            }
            if e.provider_run_id.as_deref() != Some(&run) || e.submit_epoch != Some(submit_epoch) {
                e.provider_run_id = Some(run);
                e.submit_epoch = Some(submit_epoch);
                e.attempted_at_ms = Some(now);
                // A handled outcome remains handled across provider recovery.
                if !matches!(e.state.as_str(), "acknowledged" | "handled") {
                    e.state = "submitting".into();
                }
                save_event(tx, &e)?;
            }
            Ok(Outcome::Event(e))
        }
        Operation::WithdrawRetiredSend {
            room,
            agent,
            sequence,
            prompt,
        } => {
            let e = get_event(tx, &room, &agent, sequence)?;
            match send_boundary(tx, &e, &prompt)? {
                SendBoundary::Cut => Ok(Outcome::Cut),
                SendBoundary::Send | SendBoundary::Withdrawn => {
                    Ok(Outcome::Event(get_event(tx, &room, &agent, sequence)?))
                }
            }
        }
        Operation::Receipt {
            room,
            agent,
            sequence,
            state,
            now,
        } => {
            if !matches!(
                state.as_str(),
                "accepted" | "rejected" | "uncertain" | "recovered" | "failed"
            ) {
                return Err(error("invalid delivery receipt"));
            }
            let mut e = get_event(tx, &room, &agent, sequence)?;
            if !matches!(e.state.as_str(), "submitting" | "uncertain" | "blocked") {
                return Err(error("receipt does not match a pending delivery"));
            }
            let target_ended =
                state != "uncertain" && super::unread_steers::take_ended_target(tx, e.sequence)?;
            // A timeout-only task is an owner projection of this delivery,
            // not provider work. Keep a terminal row so the next runtime sweep
            // retracts its interaction, without suppressing the pending retry.
            if e.state == "blocked" {
                let id = format!("delivery-{}", e.sequence);
                if let Some(mut task) = for_turn(tx, &e.room_id, &e.agent_id, &id)? {
                    if task.task_id == id
                        && task.state == ExecutionState::Blocked
                        && task.obligations.is_empty()
                    {
                        task.state = ExecutionState::Done;
                        task.reason = "Delivery receipt reconciled".into();
                        task.revision += 1;
                        save(tx, &task)?;
                    }
                }
            }
            if state == "failed" {
                super::delivery_failure::fail_undelivered(
                    tx,
                    &mut e,
                    DelegateGoneReason::FailedStart,
                    now,
                )?;
                return Ok(Outcome::Event(e));
            }
            // "recovered": the kernel's own restart, not the agent, spent the time since an
            // earlier busy refusal, so the retry starts with a full refusal budget.
            if state == "recovered" {
                tx.execute(
                    "DELETE FROM agent_inbox_refusals WHERE sequence=?1",
                    [sql_integer(e.sequence)?],
                )
                .map_err(sql)?;
            }
            let refused = matches!(state.as_str(), "rejected" | "recovered");
            e.state = if refused {
                super::wakes::requeued_state(&e).into()
            } else {
                state
            };
            if refused {
                if let Some(prompt) = e.prompt_id.as_deref() {
                    revert_refused_wake(tx, &e, prompt)?;
                }
                // Steering is a busy refusal even when its receipt arrives
                // after the turn ends or the admitted attempt times out.
                if e.state == "pending" && e.target_prompt_id.is_none() {
                    tx.execute(
                        "INSERT INTO agent_inbox_refusals VALUES(?1,?2) ON CONFLICT(sequence) DO NOTHING",
                        params![sql_integer(e.sequence)?, sql_integer(now)?],
                    ).map_err(sql)?;
                }
                e.prompt_id = None;
                e.target_prompt_id = None;
                e.provider_run_id = None;
                e.submit_epoch = None;
            }
            save_event(tx, &e)?;
            super::wakes::record_delivery(tx, &e)?;
            super::delegation::bind_message(tx, &e)?;
            if e.state == "accepted" {
                super::unread_steers::revert_late_receipt(tx, &mut e, target_ended)?;
            }
            // The turn a wake started keeps it, also when its text did not fit into the wake. A steer
            // its turn has not read yet can still go back to pending.
            if e.state == "accepted"
                && (e.target_prompt_id.is_none() || super::unread_steers::shown(tx, e.sequence)?)
            {
                super::wait_takeovers::end_got(tx, &e, None)?;
            }
            // A definite rejection may put a message back in the queue after the deadline's
            // first pass. Settle that message before another worker can try to deliver it.
            if e.kind == "message" && e.state == "pending" {
                match super::deadlines::ensure_before_deadline(tx, &room, &agent) {
                    Err(error) if crate::error::is_agent_deadline_refusal(&error) => {
                        super::delivery_failure::fail_undelivered(
                            tx,
                            &mut e,
                            DelegateGoneReason::AgentDeadlineReached,
                            now,
                        )?;
                    }
                    result => result?,
                }
            }
            replies::reconcile_event(tx, &e)?;
            if e.state == "accepted"
                && (e.target_prompt_id.is_none() || super::unread_steers::shown(tx, e.sequence)?)
            {
                notify_delayed_message_delivered(tx, &e, false, now)?;
            }
            if e.state == "accepted" && settles_on_receipt(tx, &e)? {
                if let Outcome::Event(acked) = apply_row(
                    tx,
                    Operation::Ack {
                        room,
                        agent,
                        sequence,
                        handled: e.is_source_outcome(),
                        now,
                        reader: None,
                    },
                )? {
                    e = acked;
                }
            }
            Ok(Outcome::Event(e))
        }
        Operation::StartFailed { .. } => unreachable!("handled in apply"),
        Operation::Ack {
            room,
            agent,
            sequence,
            handled,
            now,
            reader,
        } => {
            let mut e = get_event(tx, &room, &agent, sequence)?;
            if matches!(e.state.as_str(), "submitting" | "uncertain" | "blocked") {
                return Err(error(
                    "inbox acknowledgement cannot repair uncertain delivery",
                ));
            }
            let already_handled = e.state == "handled";
            let handling_turn = super::settled_waits::handling_turn(tx, &e, reader.as_ref())?;
            if !handled && e.kind == "child_time_limit_ended" && !already_handled {
                return Err(error(
                    "handle the child's ended time limit first, then acknowledge with handled: true",
                ));
            }
            super::replies::read_in_turn(tx, &room, &agent, sequence, reader.as_ref())?;
            // Reading a pending check-in during independent work is not admission
            // of its goal continuation. Keep it deliverable through the shared owner.
            if e.state == "pending"
                && matches!(e.kind.as_str(), "deadline_reached" | "wait_recheck")
                && live_tasks(tx, &room, &agent)?.iter().any(|task| {
                    task.goal.is_some()
                        && task.state == ExecutionState::Waiting
                        && task.room_id == room
                        && task.agent_id == agent
                        && (e.payload["task_id"].as_str() == Some(task.task_id.as_str())
                            || e.payload["task_ids"].as_array().is_some_and(|ids| {
                                ids.iter()
                                    .any(|id| id.as_str() == Some(task.task_id.as_str()))
                            }))
                })
            {
                return Err(error(
                    "goal check-in must be admitted to its task before acknowledgement",
                ));
            }
            if (e.state == "failed" || (already_handled && !handled))
                || (e.state == "expired"
                    && (!handled
                        || !live_tasks(tx, &room, &agent)?
                            .iter()
                            .any(|task| unresolved_source_outcome(task, &e))))
            {
                return Ok(Outcome::Event(e));
            }
            if !already_handled {
                super::wait_takeovers::end_got(tx, &e, reader.as_ref())?;
                e.state = if handled { "handled" } else { "acknowledged" }.into();
                save_event(tx, &e)?;
                super::wakes::record_delivery(tx, &e)?;
                if handled && e.is_source_outcome() {
                    record_outcome_turn(tx, &e, handling_turn.as_deref())?;
                }
            }
            // A loss handled while Blocked keeps its failed obligation until
            // owner Resume. A repeated ACK can then reconcile that disposition
            // without replaying delivery or advancing the same receipt's clock.
            if handled && e.is_source_outcome() {
                // Only a turn still at work closes a wait by handling its outcome. A repeated ACK
                // after the receipt turn ended names a finished turn: the wait answers for itself.
                let tasks = live_tasks(tx, &room, &agent)?;
                let closing_turn = handling_turn.filter(|turn| {
                    tasks.iter().any(|t| {
                        t.state == ExecutionState::Working
                            && (t.prompt_id == *turn || t.pending_prompt_id.as_ref() == Some(turn))
                    })
                });
                for mut t in tasks {
                    if t.room_id != room
                        || t.agent_id != agent
                        // MP-08/MP-10/MP-11: a loss ACK cannot override the owner's Blocked decision.
                        || (t.state == ExecutionState::Blocked && e.is_loss())
                        || matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled)
                    {
                        continue;
                    }
                    let mut changed = false;
                    for o in &mut t.obligations {
                        if o.completion_source()
                            .is_some_and(|source| e.reports_source(source))
                            && matches!(o.status.as_str(), "failed" | "settling")
                        {
                            o.status = "satisfied".into();
                            changed = true;
                        }
                    }
                    // Handling an actual resource outcome is progress; a receipt ACK alone is not.
                    let belongs = e.payload["task_id"].as_str() == Some(t.task_id.as_str())
                        || e.payload["task_ids"].as_array().is_some_and(|ids| {
                            ids.iter().any(|id| id.as_str() == Some(t.task_id.as_str()))
                        });
                    // A Blocked task awaits its owner: another task's outcome that merely
                    // names it as a subscriber must not move its revision.
                    let finished_wait =
                        super::settled_waits::finish(tx, &mut t, now, closing_turn.as_deref())?;
                    if changed
                        || finished_wait
                        || (!already_handled && belongs && t.state != ExecutionState::Blocked)
                    {
                        let timer_outcome = is_timer_event_in(tx, &e)?;
                        // Closing a timer obligation is required bookkeeping,
                        // but even rearming one-shot timers cannot buy progress.
                        if !timer_outcome && t.state != ExecutionState::Blocked {
                            t.last_progress_at_ms = now;
                        }
                        t.revision += 1;
                        save(tx, &t)?;
                    }
                }
            }
            Ok(Outcome::Event(e))
        }
        Operation::AckEach {
            room,
            agent,
            sequences,
            handled,
            now,
            reader,
        } => {
            let (mut acknowledged, mut unsettled, mut other_work) =
                (Vec::new(), Vec::new(), Vec::new());
            for sequence in sequences {
                let event = get_event(tx, &room, &agent, sequence)?;
                // Delivery may have moved since the caller read the row.
                if matches!(event.state.as_str(), "submitting" | "uncertain" | "blocked") {
                    unsettled.push(sequence);
                    continue;
                }
                // A range ack (`through`) never acknowledges another task's timer event.
                if reader
                    .as_ref()
                    .is_some_and(|reader| event.belongs_to_other_task(reader))
                    && is_timer_event_in(tx, &event)?
                {
                    other_work.push(sequence);
                    continue;
                }
                apply_row(
                    tx,
                    Operation::Ack {
                        room: room.clone(),
                        agent: agent.clone(),
                        sequence,
                        handled,
                        now,
                        reader: reader.clone(),
                    },
                )
                .map_err(|e| {
                    error(format!(
                        "event {sequence}: {e}; nothing in this batch was acknowledged"
                    ))
                })?;
                acknowledged.push(sequence);
            }
            Ok(Outcome::AckedEach {
                acknowledged,
                unsettled,
                other_work,
            })
        }
        _ => Err(error("invalid delivery operation")),
    }
}

/// Records, on every unfinished task of the agent that waits on the source `e` reports, the turn
/// that handled `e`: the newest one is the turn whose end closes the wait, and the answer of that
/// turn is what the wait publishes, whether the publisher or that turn's end records it first.
/// A receipt read outside a delivered turn, or handled after that turn ended, names no turn, and the
/// task then answers for itself.
fn record_outcome_turn(
    tx: &Transaction<'_>,
    e: &InboxEvent,
    turn: Option<&str>,
) -> Result<(), DaemonError> {
    let child = (e.kind == "child_finished")
        .then(|| e.payload["child_task_id"].as_str())
        .flatten();
    tx.execute(
        "UPDATE agent_tasks SET outcome_turn_prompt_id=?3 WHERE room_id=?1 AND agent_id=?2 \
         AND (state IS NULL OR state NOT IN ('done','cancelled')) \
         AND task_id IN (SELECT task_id FROM agent_registrations WHERE source_id IN (?4,?5))",
        params![e.room_id, e.agent_id, turn, e.source_id, child],
    )
    .map_err(sql)?;
    Ok(())
}

// A wake the provider never accepted did not run: the task keeps its wait.
// The pending event retries later.
fn revert_refused_wake(
    tx: &Transaction<'_>,
    event: &InboxEvent,
    prompt: &str,
) -> Result<(), DaemonError> {
    for mut t in live_tasks(tx, &event.room_id, &event.agent_id)? {
        if t.room_id == event.room_id
            && t.agent_id == event.agent_id
            && t.state == ExecutionState::Working
            && t.wait.is_some()
            && (t.pending_prompt_id.as_deref() == Some(prompt) || t.prompt_id == prompt)
        {
            t.state = ExecutionState::Waiting;
            t.pending_prompt_id = None;
            t.revision += 1;
            save(tx, &t)?;
        }
    }
    Ok(())
}

/// What the send boundary did with a prompt before any of it reached the provider (row 619).
#[derive(Debug)]
enum SendBoundary {
    /// Nothing changed: the prompt is sent as rendered.
    Send,
    /// Every row was a fire its timer's cancel retired: nothing is sent.
    Withdrawn,
    /// Retired fires were cut out of a batch that also carries live rows: the prompt is sent
    /// again, rendered from the rows it still carries.
    Cut,
}

/// The send boundary of a prompt, the last point before provider I/O: fires their timers' cancels
/// retired, none of them bound to a send yet, never reach the provider. They expire in the
/// transaction that would have bound the send, so no turn starts for them or reads them, also
/// when the delivery sweep already counted the waiting prompt as taken. A fire already sent is
/// not touched: its receipt settles it.
///
/// A prompt that carries only such fires is withdrawn; the fires keep the prompt, so the dispatch
/// ends that prompt and a repeated dispatch finds it withdrawn again. In a batch with live rows
/// the fires leave the prompt and name it in `CUT_FROM_PROMPT`, and the tasks it gave their waits
/// back in `CUT_RELEASED_TASKS`; the live rows keep their delivery and receipt. Every send of the
/// prompt is rendered from them and runs those waits' rows again, after a restart too.
/// A steer is not cut: its text is already in the running turn's history.
fn send_boundary(
    tx: &Transaction<'_>,
    lead: &InboxEvent,
    prompt: &str,
) -> Result<SendBoundary, DaemonError> {
    if lead.prompt_id.as_deref() != Some(prompt) {
        return Ok(SendBoundary::Send);
    }
    let batch = prompt_events(tx, &lead.room_id, &lead.agent_id, prompt)?;
    let unsent_retired = |e: &InboxEvent| {
        e.is_retired_fire()
            && e.submit_epoch.is_none()
            && !matches!(e.state.as_str(), "handled" | "failed")
    };
    if batch.iter().all(unsent_retired) {
        for mut e in batch.into_iter().filter(|e| e.state != "expired") {
            e.state = "expired".into();
            save_event(tx, &e)?;
            super::wakes::record_delivery(tx, &e)?;
        }
        revert_refused_wake(tx, lead, prompt)?;
        return Ok(SendBoundary::Withdrawn);
    }
    if lead.target_prompt_id.is_some() || !batch.iter().any(unsent_retired) {
        return Ok(SendBoundary::Send);
    }
    let (cut, surviving): (Vec<_>, Vec<_>) = batch.into_iter().partition(unsent_retired);
    let released = release_unwoken_tasks(tx, &lead.room_id, &lead.agent_id, prompt, &surviving)?;
    for mut e in cut {
        e.state = "expired".into();
        e.prompt_id = None;
        e.payload[CUT_FROM_PROMPT] = prompt.into();
        e.payload[CUT_RELEASED_TASKS] = released.clone().into();
        save_event(tx, &e)?;
        super::wakes::record_delivery(tx, &e)?;
    }
    Ok(SendBoundary::Cut)
}

/// The cut took rows out of a prompt's batch: the task the prompt resumed is derived again from
/// the rows it still carries (`batch_woken_task`). A task none of them wakes waits again, with
/// the wait it kept for the send, and the prompt is a turn of its own, the one its rows would
/// have started alone: the task gives the prompt up and the prompt gets its own task. Returns the
/// ids of the tasks that wait again.
fn release_unwoken_tasks(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
    surviving: &[InboxEvent],
) -> Result<Vec<String>, DaemonError> {
    let tasks = live_tasks(tx, room, agent)?;
    let woken = batch_woken_task(&tasks, surviving, Some(prompt)).map(|t| t.task_id.clone());
    let mut released = Vec::new();
    for mut t in tasks {
        if !resumed_unsent(&t, prompt) || woken.as_deref() == Some(t.task_id.as_str()) {
            continue;
        }
        let took_turn = t.prompt_id == prompt;
        t.state = ExecutionState::Waiting;
        t.pending_prompt_id = None;
        if took_turn {
            t.prompt_id = t.task_id.clone();
        }
        t.revision += 1;
        save(tx, &t)?;
        if took_turn {
            let mut own = new_admitted_task(
                tx,
                room.into(),
                agent.into(),
                prompt.into(),
                None,
                crate::session::unix_epoch_ms(),
            )?;
            own.owner_user_id = t.owner_user_id.clone();
            save(tx, &own)?;
        }
        released.push(t.task_id);
    }
    Ok(released)
}

/// Names the prompt a retired fire was cut out of at its send boundary.
pub const CUT_FROM_PROMPT: &str = "cut_from_prompt";
/// Names the tasks that cut gave their waits back (`release_unwoken_tasks`).
pub const CUT_RELEASED_TASKS: &str = "cut_released_tasks";

/// The rows a prompt carries, in order.
fn prompt_events(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
) -> Result<Vec<InboxEvent>, DaemonError> {
    let mut statement = tx
        .prepare_cached(
            "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id')=?3 ELSE 0 END ORDER BY sequence",
        )
        .map_err(sql)?;
    let rows = statement
        .query_map(params![room, agent, prompt], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    rows.into_iter()
        .map(|(sequence, source, id, payload)| {
            decode_inbox(sequence, room, agent, &source, &id, &payload)
        })
        .collect()
}

/// Whether a pending row may join the batch of a wake: a steer wake carries
/// only fresh urgent rows, a sudo-bound wake only rows of the work task.
pub fn batch_member(event: &InboxEvent, steer: bool, work: Option<&str>) -> bool {
    event.state == "pending"
        && !matches!(event.kind.as_str(), "work_cancelled" | "access_ended")
        && !event.quiet_notice()
        && !(steer && (!event.urgent || event.attempted_at_ms.is_some()))
        && work.is_none_or(|work| super::work_correlated(event, work))
}

/// The recipient's rows with `after < sequence <= through`, in order. The sequence is global, so
/// the range is read through the recipient's index, never one lookup per number.
fn recipient_events_between(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    after: u64,
    through: u64,
) -> Result<Vec<InboxEvent>, DaemonError> {
    let mut statement = tx
        .prepare_cached(
            "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence>?3 AND sequence<=?4 ORDER BY sequence",
        )
        .map_err(sql)?;
    let rows = statement
        .query_map(
            params![room, agent, sql_integer(after)?, sql_integer(through)?],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    rows.into_iter()
        .map(|(sequence, source, id, payload)| {
            decode_inbox(sequence, room, agent, &source, &id, &payload)
        })
        .collect()
}

pub fn find_event(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
) -> Result<Option<InboxEvent>, DaemonError> {
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT source_id,occurrence_id,payload FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3",
            params![room, agent, sql_integer(sequence)?],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sql)?;
    row.map(|(source, id, payload)| {
        decode_inbox(sql_integer(sequence)?, room, agent, &source, &id, &payload)
    })
    .transpose()
}

/// Rows that share `sequence`'s prompt: the other members of its batch.
fn siblings(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    sequence: u64,
) -> Result<Vec<u64>, DaemonError> {
    let mut q = tx
        .prepare("SELECT sequence FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence<>?3 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') END IS NOT NULL AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') END=(SELECT CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id') END FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND sequence=?3) ORDER BY sequence")
        .map_err(sql)?;
    let rows = q
        .query_map(params![room, agent, sql_integer(sequence)?], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    #[cfg(any(test, feature = "test-support"))]
    INBOX_LOOKUP_STEPS.with(|n| n.set(n.get() + q.get_status(rusqlite::StatementStatus::VmStep)));
    rows.into_iter()
        .map(|s| u64::try_from(s).map_err(|_| error("corrupt delivery sequence")))
        .collect()
}

/// The Waiting task whose wait `e` wakes: the one it names by `task_id`, or
/// the first of its `task_ids`.
pub fn woken_task<'a>(
    tasks: &'a [AgentTaskExecution],
    e: &InboxEvent,
) -> Option<&'a AgentTaskExecution> {
    tasks
        .iter()
        .find(|t| t.state == ExecutionState::Waiting && names_task(e, t))
}

/// Whether an inbox row carries words of a guest or an agent on another kernel, from the row
/// itself: those rows never share a turn with the owner's.
///
/// Compared with `KernelRuntimeState::is_from_a_guests_agent` (in `chariox-kernel-state`), this
/// durable-layer check intentionally fails closed on the row payload alone:
/// - a peer-kernel call-ended notice (`sender_kernel_id` set) is treated as guest/outside here
///   (at worst splitting a batch smaller);
/// - a local guest-owned sender lacking `"for_a_guest": true` in its payload is caught at the
///   runtime layer by `delivery_batch` (`is_from_a_guests_agent`).
///
/// Row 2775: once an owner's own agent on another
/// machine counts as the owner's, update this check to match that rule.
pub fn row_for_a_guest(event: &InboxEvent) -> bool {
    event.kind == "message"
        && (event.payload["for_a_guest"] == true || !event.payload["sender_kernel_id"].is_null())
}

/// Whether `e` is for `t`'s wait: a row other than a message that names it by `task_id` or
/// among its `task_ids`.
pub fn names_task(e: &InboxEvent, t: &AgentTaskExecution) -> bool {
    e.kind != "message"
        && t.room_id == e.room_id
        && t.agent_id == e.agent_id
        && names_task_id(e, &t.task_id)
}

fn names_task_id(e: &InboxEvent, task_id: &str) -> bool {
    e.payload.get("task_id").and_then(serde_json::Value::as_str) == Some(task_id)
        || e.payload["task_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(task_id)))
}

/// A task `prompt` resumed whose wait it still holds for its send: the prompt took the task
/// before any of it reached the provider.
fn resumed_unsent(t: &AgentTaskExecution, prompt: &str) -> bool {
    t.state == ExecutionState::Working
        && t.wait.is_some()
        && t.task_id != prompt
        && (t.pending_prompt_id.as_deref() == Some(prompt) || t.prompt_id == prompt)
}

/// The task a batch's rows wake, and whose wait its send consumes (row 619): the first row, in
/// order, that names a task waiting for it, the way admission takes the rows (`WakeSlot`).
/// `prompt` is the prompt the rows already carry: the task it resumed keeps its wait until the
/// send, so it still counts as waiting. Admission and the send boundary derive the batch from its
/// rows with this one rule, before and after the boundary cut rows out of it.
pub fn batch_woken_task<'a>(
    tasks: &'a [AgentTaskExecution],
    rows: &[InboxEvent],
    prompt: Option<&str>,
) -> Option<&'a AgentTaskExecution> {
    rows.iter().find_map(|e| {
        tasks.iter().find(|t| {
            names_task(e, t)
                && (t.state == ExecutionState::Waiting
                    || prompt.is_some_and(|prompt| resumed_unsent(t, prompt)))
        })
    })
}

/// The one task and one trust boundary a prompt carries. Rows are taken in order against the tasks
/// as admission leaves them, so planning a batch and admitting it agree: once a prompt wakes a
/// task, a row that would wake another one is not part of it, and words of a guest or an outside
/// agent never share a prompt with the owner's.
pub struct WakeSlot {
    waiting: Vec<AgentTaskExecution>,
    woken: Option<(String, bool)>,
    for_a_guest: Option<bool>,
}

impl WakeSlot {
    pub fn new(tasks: Vec<AgentTaskExecution>) -> Self {
        Self {
            waiting: tasks,
            woken: None,
            for_a_guest: None,
        }
    }

    /// A prompt whose trust boundary is already fixed (e.g. a queued notification prompt adopting
    /// pending wakes at promotion).
    pub fn for_trust(tasks: Vec<AgentTaskExecution>, for_a_guest: bool) -> Self {
        Self {
            waiting: tasks,
            woken: None,
            for_a_guest: Some(for_a_guest),
        }
    }

    /// Takes `e` into the prompt; false when it crosses the prompt's trust boundary or wakes a
    /// task besides the one the prompt already resumes.
    pub fn take(&mut self, e: &InboxEvent) -> bool {
        let next_waiting = woken_task(&self.waiting, e).map(|t| (t.task_id.clone(), t.for_a_guest));
        if next_waiting.is_some() && self.woken.is_some() {
            return false;
        }
        let resumed_same_task_guest = self
            .woken
            .as_ref()
            .is_some_and(|(id, guest)| *guest && e.kind != "message" && names_task_id(e, id));
        let guest = row_for_a_guest(e)
            || next_waiting.as_ref().is_some_and(|(_, guest)| *guest)
            || resumed_same_task_guest;
        if let Some(expected) = self.for_a_guest {
            if guest != expected {
                return false;
            }
        }
        self.for_a_guest = Some(guest);
        if let Some((task_id, task_guest)) = next_waiting {
            self.woken = Some((task_id.clone(), task_guest));
            // Admission turns the woken task Working: it no longer waits.
            self.waiting.retain(|t| t.task_id != task_id);
        }
        true
    }
}

pub fn admit_promoted_wakes(
    tx: &Transaction<'_>,
    room: &str,
    agent: &str,
    prompt: &str,
    sequences: &[u64],
    for_a_guest: bool,
) -> Result<(), DaemonError> {
    let now = crate::session::unix_epoch_ms();
    // Refuse a guest's row in an owner's turn; if a guest wrote into an active notification turn
    // after owner rows were chosen, storing those owner rows under the now-guest turn is harmless.
    let mut slot = if for_a_guest {
        WakeSlot::new(live_tasks(tx, room, agent)?)
    } else {
        WakeSlot::for_trust(live_tasks(tx, room, agent)?, false)
    };
    for sequence in sequences {
        let mut event = get_event(tx, room, agent, *sequence)?;
        if event.state != "pending"
            || event.kind == "message"
            || event.reply_requested
            || !slot.take(&event)
        {
            return Err(error(
                "inbox event changed before the notification batch was admitted",
            ));
        }
        admit(tx, &mut event, prompt, None, None, now)?;
    }
    // Trigger admission already created a task for the queued prompt. If the batch wakes
    // a retained task, retire that untouched admission in the same transaction. Otherwise
    // Begin would bind the run to the fresh task and leave the retained task pending forever.
    if let Some(queued) = for_turn(tx, room, agent, prompt)? {
        if pending_continuation(tx, room, agent, prompt)?.is_some() {
            if !queued.is_unstarted_prompt_task() {
                return Err(error(
                    "the notification prompt already owns supervised work",
                ));
            }
            transitions::apply(
                tx,
                Operation::Withdraw {
                    task: queued.task_id,
                },
            )?;
        }
    }
    Ok(())
}

/// Admits one pending row to the attempt: it takes the prompt, and the task
/// whose wait it wakes keeps that wait, with its goal's next check-in, until provider I/O.
fn admit(
    tx: &Transaction<'_>,
    e: &mut InboxEvent,
    prompt: &str,
    target: Option<&str>,
    run: Option<&str>,
    now: u64,
) -> Result<(), DaemonError> {
    let (room, agent) = (e.room_id.clone(), e.agent_id.clone());
    e.state = "submitting".into();
    e.prompt_id = Some(prompt.into());
    e.target_prompt_id = target.map(str::to_owned);
    e.provider_run_id = run.map(str::to_owned);
    // Every admitted attempt gets its full receipt window.
    e.attempted_at_ms = Some(now);
    save_event(tx, e)?;
    super::wakes::record_delivery(tx, e)?;
    // A wake retains the original task and its progress clock.
    let tasks = live_tasks(tx, &room, &agent)?;
    let Some(mut t) = woken_task(&tasks, e).cloned() else {
        return Ok(());
    };
    super::goals::clock(&mut t, now);
    if let Some(g) = &mut t.goal {
        g.continuation_sequence += 1;
    }
    t.pending_prompt_id = Some(prompt.into());
    t.state = ExecutionState::Working;
    t.revision += 1;
    save(tx, &t)
}

fn format_utc_hms(ms: u64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64)
        .map(|t| t.format("%H:%M:%SZ").to_string())
        .unwrap_or_else(|| ms.to_string())
}

fn expire_message_waiting_notice(
    tx: &Transaction<'_>,
    sender_room: &str,
    sender_id: &str,
    recipient_id: &str,
    sequence: u64,
) -> Result<(), DaemonError> {
    let waiting_occurrence = format!("message-waiting-{sequence}");
    tx.execute(
        "UPDATE agent_inbox SET payload = json_set(payload, '$.state', 'expired') \
         WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4 \
         AND json_valid(payload) AND json_extract(payload, '$.state')='pending'",
        params![sender_room, sender_id, recipient_id, waiting_occurrence],
    )
    .map_err(sql)?;
    Ok(())
}

/// Emits one idempotent `message_delivered` inbox row on the local sender when an urgent message
/// that had to wait for its recipient finally arrives (accepted for a turn or read from inbox).
fn notify_delayed_message_delivered(
    tx: &Transaction<'_>,
    e: &InboxEvent,
    via_inbox_read: bool,
    at_ms: u64,
) -> Result<bool, DaemonError> {
    if e.kind != "message"
        || !e.urgent
        || e.payload[super::NOTIFY_SENDER_ON_DELIVERY] != true
        || !e.payload["sender_kernel_id"].is_null()
        || e.source_id.trim().is_empty()
        || e.source_id == e.agent_id
    {
        return Ok(false);
    }
    let sender_room = e.payload["sender_room_id"].as_str().unwrap_or(&e.room_id);
    expire_message_waiting_notice(tx, sender_room, &e.source_id, &e.agent_id, e.sequence)?;
    let occurrence_id = format!("message-delivered-{}", e.sequence);
    let told: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id=?4)",
            params![sender_room, e.source_id, e.agent_id, occurrence_id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if told {
        return Ok(false);
    }
    let delivery = if via_inbox_read {
        "read_in_inbox"
    } else if e.target_prompt_id.is_some() {
        "steered"
    } else {
        "started_next_turn"
    };
    let delivered_at = format_utc_hms(at_ms);
    let summary = match delivery {
        "read_in_inbox" => format!(
            "Your delayed urgent message (sequence {}) arrived: read at {} from the recipient's inbox.",
            e.sequence, delivered_at
        ),
        "steered" => format!(
            "Your delayed urgent message (sequence {}) arrived: read at {} in the recipient's running turn.",
            e.sequence, delivered_at
        ),
        _ => format!(
            "Your delayed urgent message (sequence {}) arrived at {} and started the recipient's next turn.",
            e.sequence, delivered_at
        ),
    };
    event(
        tx,
        occurrence(
            sender_room,
            &e.source_id,
            &e.agent_id,
            &occurrence_id,
            super::MESSAGE_DELIVERED,
            serde_json::json!({
                "agent_id": e.agent_id,
                "room_id": e.room_id,
                "message_sequence": e.sequence,
                "delivery": delivery,
                "delivered_at_ms": at_ms,
                "delivered_at": delivered_at,
                "prompt_id": e.prompt_id,
                "target_prompt_id": e.target_prompt_id,
                "summary": summary,
            }),
        ),
    )?;
    Ok(true)
}

/// Emits one idempotent passive `message_waiting` row on the local sender when an in-flight
/// urgent message settles without delivering. It never wakes the sender on its own; it stays in
/// the inbox and rides along on the sender's next real turn, and expires once the matter ends.
fn notify_delayed_message_waiting(
    tx: &Transaction<'_>,
    e: &InboxEvent,
    reason: &str,
    at_ms: u64,
) -> Result<bool, DaemonError> {
    if e.kind != "message"
        || !e.urgent
        || e.payload[super::NOTIFY_SENDER_ON_DELIVERY] != true
        || !e.payload["sender_kernel_id"].is_null()
        || e.source_id.trim().is_empty()
        || e.source_id == e.agent_id
    {
        return Ok(false);
    }
    let already_delivered = matches!(e.state.as_str(), "accepted" | "acknowledged" | "handled")
        && (e.target_prompt_id.is_none() || super::unread_steers::shown(tx, e.sequence)?);
    if already_delivered {
        return Ok(false);
    }
    let sender_room = e.payload["sender_room_id"].as_str().unwrap_or(&e.room_id);
    let waiting_occurrence = format!("message-waiting-{}", e.sequence);
    let delivered_occurrence = format!("message-delivered-{}", e.sequence);
    let undelivered_occurrence = format!("message-undelivered-{}", e.sequence);
    let told: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id IN (?4,?5,?6))",
            params![
                sender_room,
                e.source_id,
                e.agent_id,
                waiting_occurrence,
                delivered_occurrence,
                undelivered_occurrence
            ],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if told {
        return Ok(false);
    }
    let waiting_at = format_utc_hms(at_ms);
    let summary = format!(
        "Your urgent message (sequence {}) is still waiting at {}: {}. You will get a notice when it arrives.",
        e.sequence, waiting_at, reason
    );
    event(
        tx,
        occurrence(
            sender_room,
            &e.source_id,
            &e.agent_id,
            &waiting_occurrence,
            super::MESSAGE_WAITING,
            serde_json::json!({
                "agent_id": e.agent_id,
                "room_id": e.room_id,
                "message_sequence": e.sequence,
                "delivery": "waiting",
                "quiet": true,
                "reason": reason,
                "waiting_at_ms": at_ms,
                "waiting_at": waiting_at,
                "wake_summary": summary,
                "summary": summary,
            }),
        ),
    )?;
    Ok(true)
}

/// Emits one idempotent terminal `message_delivered` (`delivery: "undelivered"`) row on each
/// local sender whose delayed urgent message was not yet taken when its recipient was stopped,
/// deleted, archived, or its Room was deleted. Expires any still-pending waiting notice.
fn notify_undelivered_messages(
    tx: &Transaction<'_>,
    room: &str,
    agent: Option<&str>,
    recipient_name: Option<&str>,
    reason: super::UndeliveredMessageReason,
    at_ms: u64,
) -> Result<Vec<InboxEvent>, DaemonError> {
    let mut stmt = tx
        .prepare(
            "SELECT sequence,agent_id,source_id,occurrence_id,payload FROM agent_inbox i \
             WHERE i.room_id=?1 AND (?2 IS NULL OR i.agent_id=?2) AND json_valid(i.payload) \
             AND json_extract(i.payload,'$.kind')='message' \
             AND COALESCE(json_extract(i.payload,'$.urgent'),0)=1 \
             AND COALESCE(json_extract(i.payload,'$.payload.notify_sender_on_delivery'),0)=1 \
             AND json_extract(i.payload,'$.payload.sender_kernel_id') IS NULL \
             AND (json_extract(i.payload,'$.state') IN ('pending','submitting','uncertain','failed') \
                  OR (json_extract(i.payload,'$.state')='accepted' \
                      AND json_extract(i.payload,'$.target_prompt_id') IS NOT NULL \
                      AND NOT EXISTS(SELECT 1 FROM agent_inbox_shown s WHERE s.sequence=i.sequence))) \
             ORDER BY i.sequence",
        )
        .map_err(sql)?;
    let rows = stmt
        .query_map(params![room, agent], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    drop(stmt);

    let mut notified = Vec::new();
    let ended_at = format_utc_hms(at_ms);
    for (sequence, agent_id, source, occ, payload) in rows {
        let e = decode_inbox(sequence, room, &agent_id, &source, &occ, &payload)?;
        if e.source_id.trim().is_empty() || e.source_id == e.agent_id {
            continue;
        }
        let sender_room = e.payload["sender_room_id"].as_str().unwrap_or(&e.room_id);
        if reason == super::UndeliveredMessageReason::RoomDeleted && sender_room == e.room_id {
            continue;
        }
        expire_message_waiting_notice(tx, sender_room, &e.source_id, &e.agent_id, e.sequence)?;
        let delivered_occurrence = format!("message-delivered-{}", e.sequence);
        let undelivered_occurrence = format!("message-undelivered-{}", e.sequence);
        let told: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND occurrence_id IN (?4,?5))",
                params![
                    sender_room,
                    e.source_id,
                    e.agent_id,
                    delivered_occurrence,
                    undelivered_occurrence
                ],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if told {
            continue;
        }
        let who = recipient_name
            .filter(|name| !name.trim().is_empty() && agent == Some(e.agent_id.as_str()))
            .unwrap_or(e.agent_id.as_str());
        let summary = match reason {
            super::UndeliveredMessageReason::AgentStopped => format!(
                "Your urgent message (sequence {}) was not delivered at {} because {} was stopped. It stays pending until {} is prompted again.",
                e.sequence, ended_at, who, who
            ),
            super::UndeliveredMessageReason::AgentDeleted => format!(
                "Your urgent message (sequence {}) was not delivered at {} because {} was deleted.",
                e.sequence, ended_at, who
            ),
            super::UndeliveredMessageReason::AgentArchived => format!(
                "Your urgent message (sequence {}) was not delivered at {} because {} was archived.",
                e.sequence, ended_at, who
            ),
            super::UndeliveredMessageReason::RoomDeleted => format!(
                "Your urgent message (sequence {}) was not delivered at {} because {}'s Room was deleted.",
                e.sequence, ended_at, who
            ),
        };
        event(
            tx,
            occurrence(
                sender_room,
                &e.source_id,
                &e.agent_id,
                &undelivered_occurrence,
                super::MESSAGE_DELIVERED,
                serde_json::json!({
                    "agent_id": e.agent_id,
                    "room_id": e.room_id,
                    "message_sequence": e.sequence,
                    "delivery": "undelivered",
                    "undelivered_reason": reason.as_str(),
                    "ended_at_ms": at_ms,
                    "ended_at": ended_at,
                    "summary": summary,
                }),
            ),
        )?;
        notified.push(e);
    }
    Ok(notified)
}
