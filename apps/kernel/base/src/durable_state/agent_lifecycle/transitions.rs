// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02: transactional lifecycle policy.
use super::*;
/// Whether the only work left on `task` is finished sources whose outcome nobody acknowledged.
fn only_unacknowledged_outcomes(task: &AgentTaskExecution) -> bool {
    task.goal.is_none()
        && task.wait.is_none()
        && task.obligations.iter().any(|o| o.status == "settling")
        && task
            .obligations
            .iter()
            .filter(|o| o.requires_resolution() && !o.outlives_turn())
            .all(|o| o.status == "settling")
}

/// Why a task is Blocked when its turn ended twice without finishing its obligations or yielding on them.
pub const INVALID_TURN_END_REASON: &str = "Repeated invalid turn end; owner must resume or cancel";

/// The kernel blocked `t` only because its corrected turn ended with work still open.
pub fn blocked_by_its_turn_end(t: &AgentTaskExecution) -> bool {
    t.state == ExecutionState::Blocked
        && t.reason == INVALID_TURN_END_REASON
        && t.goal.is_none()
        && t.wait.is_none()
}

pub fn registration_by_id(
    tx: &Transaction<'_>,
    id: &str,
) -> Result<Option<Registration>, DaemonError> {
    let row = tx
        .query_row(
            "SELECT r.task_id,r.payload FROM agent_registrations r
         JOIN agent_tasks t ON t.task_id=r.task_id WHERE r.id=?1",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sql)?;
    let Some((task_id, payload)) = row else {
        return Ok(None);
    };
    let reg: Registration = decode(&payload)?;
    if reg.id != id || reg.task_id != task_id || reg.source_id.is_empty() {
        return Err(error(
            "source registration identity corrupt; quarantine required",
        ));
    }
    Ok(Some(reg))
}

/// A registration the task no longer follows. A wait that held it must wake, rather than sleep on a dead registration.
fn end_registration(
    tx: &Transaction<'_>,
    holder: &AgentTaskExecution,
    mut reg: Registration,
) -> Result<(), DaemonError> {
    reg.live = false;
    tx.execute(
        "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
        params![reg.id, encode(&reg)?],
    )
    .map_err(sql)?;
    if holder
        .wait
        .as_ref()
        .is_some_and(|w| w.registration_ids.contains(&reg.id))
    {
        event(
            tx,
            occurrence(
                &holder.room_id,
                &holder.agent_id,
                &reg.source_id,
                &format!("unsubscribe-{}-{}", reg.id, holder.revision),
                "source_lost",
                serde_json::json!({"task_id":holder.task_id,"registration_id":reg.id}),
            ),
        )?;
    }
    Ok(())
}

pub fn apply(tx: &Transaction<'_>, op: Operation) -> Result<Outcome, DaemonError> {
    let question = matches!(
        &op,
        Operation::BlockForQuestion { .. } | Operation::AskOwner { .. }
    );
    let question_reply = match &op {
        Operation::BlockForQuestion { reply, .. } | Operation::AskOwner { reply, .. } => {
            reply.clone()
        }
        _ => None,
    };
    let interrupted = matches!(&op, Operation::BlockInterrupted { .. });
    let may_keep_working = matches!(&op, Operation::AskOwner { .. });
    match op {
        Operation::WorkingQuestionSettled { task } => super::working_questions::settled(tx, &task),
        Operation::DismissTaskCard {
            room,
            task,
            blocked_revision,
        } => {
            let current = load(tx, &task)?;
            if current.room_id != room
                || current.state != ExecutionState::Blocked
                || current.blocked_revision != blocked_revision
            {
                return Err(error(
                    "The agent no longer waits on this card. Read the Room again.",
                ));
            }
            tx.execute(
                "UPDATE agent_tasks SET dismissed_card_revision=?2 WHERE task_id=?1",
                params![task, sql_integer(blocked_revision)?],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::SettleAnsweredQuestion {
            room,
            task,
            blocked_revision,
            reason,
            source_key,
        } => {
            let mut t = load(tx, &task)?;
            if t.room_id != room
                || t.state != ExecutionState::Blocked
                || t.blocked_revision != blocked_revision
                || t.owner_action != Some(TaskOwnerAction::Question)
                || t.owns_unfinished_work()
            {
                return Ok(Outcome::Task(t));
            }
            if let Some(key) = source_key.as_deref() {
                let already_used: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_question_answers WHERE room_id=?1 AND agent_id=?2 AND source_key=?3)",
                        params![t.room_id, t.agent_id, key],
                        |row| row.get(0),
                    )
                    .map_err(sql)?;
                if already_used {
                    return Ok(Outcome::Task(t));
                }
            }
            t.state = ExecutionState::Done;
            t.owner_action = None;
            t.question_reply = None;
            t.wait = None;
            t.pending_prompt_id = None;
            t.reason = reason;
            // Keep `last_progress_at_ms` unchanged so settling an older question at startup
            // never overtakes a newer finished turn in agent status projection.
            t.revision += 1;
            save(tx, &t)?;
            super::working_questions::record_block(tx, &t, false)?;
            if let Some(key) = source_key.as_deref() {
                tx.execute(
                    "INSERT OR IGNORE INTO agent_question_answers(room_id,agent_id,source_key,task_id) VALUES(?1,?2,?3,?4)",
                    params![t.room_id, t.agent_id, key, t.task_id],
                )
                .map_err(sql)?;
            }
            Ok(Outcome::Task(t))
        }
        Operation::RecordConsumedQuestionAnswer {
            room,
            agent,
            source_key,
        } => {
            tx.execute(
                "INSERT OR IGNORE INTO agent_question_answers(room_id,agent_id,source_key,task_id) VALUES(?1,?2,?3,'')",
                params![room, agent, source_key],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::Outside(mutation) => super::outside::apply(tx, mutation),
        Operation::EnrollOwner { rooms, old, new } => {
            super::owner_enrollment::enroll_owner_in(
                tx,
                rooms.iter().map(String::as_str),
                &old,
                &new,
            )?;
            Ok(Outcome::Saved)
        }
        Operation::SetDeadline {
            room,
            agent,
            deadline,
        } => super::deadlines::set(tx, room, agent, deadline),
        Operation::BeatDeadlineClock { now } => {
            super::deadline_clock::beat(tx, now)?;
            Ok(Outcome::Saved)
        }
        Operation::DeadlineRearmed { room, agent } => {
            super::deadline_clock::rearmed(tx, &room, &agent)?;
            Ok(Outcome::Saved)
        }
        Operation::DeadlineKeptByWorker { room, agent } => {
            super::deadline_clock::worker_kept_held(tx, &room, &agent)?;
            Ok(Outcome::Saved)
        }
        Operation::ResumeDeadlines { now } => {
            super::deadline_clock::resume_after_kernel_start(tx, now)?;
            Ok(Outcome::Saved)
        }
        Operation::ReachDeadline {
            room,
            agent,
            now,
            stopped,
        } => super::deadlines::reached(tx, room, agent, now, stopped),
        Operation::LeasedProcess(mutation) => super::leased_processes::apply(tx, mutation),
        Operation::WorkerStop(mutation) => super::worker_stops::apply(tx, mutation),
        Operation::CreateLeasedWake {
            task,
            prompt,
            wake,
            binding,
        } => super::leased_processes::create_home_wake(tx, task, prompt, wake, binding),
        Operation::BeginContinuation {
            task,
            room,
            agent,
            prompt,
            run,
            now,
        } => super::continuations::begin(tx, task, room, agent, prompt, run, now),
        Operation::PrepareCatalogContinuation {
            room,
            agent,
            prompt,
            run,
            next_prompt,
            now,
        } => super::continuations::prepare_catalog(tx, room, agent, prompt, run, next_prompt, now),
        Operation::AdoptGoal {
            owner,
            room,
            agent,
            run,
            nodes,
            objective,
            now,
        } => super::goals::adopt(tx, owner, room, agent, run, nodes, objective, now),
        Operation::TimeoutGoal { task, prompt, now } => {
            super::goals::timeout(tx, task, prompt, now)
        }
        Operation::MarkForAGuest { task } => {
            let mut task = load(tx, &task)?;
            task.for_a_guest = true;
            save(tx, &task)?;
            Ok(Outcome::Task(task))
        }
        Operation::BindGoalCheckLease {
            task,
            prompt,
            lease,
        } => super::goals::bind_check_lease(tx, task, prompt, lease),
        Operation::RetryGoalCheck {
            task,
            prompt,
            lease,
            now,
        } => super::goals::retry_check(tx, task, prompt, lease, now),
        Operation::BeginGoalApproval { task, prompt, now } => {
            super::goals::native_approval::begin(tx, task, prompt, now)
        }
        Operation::AnswerGoalApproval {
            task,
            prompt,
            revision,
            now,
        } => super::goals::native_approval::answer(tx, task, prompt, revision, now),
        Operation::BeginOwnerWait { task, prompt, now } => {
            super::goals::begin_owner_wait(tx, task, prompt, now)
        }
        Operation::EndOwnerWait {
            task,
            prompt,
            refusal,
            now,
        } => super::goals::end_owner_wait(tx, task, prompt, refusal, now),
        Operation::StartGoal {
            task,
            owner,
            objective,
            minutes,
            now,
        } => super::goals::start(tx, task, owner, objective, minutes, now),
        Operation::EvaluateGoal {
            task,
            prompt,
            result,
            now,
        } => super::goals::evaluate(tx, task, prompt, result, now),
        Operation::ControlGoal {
            task,
            owner,
            revision,
            action,
            value,
            now,
        } => super::goals::control(tx, task, owner, revision, action, value, now),
        Operation::RetryGoalContinuation {
            task,
            prompt,
            attempt,
            max_attempts,
            reason,
            now,
        } => super::goals::retry_continuation(tx, task, prompt, attempt, max_attempts, reason, now),
        Operation::Begin {
            owner,
            room,
            agent,
            prompt,
            run,
            now,
        } => {
            let mut task = if let Some(existing) = for_turn(tx, &room, &agent, &prompt)? {
                existing
            } else if let Some(source) =
                prompt.strip_prefix(crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
            {
                // The output reminder continues the admitted workflow task, including
                // its helper obligations. Recovery uses the same durable identity.
                let mut task = for_turn(tx, &room, &agent, source)?
                    .ok_or_else(|| error("workflow output follow-up has no source task"))?;
                if task.state != ExecutionState::Working || task.pending_prompt_id.is_some() {
                    return Err(error(
                        "workflow output follow-up cannot resume a retained task",
                    ));
                }
                task.prompt_id = prompt;
                task.revision += 1;
                task
            } else {
                let resumed = pending_continuation(tx, &room, &agent, &prompt)?;
                if let Some(mut t) = resumed {
                    if t.state != ExecutionState::Working {
                        return Err(error(
                            "cancelled or blocked continuation cannot resume automatically",
                        ));
                    }
                    t.prompt_id = prompt;
                    t.pending_prompt_id = None;
                    t.state = ExecutionState::Working;
                    t.provider_run_id = None;
                    t.revision += 1;
                    t
                } else if let Some(task) = continued_past(tx, &room, &agent, &prompt)? {
                    // The owner resumed the task while this turn was still ending: the
                    // continuation owns the task now, and this turn begins nothing.
                    return Ok(Outcome::Task(task));
                } else {
                    new_admitted_task(tx, room, agent, prompt, run.clone(), now)?
                }
            };
            // Queue recovery can race an owner cancellation/block. Provider
            // dispatch revalidates the durable task immediately before I/O;
            // admission alone is not authority to run it later.
            if run.is_some() && task.state != ExecutionState::Working {
                return Err(error("non-working task cannot dispatch a provider turn"));
            }
            // A rejected local wake retries with the same prompt id, so the
            // existing-task lookup can also carry a new continuation intent.
            if task.pending_prompt_id.as_deref() == Some(task.prompt_id.as_str()) {
                task.pending_prompt_id = None;
                task.provider_run_id = None;
                task.revision += 1;
            }
            // A wake keeps its previous wait until provider I/O, so a refusal
            // before submission can restore it. Only the first binding can
            // consume that inherited wait. On recovery a handed-over turn can
            // accept a new yield before the kernel binds its run again.
            if run.is_some() && !super::goals::is_check(&task, &task.prompt_id) {
                super::goals::clock(&mut task, now);
                if task.provider_run_id.is_none() && task.wait.is_some() {
                    let unsubmitted_wake: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.prompt_id')=?3 AND json_extract(payload,'$.state')='submitting' AND json_extract(payload,'$.submit_epoch') IS NULL ELSE 0 END)",
                        params![task.room_id, task.agent_id, task.prompt_id],
                        |row| row.get(0),
                    ).map_err(sql)?;
                    if !unsubmitted_wake {
                        task.wait = None;
                    }
                }
            }
            if task.owner_user_id.is_empty() {
                task.owner_user_id = owner;
            }
            task.provider_run_id = run.or(task.provider_run_id);
            save(tx, &task)?;
            Ok(Outcome::Task(task))
        }
        Operation::BindDelegate {
            parent_task,
            child_task,
        } => {
            super::delegation::bind(tx, &parent_task, &child_task)?;
            Ok(Outcome::Saved)
        }
        Operation::BindCrossRoomDelegate {
            parent_task,
            child_task,
        } => {
            super::delegation::bind_admitted(tx, &parent_task, &child_task, true)?;
            Ok(Outcome::Saved)
        }
        Operation::Withdraw { task } => {
            let t = load(tx, &task)?;
            // Only an untouched fresh admission can be withdrawn; any recorded
            // work keeps the task supervised.
            if t.task_id != t.prompt_id
                || t.state != ExecutionState::Working
                || t.revision
                    != if t.goal.as_ref().is_some_and(|g| {
                        g.check_count == 0 && g.continuation_sequence == 0 && !g.paused
                    }) && t.provider_run_id.is_none()
                    {
                        2
                    } else {
                        1
                    }
                || !t.obligations.is_empty()
                || t.wait.is_some()
                || t.pending_prompt_id.is_some()
            {
                return Err(error("task already holds supervised work"));
            }
            tx.execute("DELETE FROM agent_tasks WHERE task_id=?1", [&task])
                .map_err(sql)?;
            tx.execute("DELETE FROM agent_task_workflows WHERE task_id=?1", [&task])
                .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::ReconcileFailedWorkflow {
            owner_id,
            room,
            run,
        } => {
            for mut task in room_tasks(tx, &room, None)? {
                if super::workflow_tasks::settle_unstarted_delegates(
                    tx, &mut task, &owner_id, &run,
                )? {
                    task.revision += 1;
                    save(tx, &task)?;
                }
            }
            Ok(Outcome::Saved)
        }
        Operation::BindWorkflow {
            task,
            prompt,
            run,
            node,
        } => super::workflow_tasks::bind(tx, &task, &prompt, &run, &node),
        Operation::RegisterObligation {
            owner,
            room,
            agent,
            prompt,
            run,
            id,
            kind,
            resource,
            now,
        } => {
            let mut task = match for_turn(tx, &room, &agent, &prompt)? {
                Some(task) => task,
                None => new_admitted_task(tx, room, agent, prompt.clone(), run, now)?,
            };
            super::working_questions::working_turn(tx, &mut task, &prompt)?;
            if task.owner_user_id.is_empty() {
                task.owner_user_id = owner;
            }
            audit::audit(
                tx,
                "room.obligation.registered",
                &id,
                serde_json::json!({"schema_version":1,"id":id,"room_id":task.room_id,"creating_agent_id":task.agent_id,"creating_provider_run_id":task.provider_run_id,"creating_prompt_id":task.prompt_id,"kind":kind,"resource_ref":resource,"status":"open","dispatch_state":"intent","created_at_ms":now}),
            )?;
            task.obligations.push(AgentObligation {
                id,
                kind,
                completion_task_id: None,
                resource_id: resource,
                status: "open".into(),
                dispatch_state: "intent".into(),
            });
            task.revision += 1;
            save(tx, &task)?;
            Ok(Outcome::Task(task))
        }
        Operation::DispatchReceipt {
            id,
            accepted,
            resource,
        } => {
            for mut task in tasks(tx)? {
                if let Some(o) = task.obligations.iter_mut().find(|o| o.id == id) {
                    // Receipts are monotonic: a duplicate or late receipt for a
                    // settled obligation cannot rewrite its outcome.
                    if o.status != "open"
                        || matches!(o.dispatch_state.as_str(), "accepted" | "rejected")
                    {
                        return Ok(Outcome::Task(task));
                    }
                    audit::audit(
                        tx,
                        "room.obligation.dispatch_receipt",
                        &id,
                        serde_json::json!({"schema_version":1,"id":id,"dispatch_state":if accepted{"accepted"}else{"rejected"},"status":if accepted{"open"}else{"failed"},"resource_id":resource,"recorded_at_ms":crate::session::unix_epoch_ms()}),
                    )?;
                    o.dispatch_state = if accepted && task.state == ExecutionState::Cancelled {
                        "cancel_requested"
                    } else if accepted {
                        "accepted"
                    } else {
                        "rejected"
                    }
                    .into();
                    if resource.is_some() {
                        o.resource_id = resource;
                    }
                    // Default no-reply messages are delivery obligations, not perpetual reply waits.
                    if !accepted {
                        o.status = "failed".into();
                    } else if o.kind == "message" {
                        o.status = "satisfied".into();
                    }
                    if accepted
                        && (o.kind == "delegate" || o.kind == "hand_off" || o.tracks_workflow_run())
                    {
                        if let Some(source) = o.resource_id.clone() {
                            let reg = Registration {
                                id: format!("completion-{}", o.id),
                                task_id: task.task_id.clone(),
                                source_id: source,
                                obligation_id: Some(o.id.clone()),
                                // Spawn has no prompt: every prior agent-ID
                                // outcome belongs to an earlier incarnation.
                                source_cursor: if o.kind == "delegate" {
                                    let seq: i64 = tx.query_row("SELECT COALESCE(MAX(sequence),0) FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2", params![task.room_id, o.resource_id], |r| r.get(0)).map_err(sql)?;
                                    u64::try_from(seq)
                                        .map_err(|_| error("corrupt source sequence"))?
                                } else {
                                    0
                                },
                                live: true,
                                peer: false,
                            };
                            tx.execute("INSERT INTO agent_registrations VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload", params![reg.id,reg.task_id,encode(&reg)?]).map_err(sql)?;
                        }
                    }
                    task.revision += 1;
                    save(tx, &task)?;
                    if let Some(reg) = registrations(tx, &task.task_id)?
                        .into_iter()
                        .find(|r| r.id == format!("completion-{id}"))
                    {
                        recover_source(tx, &mut task, reg)?;
                    }
                    return Ok(Outcome::Task(task));
                }
            }
            Err(error("obligation unavailable"))
        }
        Operation::Subscribe {
            task,
            prompt,
            mut registration,
        } => {
            let mut t = load(tx, &task)?;
            super::working_questions::working_turn(tx, &mut t, &prompt)?;
            if registration.task_id != task || !registration.live {
                return Err(error("source is not live"));
            }
            super::subscriptions::bind(tx, &t, &mut registration)?;
            if let Some(id) = &registration.obligation_id {
                if !t.obligations.iter().any(|o| {
                    &o.id == id
                        && o.status == "open"
                        && o.completion_source() == Some(&registration.source_id)
                }) {
                    return Err(error("source does not cover an open obligation"));
                }
            }
            // A registration another task holds is never rewritten: it stays bound to its task.
            if tx.execute("INSERT INTO agent_registrations VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload WHERE agent_registrations.task_id=excluded.task_id",params![registration.id,task,encode(&registration)?]).map_err(sql)? == 0 {
                return Err(error("registration belongs to another task"));
            }
            recover_source(tx, &mut load(tx, &task)?, registration)?;
            Ok(Outcome::Saved)
        }
        Operation::Unsubscribe {
            task,
            prompt,
            registration,
        } => {
            let t = load(tx, &task)?;
            current(&t, &prompt)?;
            // A follow outlives the turn that made it, so the agent ends it from a later turn.
            let reg = match registrations(tx, &task)?
                .into_iter()
                .find(|r| r.id == registration)
            {
                Some(own) => own,
                None => super::peer_follows::held_by(tx, &t.room_id, &t.agent_id)?
                    .into_iter()
                    .find(|r| r.id == registration)
                    .ok_or_else(|| error("registration unavailable to this agent"))?,
            };
            let holder = if reg.task_id == t.task_id {
                t.clone()
            } else {
                load(tx, &reg.task_id)?
            };
            end_registration(tx, &holder, reg)?;
            Ok(Outcome::Saved)
        }
        Operation::EndOwnerFollow {
            registration,
            room,
            owner,
        } => {
            let reg = registration_by_id(tx, &registration)?
                .ok_or_else(|| error("follow unavailable; reload its current state"))?;
            let mut holder = load(tx, &reg.task_id)?;
            if holder.room_id != room || holder.owner_user_id != owner || owner.is_empty() {
                return Err(error("stale or foreign owner follow cancellation"));
            }
            // Row 1256: the owner may stop waiting on a peer follow OR a delegated sub-agent
            // (ending the wait registration and delegate obligation without stopping the sub-agent).
            let is_delegate_wait = reg.obligation_id.as_deref().is_some_and(|oid| {
                holder
                    .obligations
                    .iter()
                    .any(|o| o.id == oid && o.kind == "delegate")
            });
            if !(reg.peer && reg.obligation_id.is_none()) && !is_delegate_wait {
                return Err(error("only a follow of another agent can be ended alone"));
            }
            let mut ended = false;
            let mut closed = false;
            if reg.live {
                ended = true;
                // Row 3029: the owner ending a follow or delegate wait never starts a turn by
                // itself. Mark the registration dead without emitting a wakeable `source_lost`,
                // close the wait quietly if nothing live remains, and record a passive
                // `work_cancelled` notice for the agent's next turn.
                let mut dead = reg.clone();
                dead.live = false;
                tx.execute(
                    "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
                    params![dead.id, encode(&dead)?],
                )
                .map_err(sql)?;
                if let Some(oid) = reg.obligation_id.as_deref().filter(|_| is_delegate_wait) {
                    if let Some(obligation) = holder.obligations.iter_mut().find(|o| o.id == oid) {
                        obligation.status = "cancelled".into();
                        obligation.dispatch_state = "cancelled".into();
                    }
                }
                closed = super::settled_waits::close_if_last_owner_cancel(tx, &mut holder)?;
                if is_delegate_wait || closed {
                    holder.last_progress_at_ms =
                        crate::session::unix_epoch_ms().max(holder.last_progress_at_ms);
                    holder.revision += 1;
                    save(tx, &holder)?;
                }
                let notice = format!("The person cancelled your wait on `{}`", reg.source_id);
                event(
                    tx,
                    occurrence(
                        &holder.room_id,
                        &holder.agent_id,
                        &reg.id,
                        "owner-cancelled",
                        "work_cancelled",
                        serde_json::json!({
                            "wait_work_id": holder.task_id,
                            "wait": reg.source_id,
                            "message": notice,
                        }),
                    ),
                )?;
            }
            Ok(Outcome::OwnerFollowEnded {
                task: holder,
                ended,
                closed,
            })
        }
        Operation::Yield {
            task,
            prompt,
            registrations: ids,
            cursor,
            deadline,
            reason,
            now,
        } => {
            let mut t = load(tx, &task)?;
            current(&t, &prompt)?;
            if t.wait.is_some() {
                return Err(accepted_wait_error(&t.reason));
            }
            if ids.is_empty() && t.obligations.iter().all(|o| !o.requires_resolution()) {
                return Err(error(
                    "nothing to wait on: every tracked obligation is resolved; reply with the final answer",
                ));
            }
            let deadline = deadline.unwrap_or(now.saturating_add(super::DEFAULT_WAIT_TIMEOUT_MS));
            if ids.is_empty() {
                return Err(error("registration_ids is empty: name the registrations to wait on; chariox.events.subscriptions lists your registrations"));
            }
            if deadline <= now || deadline > i64::MAX as u64 {
                return Err(error(format!("deadline_ms {deadline} is not a future Unix time in milliseconds; now_ms is {now}")));
            }
            if reason.trim().is_empty() {
                return Err(error("reason required: say in a few words what this wait is for; it is shown under the waiting agent"));
            }
            let mut regs = registrations(tx, &task)?;
            // Track pre-fold live registrations belonging to this turn so a refused yield does
            // not point the agent at provisionally folded watches that will roll back.
            let had_own_live = regs.iter().any(|r| r.live);
            // Row 470 / Row 861: take over foldable timer and process watches of earlier waiting
            // tasks before adoption checks named ids, so naming an earlier foldable watch agrees
            // with leaving it unnamed. A refusal below rolls back the transaction cleanly.
            let taken = super::folded_waits::fold_older(tx, &mut t, &mut regs)?;
            if ids.iter().any(|id| !regs.iter().any(|r| &r.id == id)) {
                super::watch_adoption::adopt(tx, &mut t, &ids, &mut regs, had_own_live)?;
            }
            // A source that already ended is not something to wait on: its outcome is in the
            // inbox and the kernel delivers it. Naming it is harmless, so it is dropped.
            let mut selected = vec![];
            for r in regs.iter().filter(|r| ids.contains(&r.id)) {
                let pending:i64=tx.query_row("SELECT count(*) FROM agent_inbox WHERE room_id=?1 AND agent_id=?2 AND source_id=?3 AND sequence>?4 AND json_extract(payload,'$.state') NOT IN ('handled','expired','failed') AND json_extract(payload,'$.kind') IN ('source_completed','source_lost','peer_event')",params![t.room_id,t.agent_id,r.source_id,sql_integer(cursor)?],|row|row.get(0)).map_err(sql)?;
                if r.live || pending > 0 {
                    selected.push(r);
                }
            }
            if selected.is_empty() {
                return Err(error(
                    "nothing to wait on: every source you named has ended and its outcome is in your inbox; read it and reply with the final answer",
                ));
            }
            super::wakes::tell_cancelled_exits(tx, &selected)?;
            let mut ids: Vec<String> = selected.iter().map(|r| r.id.clone()).collect();
            for id in taken {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            // Goal check-ins have a separate clock. Preserve the admitted wait
            // deadline so an early check-in cannot turn a live source into a timeout.
            t.wait = Some(AgentWait {
                registration_ids: ids,
                deadline_ms: Some(deadline),
                started_at_ms: now,
                inbox_cursor: cursor,
                last_checked_at_ms: now,
            });
            t.reason = crate::secret_redaction::redact_secrets(&reason).into_owned();
            t.revision += 1;
            // State stays working until the native turn settlement, including racing events.
            save(tx, &t)?;
            Ok(Outcome::Task(t))
        }
        Operation::Block {
            task,
            prompt,
            reason,
        }
        | Operation::BlockForQuestion {
            task,
            prompt,
            reason,
            ..
        }
        | Operation::AskOwner {
            task,
            prompt,
            reason,
            ..
        }
        | Operation::BlockInterrupted {
            task,
            prompt,
            reason,
        } => {
            let mut t = load(tx, &task)?;
            if t.prompt_id != prompt {
                return Err(error(
                    "stale blocked intent: use this turn's work_id and origin_prompt_id",
                ));
            }
            if !matches!(t.state, ExecutionState::Working | ExecutionState::Blocked) {
                return Err(error("blocked intent requires a working or blocked turn; submit a new prompt for finished work"));
            }
            if reason.trim().is_empty() {
                return Err(error("blocked requires an owner action"));
            }
            let reason = crate::secret_redaction::redact_secrets(&reason).into_owned();
            let question_reply =
                question_reply.filter(|reply| reply.label.is_some() || reply.placeholder.is_some());
            if may_keep_working && super::working_questions::stays_open(&t) {
                super::working_questions::keep(tx, &t.task_id, &reason, &question_reply)?;
                return Ok(Outcome::Task(t));
            }
            let owner_action = if question {
                Some(TaskOwnerAction::Question)
            } else if t.state == ExecutionState::Blocked {
                t.owner_action.clone()
            } else {
                None
            };
            if t.state == ExecutionState::Blocked
                && t.reason == reason
                && t.owner_action == owner_action
                // A question asked again with another label or hint is a change the card must show.
                && (!question || t.question_reply == question_reply)
                && super::supervision::is_interrupted_block(tx, &t)? == interrupted
                && super::working_questions::is_asked_block(tx, &t)? == may_keep_working
            {
                return Ok(Outcome::Task(t));
            }
            let now = crate::session::unix_epoch_ms();
            super::goals::clock(&mut t, now);
            if question {
                t.last_progress_at_ms = t.last_progress_at_ms.max(now);
            }
            // Refreshing the reason must keep the existing owner Resume/Cancel valid.
            if t.state == ExecutionState::Working || t.owner_action != owner_action {
                t.blocked_revision = t.revision + 1;
            }
            t.state = ExecutionState::Blocked;
            t.owner_action = owner_action;
            t.question_reply = question_reply;
            t.reason = reason;
            t.revision += 1;
            if let Some(goal) = &t.goal {
                audit::audit(
                    tx,
                    "goal.blocked",
                    &t.task_id,
                    serde_json::json!({
                        "task_id":t.task_id, "goal_id":goal.id,
                        "objective_revision":goal.objective_revision,
                        "work_prompt_id":t.prompt_id, "work_provider_run_id":t.provider_run_id,
                        "blocked_revision":t.blocked_revision,
                        "reason":t.reason.chars().take(1024).collect::<String>(),
                        "reason_complete":t.reason.chars().count()<=1024,
                    }),
                )?;
            }
            save(tx, &t)?;
            super::supervision::record_block_cause(tx, &t, interrupted)?;
            super::working_questions::record_block(tx, &t, may_keep_working)?;
            Ok(Outcome::Task(t))
        }
        Operation::EndFailedTurn {
            task,
            prompt,
            reason,
        } => {
            let mut t = load(tx, &task)?;
            let matched_pending = t.pending_prompt_id.as_deref() == Some(prompt.as_str());
            if (t.prompt_id != prompt && !matched_pending)
                || !matches!(
                    t.state,
                    ExecutionState::Working | ExecutionState::Blocked | ExecutionState::Waiting
                )
            {
                return Err(error("stale failed-turn intent"));
            }
            if t.state != ExecutionState::Working
                || (t.goal.is_some() && !matched_pending && t.pending_prompt_id.is_some())
            {
                // The turn blocked its task, or the owner already answered its question, before
                // it failed: the block or the owner's continuation stays, and the turn still
                // ended. If the failed prompt itself was the queued continuation, clear its
                // dangling pending_prompt_id so later wakes are not stalled.
                if matched_pending {
                    t.pending_prompt_id = None;
                    t.revision += 1;
                    save(tx, &t)?;
                }
                super::unread_steers::turn_ended(tx, &t.room_id, &t.agent_id, &prompt)?;
                super::replies::turn_ended(tx, &t.room_id, &t.task_id, &prompt, false)?;
                return Ok(Outcome::Task(t));
            }
            super::goals::clock(&mut t, crate::session::unix_epoch_ms());
            t.reason = crate::secret_redaction::redact_secrets(&reason).into_owned();
            if is_plain(tx, &t)? {
                t.state = ExecutionState::Cancelled;
                t.pending_prompt_id = None;
            } else {
                t.state = ExecutionState::Blocked;
                t.blocked_revision = t.revision + 1;
                if matched_pending {
                    t.pending_prompt_id = None;
                }
            }
            t.revision += 1;
            save(tx, &t)?;
            super::supervision::record_block_cause(tx, &t, true)?;
            super::unread_steers::turn_ended(tx, &t.room_id, &t.agent_id, &prompt)?;
            super::replies::turn_ended(tx, &t.room_id, &t.task_id, &prompt, false)?;
            Ok(Outcome::Task(t))
        }
        Operation::EndHeldTurn { task, prompt } => {
            let t = load(tx, &task)?;
            if t.prompt_id != prompt || t.state != ExecutionState::Working {
                return Err(error("stale held-turn end"));
            }
            super::unread_steers::turn_ended(tx, &t.room_id, &t.agent_id, &prompt)?;
            super::replies::held_turn_ended(tx, &t.room_id, &t.task_id, &prompt)?;
            super::settled_waits::finish_agent_waits(tx, &t.room_id, &t.agent_id, &prompt)?;
            Ok(Outcome::Task(t))
        }
        Operation::Settle {
            room,
            agent,
            prompt,
            run,
            has_answer,
            cancelled,
            now,
        } => {
            let mut t = match for_turn(tx, &room, &agent, &prompt)? {
                Some(task) => task,
                None => {
                    // The owner continued the task while this turn was still ending: the task
                    // moved on to its continuation, so this turn has nothing left to settle.
                    // Refusing it would keep the ended turn "settling" and the continuation
                    // queued behind it for good.
                    if let Some(task) = continued_past(tx, &room, &agent, &prompt)? {
                        return Ok(Outcome::Settled {
                            task,
                            correction: false,
                        });
                    }
                    new_admitted_task(tx, room, agent, prompt.clone(), Some(run.clone()), now)?
                }
            };
            if t.provider_run_id.as_deref().is_some_and(|r| r != run) {
                return Err(error("stale provider settlement"));
            }
            super::unread_steers::turn_ended(tx, &t.room_id, &t.agent_id, &prompt)?;
            // The turn ended here, whether its task now finishes, parks or corrects.
            super::replies::turn_ended(tx, &t.room_id, &t.task_id, &prompt, !cancelled)?;
            if matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled)
                || (!cancelled && t.pending_prompt_id.is_some())
            {
                return Ok(Outcome::Settled {
                    task: t,
                    correction: false,
                });
            }
            let valid_wait = if let Some(w) = t
                .wait
                .as_ref()
                .filter(|_| !cancelled && t.state != ExecutionState::Blocked)
            {
                let regs = registrations(tx, &t.task_id)?;
                // Admission checked the deadline and sources. An inbox acknowledgement
                // can handle a source that ended before the provider finished its turn.
                w.deadline_ms
                    .is_none_or(|deadline| deadline > w.started_at_ms)
                    && !w.registration_ids.is_empty()
                    && w.registration_ids
                        .iter()
                        .all(|id| regs.iter().any(|r| &r.id == id))
            } else {
                false
            };
            if !cancelled && t.state == ExecutionState::Working && t.goal.is_some() {
                t.provider_run_id = Some(run);
                let correction = super::goals::work_end(&mut t, has_answer, valid_wait, now);
                t.revision += 1;
                save(tx, &t)?;
                // The goal goes on; the turn that ended handled what it handled.
                super::settled_waits::finish_agent_waits(tx, &t.room_id, &t.agent_id, &prompt)?;
                return Ok(Outcome::Settled {
                    task: t,
                    correction,
                });
            }
            let mut correction = false;
            if cancelled
                && (t.goal.as_ref().is_some_and(|g| g.paused)
                    || (t.goal.is_some()
                        && t.state == ExecutionState::Working
                        && t.pending_prompt_id
                            .as_deref()
                            .is_some_and(|next| next != prompt))
                    || (super::goals::is_check(&t, &prompt) && t.state == ExecutionState::Blocked))
            {
                super::settled_waits::finish_agent_waits(tx, &t.room_id, &t.agent_id, &prompt)?;
                return Ok(Outcome::Settled {
                    task: t,
                    correction: false,
                });
            }
            if cancelled {
                let reason = if t.reason == super::supervision::AGENT_CANCELLED_REASON {
                    super::supervision::CancelReason::Agent
                } else if t.reason == super::supervision::DEADLINE_CANCELLED_REASON {
                    super::supervision::CancelReason::Deadline
                } else {
                    super::supervision::CancelReason::Owner
                };
                super::supervision::cancel_intent(tx, &mut t, reason)?;
            } else if t.state != ExecutionState::Blocked {
                let open = t
                    .obligations
                    .iter()
                    .any(|o| o.requires_resolution() && !o.outlives_turn());
                if retain_question_wait(tx, &mut t, now)? {
                    t.provider_run_id = Some(run);
                    t.revision += 1;
                    save(tx, &t)?;
                    super::settled_waits::finish_agent_waits(
                        tx,
                        &t.room_id,
                        &t.agent_id,
                        &t.prompt_id,
                    )?;
                    return Ok(Outcome::Settled {
                        task: t,
                        correction: false,
                    });
                }
                if is_plain(tx, &t)? || (!open && has_answer && t.wait.is_none()) {
                    t.state = ExecutionState::Done;
                    t.reason.clear();
                } else if valid_wait {
                    t.state = ExecutionState::Waiting;
                    let turn = t.prompt_id.clone();
                    super::settled_waits::finish_at_turn_end(tx, &mut t, &turn)?;
                } else if !t.correction_used {
                    t.correction_used = true;
                    correction = true;
                    t.pending_prompt_id = Some(format!(
                        "{}{}",
                        super::goals::CORRECTION_PROMPT_PREFIX,
                        t.task_id
                    ));
                    t.reason="Turn ended without completing its obligations or a valid live wait; correct once".into();
                    super::supervision::name_unread_ends_in_correction(tx, &t)?;
                } else {
                    // When every source has finished, nothing is left that a person could decide.
                    let all_finished = only_unacknowledged_outcomes(&t);
                    super::supervision::tell_unread_ends_after_turn(tx, &t)?;
                    super::told_answers::tell_after_turn(tx, &mut t)?;
                    if all_finished {
                        t.state = ExecutionState::Done;
                        t.reason.clear();
                    } else {
                        t.state = ExecutionState::Blocked;
                        t.blocked_revision = t.revision + 1;
                        t.wait = None;
                        t.reason = INVALID_TURN_END_REASON.into();
                    }
                }
            }
            t.provider_run_id = Some(run);
            t.revision += 1;
            save(tx, &t)?;
            if correction {
                // Move outcome_turn_prompt_id onto the correction prompt first so any wait this
                // turn handled stays open for the correction (row 1854), while unrelated settled
                // waits close at this turn's end instead of waiting behind the correction (row 777).
                super::settled_waits::handling_goes_on(tx, &t)?;
            }
            super::settled_waits::finish_agent_waits(tx, &t.room_id, &t.agent_id, &t.prompt_id)?;
            Ok(Outcome::Settled {
                task: t,
                correction,
            })
        }
        op @ (Operation::Send { .. }
        | Operation::WithdrawReply { .. }
        | Operation::BindReplyRepeat { .. }
        | Operation::Occur(_)
        | Operation::Attempt { .. }
        | Operation::TryAttempt { .. }
        | Operation::Expire { .. }
        | Operation::MarkShown { .. }
        | Operation::MarkRead { .. }
        | Operation::Defer { .. }
        | Operation::MarkDeliveryNotice { .. }
        | Operation::ReleaseQueuedMessage { .. }
        | Operation::CancelQueuedMessage { .. }
        | Operation::BindSubmission { .. }
        | Operation::WithdrawRetiredSend { .. }
        | Operation::Receipt { .. }
        | Operation::SettleInterruptedDelivery { .. }
        | Operation::StartFailed { .. }
        | Operation::Ack { .. }
        | Operation::AckEach { .. }) => super::delivery::apply(tx, op),
        op @ (Operation::Progress { .. }
        | Operation::WorkerResultsReturned { .. }
        | Operation::ClaimTaskPublication { .. }
        | Operation::TaskPublished { .. }
        | Operation::SourceOutcome { .. }
        | Operation::PeerTurnEnded { .. }
        | Operation::DelegateUnavailable { .. }
        | Operation::ReleaseSpawn { .. }
        | Operation::ReleaseMovedDelegate { .. }
        | Operation::SpawnReceipt { .. }
        | Operation::Sweep { .. }
        | Operation::CancelTask { .. }
        | Operation::CancelTaskByAgent { .. }
        | Operation::NoteTurnCancel { .. }
        | Operation::HandOverOwnerStop { .. }
        | Operation::LiftOwnerStop { .. }
        | Operation::KeepOwnerStop { .. }
        | Operation::RetireRestartFailure { .. }
        | Operation::AnswerTaskQuestion { .. }
        | Operation::OwnerResponse { .. }) => super::supervision::apply(tx, op),
        op @ (Operation::CreateWake { .. }
        | Operation::ArmWake { .. }
        | Operation::VerifyWakes { .. }
        | Operation::FireWakes { .. }
        | Operation::WakeVerified { .. }
        | Operation::WakeOccurred { .. }
        | Operation::ProcessStarted { .. }
        | Operation::ProcessMatched { .. }
        | Operation::ProcessExited { .. }
        | Operation::ProcessTimedOut { .. }
        | Operation::CancelWake { .. }
        | Operation::SettleSupersededWake { .. }
        | Operation::CancelOwnerWake { .. }
        | Operation::CancelOwnerWait { .. }
        | Operation::WakeAlerted { .. }
        | Operation::RetireWakes { .. }) => super::wakes::apply(tx, op),
        op @ (Operation::RecordCreatedPeer { .. } | Operation::ReleaseCreatedPeer { .. }) => {
            super::created_peers::apply(tx, op)
        }
        op @ (Operation::FollowPeer { .. }
        | Operation::UnfollowPeer { .. }
        | Operation::PeerSourceLost { .. }
        | Operation::PeerOutboxDelivered { .. }
        | Operation::PeerOutboxRetry { .. }) => super::peer_follows::apply(tx, op),
        Operation::RememberPeerRequest {
            kernel,
            request_id,
            answer,
        } => {
            tx.execute(
                "INSERT OR IGNORE INTO peer_agent_requests VALUES(?1,?2,?3)",
                params![kernel, request_id, answer],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
        Operation::SetRegistrationLabel {
            registration_id,
            label,
        } => {
            tx.execute(
                "INSERT INTO agent_registration_labels(registration_id,label) VALUES(?1,?2) \
                 ON CONFLICT(registration_id) DO UPDATE SET label=excluded.label",
                params![registration_id, label],
            )
            .map_err(sql)?;
            Ok(Outcome::Saved)
        }
    }
}

/// Who hears a source's end: the task waiting on it, or a follower of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndHeardBy {
    Waiter,
    /// A follower gets the turn reference and the public answer excerpt.
    Follower,
    /// The agent that created the peer on another kernel: it hears the end as a parent hears its
    /// child's, with the peer's answer.
    Creator,
}

/// The event that tells `task` its source ended. A peer is followed, not waited on: its event
/// names what happened and includes the public answer when one was recorded.
pub fn source_end(
    task: &AgentTaskExecution,
    source: &str,
    occurrence_id: &str,
    success: bool,
    public_answer: &Option<serde_json::Value>,
    heard_by: EndHeardBy,
) -> InboxEvent {
    if heard_by != EndHeardBy::Waiter {
        let mut payload = serde_json::json!({"task_id":task.task_id,"source_id":source,"occurrence_id":occurrence_id,"success":success,"event":peer_event_name(occurrence_id, success)});
        let answer = if heard_by == EndHeardBy::Creator {
            public_answer.clone()
        } else {
            public_answer
                .as_ref()
                .and_then(super::peer_follows::follower_answer)
        };
        if let Some(answer) = answer {
            payload["public_answer"] = answer;
        }
        // A task keeps its id across corrections and continuations, so the turn is the prompt
        // that ended it.
        if let Some(turn) = public_answer
            .as_ref()
            .and_then(|answer| Some((answer.get("agent_id")?, answer.get("prompt_id")?)))
        {
            payload["turn"] = serde_json::json!({"agent_id":turn.0,"turn_ref":turn.1});
        }
        return occurrence(
            &task.room_id,
            &task.agent_id,
            source,
            occurrence_id,
            "peer_event",
            payload,
        );
    }
    occurrence(
        &task.room_id,
        &task.agent_id,
        source,
        occurrence_id,
        if source_completed(success, public_answer) {
            "source_completed"
        } else {
            "source_lost"
        },
        serde_json::json!({"task_id":task.task_id,"source_id":source,"public_history_ref":source,"occurrence_id":occurrence_id,"success":success,"public_answer":public_answer}),
    )
}

/// A watched process or wake source that exited with a non-zero status, or with one
/// nobody could read, reached its real end (`process_lost: false` / `end: "failed"` /
/// `end: "unknown"`), so it is `source_completed` rather than `source_lost`.
fn source_completed(success: bool, public_answer: &Option<serde_json::Value>) -> bool {
    if success {
        return true;
    }
    let Some(answer) = public_answer.as_ref() else {
        return false;
    };
    if let Some(end) = answer.get("end").and_then(serde_json::Value::as_str) {
        return matches!(end, "failed" | "unknown");
    }
    answer.get("kind").and_then(serde_json::Value::as_str) == Some("process")
        && answer
            .get("process_lost")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
}

/// What a followed peer's end was: a source lost on another kernel says so itself.
fn peer_event_name(occurrence_id: &str, success: bool) -> &'static str {
    if success {
        "turn_ended"
    } else if occurrence_id.starts_with(super::peer_follows::SOURCE_LOST_OCCURRENCE) {
        "source_lost"
    } else {
        "turn_failed"
    }
}

pub fn recover_source(
    tx: &Transaction<'_>,
    task: &mut AgentTaskExecution,
    mut registration: Registration,
) -> Result<(), DaemonError> {
    // A followed task may end in another room of the owner; its outcome is recorded there.
    let any_room = registration.peer
        && super::peer_follows::followed_task(tx, &registration.source_id)?.is_some();
    let source: Option<(i64,String,bool,Option<String>)> = tx.query_row("SELECT sequence,occurrence_id,success,public_answer FROM agent_source_occurrences WHERE (room_id=?1 OR ?4) AND source_id=?2 AND sequence>?3 AND (peer_only=0 OR ?5) ORDER BY sequence DESC LIMIT 1",params![task.room_id,registration.source_id,sql_integer(registration.source_cursor)?,any_room,registration.peer],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(sql)?;
    if let Some((seq, id, success, answer)) = source {
        if success && super::delegation::unbound(task, &registration) {
            return Ok(());
        }
        let public_answer = answer
            .map(|v| decode::<serde_json::Value>(&v))
            .transpose()?;
        event(
            tx,
            source_end(
                task,
                &registration.source_id,
                &id,
                success,
                &public_answer,
                heard_by(tx, task, &registration)?,
            ),
        )?;
        registration.live = super::peer_follows::outlives(tx, &registration, &id)?;
        registration.source_cursor =
            u64::try_from(seq).map_err(|_| error("corrupt source sequence"))?;
        tx.execute(
            "UPDATE agent_registrations SET payload=?2 WHERE id=?1",
            params![registration.id, encode(&registration)?],
        )
        .map_err(sql)?;
        if let Some(o) = task
            .obligations
            .iter_mut()
            .find(|o| Some(&o.id) == registration.obligation_id.as_ref() && o.status == "open")
        {
            o.status = if success { "settling" } else { "failed" }.into();
            task.revision += 1;
            save(tx, task)?;
        }
    }
    Ok(())
}

/// Questions are the only source a normal turn may end on without an explicit yield, alone or
/// beside work that outlives its turn. This never covers other obligations or an active goal.
/// A question whose wait ended on an earlier turn cannot retain a new wait.
fn retain_question_wait(
    tx: &Transaction<'_>,
    t: &mut AgentTaskExecution,
    now: u64,
) -> Result<bool, DaemonError> {
    // Work that outlives its turn stays supervised by itself and wakes the agent when it ends. A
    // question also outlives it, but the turn that asked waits for its answer.
    let unsettled = |o: &&AgentObligation| {
        matches!(o.status.as_str(), "open" | "settling" | "failed")
            && (o.kind == "interaction" || !o.outlives_turn())
    };
    if t.wait.is_none()
        && t.goal.is_none()
        && t.obligations.iter().any(|o| unsettled(&o))
        && t.obligations
            .iter()
            .filter(unsettled)
            .all(|o| o.kind == "interaction")
    {
        let mut current_turn_ids = Vec::new();
        for o in t.obligations.iter().filter(|o| {
            o.kind == "interaction" && matches!(o.status.as_str(), "open" | "settling" | "failed")
        }) {
            if super::wakes::wake_armed_in_prompt(tx, &o.id, &t.task_id, &t.prompt_id)? {
                current_turn_ids.push(o.id.as_str());
            }
        }
        if current_turn_ids.is_empty() {
            return Ok(false);
        }
        let regs = registrations(tx, &t.task_id)?;
        let selected: Vec<_> = regs
            .into_iter()
            .filter(|r| {
                r.obligation_id
                    .as_deref()
                    .is_some_and(|id| current_turn_ids.contains(&id))
            })
            .collect();
        let deadline_ms = super::wakes::question_deadline(tx, t, &selected, now)?;
        t.wait = Some(AgentWait {
            registration_ids: selected.into_iter().map(|r| r.id).collect(),
            deadline_ms: Some(deadline_ms),
            started_at_ms: now,
            inbox_cursor: 0,
            last_checked_at_ms: now,
        });
        t.state = ExecutionState::Waiting;
        t.reason = "Waiting for the answer to a non-blocking question".into();
        return Ok(true);
    }
    Ok(false)
}

/// How `task` hears the end of the source `registration` follows or waits on. A follow of a peer
/// its agent created is heard as its creator hears it, whichever of its follows reports it.
fn heard_by(
    tx: &Transaction<'_>,
    task: &AgentTaskExecution,
    registration: &Registration,
) -> Result<EndHeardBy, DaemonError> {
    if !registration.peer || registration.obligation_id.is_some() {
        return Ok(EndHeardBy::Waiter);
    }
    Ok(
        if super::created_peers::is_creator_follow(tx, &task.agent_id, registration)?
            || super::created_peers::hears_as_creator(
                tx,
                &task.room_id,
                &task.agent_id,
                &registration.source_id,
            )?
        {
            EndHeardBy::Creator
        } else {
            EndHeardBy::Follower
        },
    )
}
