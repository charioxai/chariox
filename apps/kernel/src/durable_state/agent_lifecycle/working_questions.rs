//! Row 773: the owner question of a task that keeps working.
//!
//! `chariox.events.blocked` stops a task only while nothing else of it runs. A task with a
//! delegate, a job or a watched process still running, and a turn that goes on to start, follow
//! or message work after it asked, keep working: the question waits here until the runtime has
//! opened it as a non-blocking question, whose answer reaches the agent as an inbox event.
use super::*;

/// A question the runtime still has to open for its working task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkingQuestion {
    pub(crate) task_id: String,
    pub(crate) reason: String,
    pub(crate) reply: Option<QuestionReply>,
}

/// Work of `t` that runs without its turn and reports its end to its task. A blocked task's wake
/// for such an end is retired, so blocking would stop the agent from collecting it. A timer or a
/// person's card is no work, and a reply or a followed peer reaches a blocked agent as it reaches any other.
pub(super) fn runs_other_work(t: &AgentTaskExecution) -> bool {
    t.obligations
        .iter()
        .any(|o| o.outlives_turn() && o.kind != "timer" && !o.is_person_card())
}

/// Whether a question of the working task `t` can stay open beside its other work.
pub(super) fn stays_open(t: &AgentTaskExecution) -> bool {
    t.state == ExecutionState::Working
        && t.goal.is_none()
        && t.pending_prompt_id.is_none()
        && t.wait.is_none()
        && runs_other_work(t)
}

pub(super) fn keep(
    tx: &Transaction<'_>,
    task: &str,
    reason: &str,
    reply: &Option<QuestionReply>,
) -> Result<(), DaemonError> {
    tx.execute(
        "INSERT INTO agent_working_questions(task_id,reason,reply) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET reason=excluded.reason,reply=excluded.reply",
        params![task, reason, encode(reply)?],
    )
    .map_err(sql)?;
    Ok(())
}

/// The gate of a call that starts, follows or messages work. A turn that asked its owner a
/// question and then goes on with other work is not blocked: its task works again and the
/// question stays open.
pub(super) fn working_turn(
    tx: &Transaction<'_>,
    t: &mut AgentTaskExecution,
    prompt: &str,
) -> Result<(), DaemonError> {
    if t.state != ExecutionState::Blocked
        || t.owner_action != Some(TaskOwnerAction::Question)
        || t.goal.is_some()
        || t.pending_prompt_id.is_some()
        || t.wait.is_some()
        || !is_asked_block(tx, t)?
        || supervision::is_interrupted_block(tx, t)?
    {
        return current(t, prompt);
    }
    current_prompt(t, prompt)?;
    keep(tx, &t.task_id, &t.reason, &t.question_reply)?;
    record_block(tx, t, false)?;
    t.state = ExecutionState::Working;
    t.owner_action = None;
    t.question_reply = None;
    t.reason.clear();
    t.revision += 1;
    save(tx, t)
}

/// Records whether the block of `t` is a question the agent asked (`AskOwner`): the only block its
/// turn may leave by going on with other work. A person holding the agent's browser
/// (`BlockForQuestion`), an owner block and an interrupted attempt keep the task blocked.
pub(super) fn record_block(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
    asked: bool,
) -> Result<(), DaemonError> {
    if asked && t.state == ExecutionState::Blocked {
        tx.execute(
            "INSERT INTO agent_question_blocks(task_id,blocked_revision) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET blocked_revision=excluded.blocked_revision",
            params![t.task_id, sql_integer(t.blocked_revision)?],
        )
    } else {
        tx.execute(
            "DELETE FROM agent_question_blocks WHERE task_id=?1",
            params![t.task_id],
        )
    }
    .map_err(sql)?;
    Ok(())
}

/// Whether `t`'s current block is a question the agent asked.
pub(super) fn is_asked_block(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
) -> Result<bool, DaemonError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_question_blocks WHERE task_id=?1 AND blocked_revision=?2)",
        params![t.task_id, sql_integer(t.blocked_revision)?],
        |r| r.get(0),
    )
    .map_err(sql)
}

/// The runtime opened the question of `task`, or its turn is over and nothing can ask it.
pub(super) fn settled(tx: &Transaction<'_>, task: &str) -> Result<Outcome, DaemonError> {
    tx.execute(
        "DELETE FROM agent_working_questions WHERE task_id=?1",
        [task],
    )
    .map_err(sql)?;
    Ok(Outcome::Saved)
}

/// The question of a task of `agent` that the runtime still has to open, with the turn that
/// asked it.
pub(super) fn of_agent(
    db: &Connection,
    room: &str,
    agent: &str,
) -> Result<Option<(String, WorkingQuestion)>, DaemonError> {
    db.query_row(
        "SELECT t.prompt_id,q.task_id,q.reason,q.reply FROM agent_working_questions q JOIN agent_tasks t ON t.task_id=q.task_id WHERE t.room_id=?1 AND t.agent_id=?2",
        params![room, agent],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        },
    )
    .optional()
    .map_err(sql)?
    .map(|(prompt, task_id, reason, reply)| {
        Ok((
            prompt,
            WorkingQuestion {
                task_id,
                reason,
                reply: decode(&reply)?,
            },
        ))
    })
    .transpose()
}
