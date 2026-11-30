//! Publish a completed task whether it ended at a provider boundary or while handling a receipt.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, Operation};

impl KernelRuntimeState {
    /// Publishes a finished task that has not published yet, with the answer from its own
    /// history, once its agent is between turns and nothing the task started still runs. False
    /// while that is not so: the end of the agent's turn or of the task's last wait publishes it.
    pub(super) async fn publish_finished_task(
        &self,
        task: &AgentTaskExecution,
        session: &crate::session::RuntimeSession,
    ) -> Result<bool, DaemonError> {
        if task.state != ExecutionState::Done
            || self
                .owned
                .durable_state_store
                .agent_task_terminal_recorded(task)?
            || self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, &task.agent_id)
                .is_some()
            || self.owned.agent_task_resources_unsettled(task)?
        {
            return Ok(false);
        }
        let answer = self.owned.public_agent_task_answer(task)?;
        self.publish_agent_task_completion(task, None, answer)
            .await?;
        Ok(true)
    }

    pub(super) async fn publish_agent_task_completion(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
        public_answer: Option<serde_json::Value>,
    ) -> Result<(), DaemonError> {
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
        // The parent hears of every ended task, whatever else the child still has open.
        if let Err(error) = self
            .announce_child_finished(task, failure, public_answer.as_ref())
            .await
        {
            tracing::warn!(%error, agent_id=%task.agent_id,
                "child_finished retained for the inbox sweep");
        }
        self.spawn_peer_agent_outcome_delivery();
        Ok(())
    }
}
