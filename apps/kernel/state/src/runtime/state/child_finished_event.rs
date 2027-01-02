//! A parent always follows its children: when a child's work ends, the parent
//! gets one urgent inbox event that steers it if it runs and wakes it if it is parked.
use super::task_work_flight::TaskWorkClaim;
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, ExecutionState, InboxEvent, Operation, PublicationDelivery,
};
use crate::provider::{TurnOutcome, TurnOutcomeKind};
use std::sync::Arc;

impl KernelRuntimeState {
    /// Records `child_finished` for the parent of the agent whose task just ended and
    /// delivers it. A child with no live parent tells nobody.
    pub async fn announce_child_finished(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
    ) -> Result<(), DaemonError> {
        self.announce_child_end(task, failure, public_answer, None)
            .await
    }

    /// `announce_child_finished` for the path that claimed the task's publication, under `hold`,
    /// its hold on telling the parent: the claim is marked told in the step that puts the end in
    /// the parent's inbox, or by the blocking call's receipt when the call took the end, so a
    /// telling cut short before that step is told again from the claim, and one cut short after
    /// it never is.
    pub async fn announce_claimed_child_finished(
        &self,
        task: &AgentTaskExecution,
        delivery: &PublicationDelivery,
        hold: &Arc<TaskWorkClaim>,
    ) -> Result<(), DaemonError> {
        self.announce_child_end(
            task,
            delivery.failure.as_ref(),
            delivery.public_answer.as_ref(),
            Some(hold),
        )
        .await
    }

    async fn announce_child_end(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
        claimed: Option<&Arc<TaskWorkClaim>>,
    ) -> Result<(), DaemonError> {
        if let Some((room, parent)) = self
            .record_child_finished(task, failure, public_answer, claimed)
            .await?
        {
            Box::pin(self.deliver_agent_inbox(&room, &parent)).await?;
        }
        Ok(())
    }

    /// The delegate registration of a child placed in another Room belongs to the parent's Room.
    /// Its original receipt stays with the child's task in its own Room.
    pub fn settle_in_parent_room(
        &self,
        task: &AgentTaskExecution,
        public_answer: Option<&serde_json::Value>,
    ) -> Result<(), DaemonError> {
        let agents = &self.owned.agent_store;
        let Some(room) = agents
            .get_agent(&task.agent_id)
            .ok()
            .and_then(|child| agents.get_agent(child.parent_agent_id()?).ok())
            .map(|parent| parent.session_id().to_owned())
            .filter(|room| room != &task.room_id)
        else {
            return Ok(());
        };
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                room,
                source: task.task_id.clone(),
                occurrence: format!("task-terminal-{}", task.task_id),
                now: crate::session::unix_epoch_ms(),
                public_answer: public_answer.cloned(),
                success: task.state == ExecutionState::Done,
            })?;
        Ok(())
    }

    async fn record_child_finished(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
        claimed: Option<&Arc<TaskWorkClaim>>,
    ) -> Result<Option<(String, String)>, DaemonError> {
        let told_claim = claimed.is_some();
        if task.state == ExecutionState::Done {
            self.settle_done_turn_decisions(
                &task.room_id,
                &task.agent_id,
                &task.task_id,
                &task.prompt_id,
            )
            .await?;
        } else {
            // A stopped or blocked agent no longer holds decisions: they move up before anyone is told it finished.
            self.move_decisions_up(&task.room_id, &task.agent_id, Some(&task.task_id))
                .await?;
        }
        let child = match self.owned.agent_store.get_agent(&task.agent_id) {
            Ok(child) => child,
            // A deleted child has nobody left to tell.
            Err(DaemonError::AgentNotFound { .. }) => {
                self.child_end_told(task, told_claim, None)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(parent_id) = child.parent_agent_id() else {
            self.child_end_told(task, told_claim, None)?;
            return Ok(None);
        };
        let parent = match self.owned.agent_store.get_agent(parent_id) {
            // What a visitor's agent answers is for its visitor alone.
            Ok(parent) if !parent.archived() && !child.answers_visitor() => parent,
            _ => {
                self.child_end_told(task, told_claim, None)?;
                return Ok(None);
            }
        };
        let deadline_reached = self
            .owned
            .durable_state_store
            .agent_deadline(&task.room_id, &task.agent_id)?
            .is_some_and(|deadline| deadline.state == crate::local::AgentDeadlineState::Reached);
        let outcome = self.owned.finished_task_outcome(task, failure);
        // A blocked `chariox.agents.run` call takes the end in place of the inbox event. A claim
        // stays pending until the call's receipt marks it told, and the call keeps the hold on
        // telling the parent meanwhile: a kernel stop before that receipt leaves the end to be
        // told again, and a live call keeps the publisher and startup recovery off it.
        if self
            .owned
            .agent_run_waiters
            .claim(
                child.id(),
                super::agent_run_waiters::WorkerEnd {
                    task: task.clone(),
                    outcome: outcome.clone(),
                    deadline_reached,
                    public_answer: public_answer.cloned(),
                    telling: claimed.cloned(),
                },
            )
            .await
        {
            return Ok(None);
        }
        let settled_at_ms = self
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&task.room_id, &task.agent_id, &task.prompt_id)?
            .and_then(|event| {
                event
                    .metadata
                    .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)?
                    .as_u64()
            });
        // The wire clock starts at prompt settlement, including any subsequent wait.
        let finished_at_ms = settled_at_ms.unwrap_or_else(crate::session::unix_epoch_ms);
        let delivered_at_ms = crate::session::unix_epoch_ms();
        let finish_to_inbox_ms = delivered_at_ms.saturating_sub(finished_at_ms);
        let event_answer = child_finished_answer(task, &outcome, deadline_reached, public_answer);
        // This task ended; the parent must not take the child for finished while another one is open.
        let other_tasks_unfinished = self
            .owned
            .durable_state_store
            .agent_has_other_unfinished_task(&task.room_id, &task.agent_id, &task.task_id)?;
        let mut event = ledger::occurrence(
            parent.session_id(),
            parent.id(),
            child.id(),
            &format!("child-finished-{}", task.task_id),
            "child_finished",
            serde_json::json!({
                "child_agent_id": child.id(),
                "child_room_id": task.room_id,
                "child_alias": child.alias(),
                "child_task_id": task.task_id,
                "success": matches!(
                    outcome.kind,
                    crate::provider::TurnOutcomeKind::Completed | crate::provider::TurnOutcomeKind::AnsweredInTurn
                ),
                "outcome": outcome,
                "finished_at_ms": finished_at_ms,
                "delivered_at_ms": delivered_at_ms,
                "finish_to_inbox_ms": finish_to_inbox_ms,
                "deadline_reached": deadline_reached,
                "other_tasks_unfinished": other_tasks_unfinished,
                "resumes_at_ms": child.usage_limit_stop().and_then(|stop| match stop.state {
                    crate::agent::UsageLimitStopState::Armed { at_ms } => Some(at_ms),
                    _ => None,
                }),
                "public_answer": event_answer,
            }),
        );
        if let Some(notify) = task.notify {
            event.payload["notify"] = serde_json::json!(notify);
        }
        self.owned.tell_work_going_on(task, &mut event.payload)?;
        self.attach_late_finish_note(
            task,
            settled_at_ms,
            delivered_at_ms,
            public_answer,
            &mut event.payload,
        );
        event.urgent = true;
        self.child_end_told(task, told_claim, Some(event))?;
        crate::logging::info_with_fields(
            "runtime.agent_lifecycle",
            "delivered child_finished to parent inbox",
            serde_json::json!({
                "room_id": parent.session_id(),
                "parent_agent_id": parent.id(),
                "child_agent_id": child.id(),
                "child_task_id": task.task_id,
                "outcome_kind": outcome.kind,
                "finished_at_ms": finished_at_ms,
                "delivered_at_ms": delivered_at_ms,
                "finish_to_inbox_ms": finish_to_inbox_ms,
                "remote_execution": child.remote_execution().is_some(),
            }),
        );
        // Work the finished turn left running keeps the delegation open: Stop reaches it there.
        if !self.owned.finished_task_left_work(task)? {
            self.settle_in_parent_room(task, public_answer)?;
        }
        Ok(Some((
            parent.session_id().to_owned(),
            parent.id().to_owned(),
        )))
    }

    /// Row 777: when a `child_finished` notice arrives a minute or more after its turn ended,
    /// record one plain line saying how long ago the turn ended and whether the agent has worked
    /// on since. Joins with any existing Row 1892 takeover note so there is never a second line.
    fn attach_late_finish_note(
        &self,
        task: &AgentTaskExecution,
        settled_at_ms: Option<u64>,
        delivered_at_ms: u64,
        public_answer: Option<&serde_json::Value>,
        payload: &mut serde_json::Value,
    ) {
        const LATE_CHILD_FINISH_MS: u64 = 60_000;
        let answer_prompt_id = public_answer
            .and_then(|answer| answer["prompt_id"].as_str())
            .filter(|prompt| !prompt.is_empty())
            .unwrap_or(&task.prompt_id);
        let ended_at_ms = if answer_prompt_id == task.prompt_id {
            settled_at_ms
        } else {
            self.owned
                .operational_history_store
                .load_prompt_settlement_event(&task.room_id, &task.agent_id, answer_prompt_id)
                .ok()
                .flatten()
                .and_then(|event| {
                    event
                        .metadata
                        .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)?
                        .as_u64()
                })
        };
        // An answer written before a wait needs a warning even with no clock or a short wait.
        let earlier_answer = payload.get("note").is_none()
            && super::agent_task_completion::resolved_by_receipts(task)
            && public_answer.is_some_and(|answer| {
                answer["prompt_id"] == task.prompt_id.as_str()
                    && answer["excerpt"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
            });
        let active_other_prompt = self
            .owned
            .session_store
            .get_session(&task.room_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &task.agent_id)
            })
            .is_some_and(|prompt| prompt.id() != answer_prompt_id);
        if active_other_prompt {
            payload["worked_since"] = true.into();
        }
        let Some(ended_at_ms) = ended_at_ms else {
            if earlier_answer {
                payload["note"] =
                    "The task waited after this answer. The same agent may have a newer answer."
                        .into();
            }
            return;
        };
        let lag_ms = delivered_at_ms.saturating_sub(ended_at_ms);
        // A later turn is a reading reference only. Failure to look it up must not block delivery.
        let later_turn_id = self
            .owned
            .operational_history_store
            .load_latest_agent_settlement_event(&task.room_id, &task.agent_id)
            .ok()
            .flatten()
            .filter(|event| {
                event
                    .metadata
                    .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|time| time > ended_at_ms)
            })
            .and_then(|event| event.prompt_id)
            .filter(|id| id != answer_prompt_id);
        // Do not use `other_tasks_unfinished` here: an older parked wait is not work after this turn.
        let taken_over = payload
            .get("continues_in_task")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| !id.is_empty());
        let worked_since = later_turn_id.is_some() || active_other_prompt || taken_over;

        if worked_since {
            payload["worked_since"] = true.into();
        }
        if lag_ms < LATE_CHILD_FINISH_MS && !earlier_answer {
            return;
        }
        let when = format_utc_timestamp(ended_at_ms);
        if lag_ms < LATE_CHILD_FINISH_MS {
            let mut note = format!("This answer was written at {when}. The task then waited. The same agent may have a newer answer.");
            if let Some(id) = later_turn_id {
                note.push_str(&format!(
                    " Read a later turn with chariox.history.turn (agent_ref: {}, turn_ref: {id}).",
                    task.agent_id
                ));
            }
            payload["note"] = note.into();
            return;
        }
        let ago = format_elapsed_ago(lag_ms);
        if let Some(existing) = payload
            .get("note")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .map(str::to_owned)
        {
            let lead = if worked_since {
                format!("This turn ended {ago} ({when}); the agent has worked on since.")
            } else {
                format!("This turn ended {ago} ({when}).")
            };
            payload["note"] = format!("{lead} {existing}").into();
            return;
        }

        let waited = super::agent_task_completion::resolved_by_receipts(task)
            || matches!(
                task.reason.as_str(),
                ledger::EXPIRED_WAIT_DEADLINE_REASON
                    | ledger::EXPIRED_WAIT_WATCH_GONE_REASON
                    | ledger::EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON
            );
        let mut line = format!("This turn ended {ago} ({when}).");
        if waited {
            line.push_str(" The task waited after this turn.");
        }
        if worked_since {
            match later_turn_id {
                Some(id) => line.push_str(&format!(
                    " The agent has worked on since and may have a newer answer (read a later turn with chariox.history.turn: agent_ref: {}, turn_ref: {id}).",
                    task.agent_id
                )),
                None => {
                    line.push_str(" The agent has worked on since and may have a newer answer.");
                }
            }
        } else if earlier_answer {
            line.push_str(" The same agent may have a newer answer.");
        }
        payload["note"] = line.into();
    }
}

fn format_elapsed_ago(elapsed_ms: u64) -> String {
    let total_minutes = elapsed_ms / 60_000;
    if total_minutes < 60 {
        if total_minutes == 1 {
            "1 minute ago".into()
        } else {
            format!("{total_minutes} minutes ago")
        }
    } else {
        let hours = total_minutes / 60;
        let mins = total_minutes % 60;
        if mins == 0 {
            if hours == 1 {
                "1 hour ago".into()
            } else {
                format!("{hours} hours ago")
            }
        } else {
            format!("{hours}h {mins}m ago")
        }
    }
}

fn format_utc_timestamp(at_ms: u64) -> String {
    i64::try_from(at_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map_or_else(
            || format!("{at_ms} ms since the Unix epoch"),
            |t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        )
}

fn child_finished_answer(
    task: &AgentTaskExecution,
    outcome: &TurnOutcome,
    deadline_reached: bool,
    public_answer: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut answer = public_answer.cloned().unwrap_or_default();
    if answer["excerpt"]
        .as_str()
        .is_some_and(|excerpt| !excerpt.trim().is_empty())
    {
        return answer;
    }
    let reason = match outcome.kind {
        TurnOutcomeKind::Completed => "The child finished without a text answer.".into(),
        TurnOutcomeKind::Cancelled if deadline_reached => {
            "The child was cancelled when its deadline was reached.".into()
        }
        TurnOutcomeKind::Cancelled => "The child was cancelled.".into(),
        _ => outcome.notice(),
    };
    answer["agent_id"] = task.agent_id.as_str().into();
    answer["task_id"] = task.task_id.as_str().into();
    answer["prompt_id"] = task.prompt_id.as_str().into();
    // A continued task keeps its original id. History needs the prompt that just ended.
    answer["excerpt"] = format!(
        "{reason} Read the child's turn with chariox.history.turn (agent_ref: {}, turn_ref: {}).",
        task.agent_id, task.prompt_id,
    )
    .into();
    answer
}

impl KernelRuntimeState {
    /// A blocking waiter stopped with the old kernel. Its end is told like any other, from the
    /// task's publication claim and under the same hold: an end a live path tells right now, or
    /// told already, is left alone. A task without a claim is claimed with the exact answer
    /// already recorded for it.
    pub async fn recover_child_completions(&self) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        for end in store.agent_undelivered_delegate_ends()? {
            let Some(task) = store.agent_task(&end.task)? else {
                continue;
            };
            if !self
                .owned
                .agent_store
                .get_agent(&task.agent_id)
                .is_ok_and(|child| child.parent_agent_id() == Some(end.parent.as_str()))
            {
                continue;
            }
            let failure = end
                .answer
                .as_ref()
                .and_then(|answer| answer.get("outcome"))
                .cloned()
                .and_then(|outcome| serde_json::from_value::<TurnOutcome>(outcome).ok());
            self.publish_to_parent_once(&task, failure.as_ref(), end.answer.as_ref(), None)
                .await?;
        }
        Ok(())
    }

    /// The end of `task` reached its parent: `event` enters the parent's inbox (none when nobody
    /// is left to tell), and a claimed publication is marked told in the same step.
    fn child_end_told(
        &self,
        task: &AgentTaskExecution,
        claimed: bool,
        event: Option<InboxEvent>,
    ) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        if claimed {
            store.agent_lifecycle(Operation::TaskPublished {
                room: task.room_id.clone(),
                task: task.task_id.clone(),
                event,
            })?;
        } else if let Some(event) = event {
            store.agent_lifecycle(Operation::Occur(event))?;
        }
        Ok(())
    }

    /// A restart ended the child's turn; its parent reads that as an interruption it can retry.
    /// Outside the publication claim: the task has not ended, and its own end publishes later.
    pub async fn announce_child_interrupted(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        reason: &str,
    ) -> Result<(), DaemonError> {
        let Some(task) = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?
            .into_iter()
            .rev()
            .find(|task| task.prompt_id == prompt)
        else {
            return Ok(());
        };
        let outcome = TurnOutcome::interrupted_by_restart(reason);
        self.announce_child_finished(&task, Some(&outcome), None)
            .await
    }
}

impl KernelRuntimeOwnedState {
    /// How a finished task's turn ended.
    pub fn finished_task_outcome(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
    ) -> TurnOutcome {
        if task.state == ExecutionState::Done {
            failure
                .filter(|outcome| {
                    outcome.is_error()
                        || outcome.kind == crate::provider::TurnOutcomeKind::AnsweredInTurn
                })
                .cloned()
                .or_else(|| {
                    self.recorded_turn_outcome(task).filter(|outcome| {
                        outcome.kind == crate::provider::TurnOutcomeKind::AnsweredInTurn
                    })
                })
                .unwrap_or_else(TurnOutcome::completed)
        } else {
            // A task that did not finish its work ended cancelled or failed, whatever its turn recorded.
            let mut outcome = failure
                .cloned()
                .or_else(|| self.recorded_turn_outcome(task))
                .filter(|outcome| outcome.kind != crate::provider::TurnOutcomeKind::Completed)
                .unwrap_or_else(TurnOutcome::cancelled);
            // The parent reads why it ended: an outcome with no words of its own says the task's.
            if outcome.reason.is_empty() {
                outcome.reason.clone_from(&task.reason);
            }
            outcome
        }
    }

    /// The outcome the child's last turn recorded in its history, if any.
    fn recorded_turn_outcome(&self, task: &AgentTaskExecution) -> Option<TurnOutcome> {
        self.operational_history_store
            .load_prompt_settlement_event(&task.room_id, &task.agent_id, &task.prompt_id)
            .ok()
            .flatten()
            .and_then(|settlement| {
                settlement
                    .metadata
                    .get(crate::history::TURN_OUTCOME_METADATA_KEY)
                    .and_then(|outcome| serde_json::from_value(outcome.clone()).ok())
            })
    }

    /// The latest turn or admission-refusal outcome recorded in the agent's history, if any.
    pub fn latest_recorded_turn_outcome(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> Option<TurnOutcome> {
        self.operational_history_store
            .load_latest_agent_settlement_event(room_id, agent_id)
            .ok()
            .flatten()
            .and_then(|settlement| {
                settlement
                    .metadata
                    .get(crate::history::TURN_OUTCOME_METADATA_KEY)
                    .and_then(|outcome| serde_json::from_value(outcome.clone()).ok())
            })
    }
}
