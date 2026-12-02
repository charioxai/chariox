//! A parent always follows its children: when a child's work ends, the parent
//! gets one urgent inbox event that steers it if it runs and wakes it if it is parked.
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, ExecutionState, InboxEvent, Operation, PublicationDelivery,
};
use crate::provider::{TurnOutcome, TurnOutcomeKind};

impl KernelRuntimeState {
    /// Records `child_finished` for the parent of the agent whose task just ended and
    /// delivers it. A child with no live parent tells nobody.
    pub(super) async fn announce_child_finished(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
    ) -> Result<(), DaemonError> {
        self.announce_child_end(task, failure, public_answer, false)
            .await
    }

    /// `announce_child_finished` for the path that claimed the task's publication: the claim is
    /// marked told in the step that hands the end over, so a telling cut short before that step
    /// is told again from the claim, and one cut short after it never is.
    pub(super) async fn announce_claimed_child_finished(
        &self,
        task: &AgentTaskExecution,
        delivery: &PublicationDelivery,
    ) -> Result<(), DaemonError> {
        self.announce_child_end(
            task,
            delivery.failure.as_ref(),
            delivery.public_answer.as_ref(),
            true,
        )
        .await
    }

    async fn announce_child_end(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
        claimed: bool,
    ) -> Result<(), DaemonError> {
        if let Some((room, parent)) = self
            .record_child_finished(task, failure, public_answer, claimed)
            .await?
        {
            Box::pin(self.deliver_agent_inbox(&room, &parent)).await?;
        }
        Ok(())
    }

    async fn record_child_finished(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
        claimed: bool,
    ) -> Result<Option<(String, String)>, DaemonError> {
        // The agent no longer holds decisions: they move up before anyone is told it finished.
        self.move_decisions_up(&task.room_id, &task.agent_id, Some(&task.task_id))
            .await?;
        let child = match self.owned.agent_store.get_agent(&task.agent_id) {
            Ok(child) => child,
            // A deleted child has nobody left to tell.
            Err(DaemonError::AgentNotFound { .. }) => {
                self.child_end_told(task, claimed, None)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(parent_id) = child.parent_agent_id() else {
            self.child_end_told(task, claimed, None)?;
            return Ok(None);
        };
        let parent = match self.owned.agent_store.get_agent(parent_id) {
            Ok(parent) if !parent.archived() => parent,
            _ => {
                self.child_end_told(task, claimed, None)?;
                return Ok(None);
            }
        };
        let deadline_reached = self
            .owned
            .durable_state_store
            .agent_deadline(&task.room_id, &task.agent_id)?
            .is_some_and(|deadline| deadline.state == crate::local::AgentDeadlineState::Reached);
        let outcome = self.owned.finished_task_outcome(task, failure);
        // A blocked `chariox.agents.run` call takes the end in place of the inbox event.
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
                },
            )
            .await
        {
            self.child_end_told(task, claimed, None)?;
            return Ok(None);
        }
        let finished_at_ms = self
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&task.room_id, &task.agent_id, &task.prompt_id)?
            .and_then(|event| {
                event
                    .metadata
                    .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)?
                    .as_u64()
            })
            .unwrap_or_else(crate::session::unix_epoch_ms);
        let event_answer = child_finished_answer(task, &outcome, deadline_reached, public_answer);
        let mut event = ledger::occurrence(
            parent.session_id(),
            parent.id(),
            child.id(),
            &format!("child-finished-{}", task.task_id),
            "child_finished",
            serde_json::json!({
                "child_agent_id": child.id(),
                "child_alias": child.alias(),
                "child_task_id": task.task_id,
                "success": matches!(
                    outcome.kind,
                    crate::provider::TurnOutcomeKind::Completed | crate::provider::TurnOutcomeKind::AnsweredInTurn
                ),
                "outcome": outcome,
                "finished_at_ms": finished_at_ms,
                "deadline_reached": deadline_reached,
                "resumes_at_ms": child.usage_limit_stop().and_then(|stop| match stop.state {
                    crate::agent::UsageLimitStopState::Armed { at_ms } => Some(at_ms),
                    _ => None,
                }),
                "public_answer": event_answer,
            }),
        );
        event.urgent = true;
        self.child_end_told(task, claimed, Some(event))?;
        if parent.session_id() != task.room_id {
            // The delegate registration belongs to the parent Room. Its original receipt stays
            // with the child's task in its own Room.
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::SourceOutcome {
                    room: parent.session_id().into(),
                    source: task.task_id.clone(),
                    occurrence: format!("task-terminal-{}", task.task_id),
                    now: crate::session::unix_epoch_ms(),
                    public_answer: public_answer.cloned(),
                    success: task.state == ExecutionState::Done,
                })?;
        }
        Ok(Some((
            parent.session_id().to_owned(),
            parent.id().to_owned(),
        )))
    }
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
    /// A blocking waiter stopped with the old kernel. Reuse the exact answer
    /// already recorded for its task and let the inbox deliver it once.
    pub(super) async fn recover_child_completions(&self) -> Result<(), DaemonError> {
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
            // This tells the end its publication claimed, if the old kernel stopped before
            // telling it: the claim is marked told with it, so the publisher does not tell it again.
            self.record_child_finished(&task, failure.as_ref(), end.answer.as_ref(), true)
                .await?;
        }
        Ok(())
    }

    /// The end of `task` reached its parent: `event` enters the parent's inbox (none when the
    /// blocking call took the end or nobody is left to tell), and a claimed publication is
    /// marked told in the same step.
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
    pub(super) async fn announce_child_interrupted(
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
    pub(super) fn finished_task_outcome(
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
}
