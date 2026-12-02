//! Publish a completed task whether it ended at a provider boundary or while handling a receipt.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, Operation};

/// The work key of a finished task's publication, before its task id.
const PUBLISH_WORK: &str = "publish:";

impl KernelRuntimeState {
    /// Row 816: a finished task publishes the moment its last wait ends, not on a later sweep.
    /// Every committed lifecycle step can be that end, so after each one the tasks that wait on
    /// nothing the ledger holds publish. A task whose agent is in a turn is left to the end of
    /// that turn, which publishes every finished task of its agent, and is not read again here.
    /// A publication turned away while every place of the work runs is started again when a
    /// place frees up.
    pub(crate) async fn run_finished_task_publisher(&self) {
        let mut left_to_turn_end = std::collections::BTreeSet::new();
        loop {
            self.publish_due_finished_tasks(&mut left_to_turn_end);
            tokio::select! {
                () = self.owned.durable_state_store.agent_lifecycle_commit() => {}
                () = self.task_work.child_place_freed() => {}
            }
        }
    }

    /// Starts the publication of every due task. Each runs as its own work: telling a parent
    /// can wait on that parent's provider, and one parent that does not answer must not hold the
    /// outcomes of other agents. Its own commit asks for the next read. A publication turned away
    /// earlier whose task is no longer read here was published another way (its agent's turn
    /// ended): it gives up its turn, so it holds no place back from the tasks still due.
    pub(super) fn publish_due_finished_tasks(
        &self,
        left_to_turn_end: &mut std::collections::BTreeSet<String>,
    ) {
        let due = match self.owned.durable_state_store.agent_finished_tasks_due() {
            Ok(due) => due,
            Err(error) => return finished_task_retained(None, &error),
        };
        left_to_turn_end.retain(|id| due.iter().any(|task| &task.task_id == id));
        let mut ready = Vec::new();
        for task in due {
            if left_to_turn_end.contains(&task.task_id) {
                continue;
            }
            // A task of a deleted Room has nobody left to publish to.
            let now_ready = match self.owned.session_store.get_session(&task.room_id) {
                Ok(session) => self.finished_task_ready(&task, &session),
                Err(_) => Ok(false),
            };
            match now_ready {
                Ok(true) => ready.push((format!("{PUBLISH_WORK}{}", task.task_id), task)),
                Ok(false) => {
                    left_to_turn_end.insert(task.task_id);
                }
                Err(error) => finished_task_retained(Some(&task.task_id), &error),
            }
        }
        self.task_work.forget_waiting_children_except(
            PUBLISH_WORK,
            &ready.iter().map(|(key, _)| key.clone()).collect(),
        );
        for (key, task) in ready {
            self.spawn_child_task_work(key, move |state| async move {
                let answer = state.finished_task_answer(&task)?;
                state
                    .publish_agent_task_completion(&task, None, answer)
                    .await
                    .map(drop)
            });
        }
    }

    /// Whether a finished task can publish now: not yet published, its agent between turns, and
    /// nothing the task started still running.
    fn finished_task_ready(
        &self,
        task: &AgentTaskExecution,
        session: &crate::session::RuntimeSession,
    ) -> Result<bool, DaemonError> {
        Ok(task.state == ExecutionState::Done
            && !self
                .owned
                .durable_state_store
                .agent_task_terminal_recorded(task)?
            && self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, &task.agent_id)
                .is_none()
            && !self.owned.agent_task_resources_unsettled(task)?)
    }

    /// Publishes a finished task that has not published yet, with the answer from its own
    /// history, once it is ready. False while it is not (the end of the agent's turn or of the
    /// task's last wait publishes it), or when another path published it first.
    pub(super) async fn publish_finished_task(
        &self,
        task: &AgentTaskExecution,
        session: &crate::session::RuntimeSession,
    ) -> Result<bool, DaemonError> {
        if !self.finished_task_ready(task, session)? {
            return Ok(false);
        }
        let answer = self.finished_task_answer(task)?;
        self.publish_agent_task_completion(task, None, answer).await
    }

    /// The answer a finished task publishes, the same whoever publishes it first. A wait that
    /// receipt turns resolved takes the answer of the turn that handled its newest outcome, the
    /// turn whose end closed the wait, once that turn is done with nothing left running, as the
    /// end of that turn gives it: the first recorded answer is kept, so the publisher, running
    /// between the turn's prompt and its settlement, must not pick another. Any other task
    /// answers from its own history.
    fn finished_task_answer(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let store = &self.owned.durable_state_store;
        let outcome_turn = if resolved_by_receipts(task) {
            store.agent_task_outcome_turn(task)?
        } else {
            None
        };
        let receipt_turn = match outcome_turn {
            Some(prompt) => store
                .agent_turn_task(&task.room_id, &task.agent_id, &prompt)?
                .filter(|turn| turn.task_id != task.task_id && turn.state == ExecutionState::Done),
            None => None,
        };
        match receipt_turn {
            Some(turn) if !self.owned.agent_task_resources_unsettled(&turn)? => {
                self.owned.public_agent_task_answer(&turn)
            }
            _ => self.owned.public_agent_task_answer(task),
        }
    }

    /// Records a finished task's terminal outcome and tells its parent. Every path that reaches
    /// the task (its turn's end, a later turn's end, the publisher) records the outcome, which
    /// is idempotent; only the one that claims its publication tells the parent, so the parent
    /// or its blocking call hears of the task once. False when another path claimed it.
    pub(super) async fn publish_agent_task_completion(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
        public_answer: Option<serde_json::Value>,
    ) -> Result<bool, DaemonError> {
        let recovered = if failure.is_none() {
            self.owned.recover_background_answer_outcome(task)?
        } else {
            None
        };
        let failure = failure.or(recovered.as_ref());
        let outcome = self.owned.finished_task_outcome(task, failure);
        let success = matches!(
            outcome.kind,
            crate::provider::TurnOutcomeKind::Completed
                | crate::provider::TurnOutcomeKind::AnsweredInTurn
        );
        let source_answer = public_answer.clone().or_else(|| {
            outcome
                .answered_in_turn
                .is_some()
                .then(|| serde_json::json!({"outcome": outcome}))
        });
        let other_unfinished = self
            .owned
            .durable_state_store
            .agent_has_other_unfinished_task(&task.room_id, &task.agent_id, &task.task_id)?;
        if !other_unfinished {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::SourceOutcome {
                    now: crate::session::unix_epoch_ms(),
                    public_answer: source_answer.clone(),
                    room: task.room_id.clone(),
                    source: task.agent_id.clone(),
                    occurrence: format!("task-terminal-{}", task.task_id),
                    success,
                })?;
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                now: crate::session::unix_epoch_ms(),
                public_answer: source_answer.clone(),
                room: task.room_id.clone(),
                source: task.prompt_id.clone(),
                occurrence: format!("task-terminal-{}", task.task_id),
                success,
            })?;
        if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
            && task.task_id != task.prompt_id
        {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::SourceOutcome {
                    now: crate::session::unix_epoch_ms(),
                    public_answer: source_answer.clone(),
                    room: task.room_id.clone(),
                    source: task.task_id.clone(),
                    occurrence: format!("task-terminal-{}", task.task_id),
                    success,
                })?;
        }
        if !self
            .owned
            .durable_state_store
            .claim_agent_task_publication(task)?
        {
            return Ok(false);
        }
        // The parent hears of every ended task, whatever else the child still has open.
        if let Err(error) = self
            .announce_child_finished(task, failure, public_answer.as_ref())
            .await
        {
            tracing::warn!(%error, agent_id=%task.agent_id,
                "child_finished retained for the inbox sweep");
        }
        self.spawn_peer_agent_outcome_delivery();
        Ok(true)
    }
}

/// A publication that failed is read again after the next committed step.
fn finished_task_retained(task: Option<&str>, error: &DaemonError) {
    crate::logging::warn_with_fields(
        "runtime.agent_lifecycle",
        "a finished task's outcome is published after the next committed step",
        serde_json::json!({"task_id": task,
            "error": crate::secret_redaction::redact_secrets(&error.to_string())}),
    );
}

/// A task that finished because every source it waited on ended and each outcome was handled.
pub(super) fn resolved_by_receipts(task: &AgentTaskExecution) -> bool {
    task.goal.is_none()
        && task.reason == crate::durable_state::agent_lifecycle::RESOLVED_WAIT_REASON
}
