// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Publish a completed task whether it ended at a provider boundary or while handling a receipt.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, ExecutionState, Operation, PublicationDelivery,
};

/// The work key of a finished task's publication, before its task id.
const PUBLISH_WORK: &str = "publish:";
/// The key of telling a finished task's parent, before its task id: held by the one path that
/// tells it, so a telling resumed from its claim never runs beside the telling it resumes.
const TELL_PARENT: &str = "tell-parent:";
/// The key of an active cancellation/failure settlement, before its task id: held from before
/// committing `Cancelled` until settlement finishes (arming usage-limit stops, moving decisions
/// up, retracting interactions, cancelling owned resources, and publishing with the real failure),
/// so the finished-task publisher never races ahead with an unsettled state.
const SETTLING_TASK: &str = "settling-task:";

impl KernelRuntimeState {
    /// Row 816: a finished task publishes the moment its last wait ends, not on a later sweep.
    /// Every committed lifecycle step can be that end, so after each one the tasks that wait on
    /// nothing the ledger holds publish. A task whose agent is in a turn publishes when that
    /// prompt clears, or when the turn's own settlement publishes every finished task of its
    /// agent: whichever comes first. A publication turned away while every place of the work runs
    /// is started again when a place frees up.
    pub async fn run_finished_task_publisher(&self) {
        loop {
            self.publish_due_finished_tasks();
            tokio::select! {
                () = self.owned.durable_state_store.agent_lifecycle_commit() => {}
                () = self.owned.prompt_state_owner.prompt_cleared() => {}
                () = self.task_work.child_place_freed() => {}
            }
        }
    }

    /// Starts the publication of every due task. Each runs as its own work: telling a parent
    /// can wait on that parent's provider, and one parent that does not answer must not hold the
    /// outcomes of other agents. Its own commit asks for the next read. A publication turned away
    /// earlier whose task is not ready now (published another way, or its agent is in a turn)
    /// gives up its turn, so it holds no place back from the tasks ready now.
    pub fn publish_due_finished_tasks(&self) {
        let due = match self.owned.durable_state_store.agent_finished_tasks_due() {
            Ok(due) => due,
            Err(error) => return finished_task_retained(None, &error),
        };
        // A claimed publication that has not reached the parent is told again, whatever its
        // task's state: a deadline's telling of the task it cancelled can be cut short. One that
        // another path tells right now (a blocking call keeps its worker's end until it returns)
        // takes no place: that path tells it, and a later pass finds it free if it did not (a
        // telling cut short wakes this publisher).
        let undelivered = match self
            .owned
            .durable_state_store
            .agent_undelivered_publications()
        {
            Ok(undelivered) => undelivered,
            Err(error) => return finished_task_retained(None, &error),
        };
        let mut ready = Vec::new();
        let mut resumed = Vec::new();
        for task in undelivered {
            if self.owned.session_store.get_session(&task.room_id).is_ok()
                && !self
                    .task_work
                    .is_held(&format!("{TELL_PARENT}{}", task.task_id))
            {
                resumed.push((format!("{PUBLISH_WORK}{}", task.task_id), task));
            }
        }
        for task in due {
            // A task of a deleted Room has nobody left to publish to.
            let now_ready = match self.owned.session_store.get_session(&task.room_id) {
                Ok(session) => self.finished_task_ready(&task, &session),
                Err(_) => Ok(false),
            };
            match now_ready {
                Ok(true) => ready.push((format!("{PUBLISH_WORK}{}", task.task_id), task)),
                Ok(false) => {}
                Err(error) => finished_task_retained(Some(&task.task_id), &error),
            }
        }
        self.task_work.forget_waiting_children_except(
            PUBLISH_WORK,
            &ready
                .iter()
                .chain(&resumed)
                .map(|(key, _)| key.clone())
                .collect(),
        );
        for (key, task) in resumed {
            self.spawn_child_task_work(key, move |state| async move {
                state.resume_task_publication(&task).await
            });
        }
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

    /// Whether a finished or cancelled task can publish now: not yet published, not still in its
    /// cancellation/failure settlement, nothing the task started still running, and (for Done
    /// tasks) neither its own prompt nor the turn answering for its wait is still active. An
    /// unrelated later prompt of the same agent does not hold the finished task back (row 777).
    fn finished_task_ready(
        &self,
        task: &AgentTaskExecution,
        session: &crate::session::RuntimeSession,
    ) -> Result<bool, DaemonError> {
        let eligible_state = matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled);
        let own_turn_finished_if_done = if task.state != ExecutionState::Done {
            true
        } else {
            match self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, &task.agent_id)
            {
                None => true,
                Some(active) => {
                    let active_id = active.id();
                    active_id != task.prompt_id
                        && self
                            .owned
                            .durable_state_store
                            .agent_task_outcome_turn(task)?
                            .as_deref()
                            != Some(active_id)
                }
            }
        };
        Ok(eligible_state
            && !self.task_is_settling(&task.task_id)
            && !self
                .owned
                .durable_state_store
                .agent_task_terminal_recorded(task)?
            && own_turn_finished_if_done
            && !self.owned.agent_task_resources_unsettled(task)?)
    }

    /// Holds the finished-task publisher off `task_id` while its settlement runs. When dropped,
    /// wakes the publisher so any task left unpublished after settlement is picked up promptly.
    pub fn hold_task_settlement(&self, task_id: &str) -> Option<TaskSettlementGuard> {
        let hold = self.task_work.hold(&format!("{SETTLING_TASK}{task_id}"))?;
        Some(TaskSettlementGuard {
            hold: Some(hold),
            store: self.owned.durable_state_store.clone(),
        })
    }

    fn task_is_settling(&self, task_id: &str) -> bool {
        self.task_work.is_held(&format!("{SETTLING_TASK}{task_id}"))
    }

    /// Publishes the finished tasks of `task`'s agent other than `task` that are ready now.
    pub async fn publish_other_finished_tasks(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        let Ok(session) = self.owned.session_store.get_session(&task.room_id) else {
            return Ok(());
        };
        for retained in self
            .owned
            .durable_state_store
            .agent_unpublished_done_tasks(&task.room_id, &task.agent_id)?
        {
            if retained.task_id != task.task_id {
                self.publish_finished_task(&retained, &session).await?;
            }
        }
        Ok(())
    }

    /// Publishes a finished task that has not published yet, with the answer from its own
    /// history, once it is ready. False while it is not (the end of the agent's turn or of the
    /// task's last wait publishes it), or when another path published it first. A task that only
    /// left work running tells its parent now and publishes when that work ends.
    pub async fn publish_finished_task(
        &self,
        task: &AgentTaskExecution,
        session: &crate::session::RuntimeSession,
    ) -> Result<bool, DaemonError> {
        if !self.finished_task_ready(task, session)? {
            let store = &self.owned.durable_state_store;
            if self.task_is_settling(&task.task_id)
                || store.agent_task_terminal_recorded(task)?
                || store.agent_task_publication_claimed(task)?
                || !self.owned.finished_task_left_work(task)?
            {
                return Ok(false);
            }
            let answer = self.finished_task_answer(task)?;
            return self.tell_parent_of_finish(task, None, answer).await;
        }
        let answer = self.finished_task_answer(task)?;
        self.publish_agent_task_completion(task, None, answer).await
    }

    /// Whether the sweep may settle a delegation from the end of `child`. The record of that end
    /// is what keeps a task from publishing twice, so it is made only with the telling: a sweep
    /// that recorded it first, while the child's agent was in a later turn, left the parent
    /// without a word. A child that cannot publish yet is read again by a later sweep. One with
    /// work still running is judged by the caller, one of a deleted Room has no other record.
    pub async fn child_end_published(
        &self,
        child: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        let store = &self.owned.durable_state_store;
        if store.agent_task_terminal_recorded(child)?
            || self.owned.agent_task_resources_unsettled(child)?
        {
            return Ok(true);
        }
        let Ok(session) = self.owned.session_store.get_session(&child.room_id) else {
            return Ok(true);
        };
        Box::pin(self.publish_finished_task(child, &session)).await?;
        store.agent_task_terminal_recorded(child)
    }

    fn note_continued_after_message_on_success(
        &self,
        task: &AgentTaskExecution,
        success: bool,
    ) -> Result<(), DaemonError> {
        if let Some(run) = task.provider_run_id.as_deref().filter(|_| success) {
            self.owned
                .durable_state_store
                .continued_after_message(run, |arrived| {
                    let entries = self
                        .owned
                        .operational_history_store
                        .load_prompt_turn_history_entries(
                            &task.room_id,
                            &task.agent_id,
                            &task.prompt_id,
                        )?;
                    Ok(super::agent_task_projection::worked_after_message(
                        &entries,
                        &task.prompt_id,
                        run,
                        arrived,
                    ))
                })?;
        }
        Ok(())
    }

    /// Row 777: tells the parent that `task` is finished while work its turn left running goes
    /// on. The task's sources are recorded when that work ends (`publish_agent_task_completion`),
    /// and that receipt reaches the parent already handled.
    pub async fn tell_parent_of_finish(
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
        let (success, answer) = self.task_source_answer(task, failure, public_answer.as_ref());
        self.note_continued_after_message_on_success(task, success)?;
        self.report_peer_end(task, success, answer, success)?;
        self.publish_to_parent_once(task, failure, public_answer.as_ref(), None)
            .await
    }

    fn task_source_answer(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
    ) -> (bool, Option<serde_json::Value>) {
        let outcome = self.owned.finished_task_outcome(task, failure);
        let success = matches!(
            outcome.kind,
            crate::provider::TurnOutcomeKind::Completed
                | crate::provider::TurnOutcomeKind::AnsweredInTurn
        );
        let source_answer = public_answer.cloned().or_else(|| {
            outcome
                .answered_in_turn
                .is_some()
                .then(|| serde_json::json!({"outcome": outcome}))
        });
        (success, source_answer)
    }

    /// A turn can end while the agent still has work. Only followers hear it then.
    pub(super) fn report_peer_turn_end(
        &self,
        task: &AgentTaskExecution,
        success: bool,
        public_answer: Option<serde_json::Value>,
    ) -> Result<(), DaemonError> {
        self.note_continued_after_message_on_success(task, success)?;
        self.report_peer_end(task, success, public_answer, false)
    }

    fn report_peer_end(
        &self,
        task: &AgentTaskExecution,
        success: bool,
        public_answer: Option<serde_json::Value>,
        progress: bool,
    ) -> Result<(), DaemonError> {
        // The successful turn that left work running is progress. Its id
        // must not consume the task's eventual result on either kernel.
        let occurrence = if !progress
            && matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
        {
            format!("task-terminal-{}", task.task_id)
        } else {
            format!("task-terminal-turn-{}", task.prompt_id)
        };
        let parent = if task.state == ExecutionState::Waiting && success {
            let agents = &self.owned.agent_store;
            agents
                .get_agent(&task.agent_id)
                .ok()
                .filter(|child| !child.answers_visitor())
                .and_then(|child| {
                    let parent = agents.get_agent(child.parent_agent_id()?).ok()?;
                    (!parent.archived()).then(|| {
                        crate::durable_state::agent_lifecycle::WaitingChild {
                            room: parent.session_id().into(),
                            agent: parent.id().into(),
                            task: task.task_id.clone(),
                            alias: child.alias().unwrap_or(child.id()).to_owned(),
                        }
                    })
                })
        } else {
            None
        };
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::PeerTurnEnded {
                parent,
                now: crate::session::unix_epoch_ms(),
                public_answer,
                room: task.room_id.clone(),
                agent: task.agent_id.clone(),
                occurrence,
                success,
            })?;
        self.spawn_peer_agent_outcome_delivery();
        Ok(())
    }

    /// The answer a finished task publishes, the same whoever publishes it first. A wait that
    /// receipt turns resolved takes the answer of the turn that handled its newest outcome, the
    /// turn whose end closed the wait, once that turn is over (work it left running may go on), as
    /// the end of that turn gives it: the first recorded answer is kept, so the publisher, running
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
            Some(turn)
                if !self.owned.agent_task_resources_unsettled(&turn)?
                    || self.owned.finished_task_left_work(&turn)? =>
            {
                self.owned.public_agent_task_answer(&turn)
            }
            _ => self.owned.public_agent_task_answer(task),
        }
    }

    /// Records a finished task's terminal outcome and tells its parent. Every path that reaches
    /// the task (its turn's end, a later turn's end, the publisher) records the outcome, which
    /// is idempotent; only the one that claims its publication tells the parent, so the parent
    /// or its blocking call hears of the task once. False when another path claimed it.
    pub async fn publish_agent_task_completion(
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
        let (success, source_answer) =
            self.task_source_answer(task, failure, public_answer.as_ref());
        self.note_continued_after_message_on_success(task, success)?;
        let other_unfinished = self
            .owned
            .durable_state_store
            .agent_has_other_unfinished_task(&task.room_id, &task.agent_id, &task.task_id)?;
        let outcome_of = |source: &str| Operation::SourceOutcome {
            now: crate::session::unix_epoch_ms(),
            public_answer: source_answer.clone(),
            room: task.room_id.clone(),
            source: source.to_owned(),
            occurrence: format!("task-terminal-{}", task.task_id),
            success,
        };
        let mut sources = Vec::new();
        if !other_unfinished {
            sources.push(task.agent_id.as_str());
        } else {
            self.report_peer_turn_end(task, success, source_answer.clone())?;
        }
        sources.push(task.prompt_id.as_str());
        if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
            && task.task_id != task.prompt_id
        {
            sources.push(task.task_id.as_str());
        }
        // The task's own outcome is recorded with its publication claim.
        let terminal = sources
            .pop_if(|source| *source == task.task_id)
            .map(outcome_of);
        for source in sources {
            self.owned
                .durable_state_store
                .agent_lifecycle(outcome_of(source))?;
        }
        // Clear any prior sweep ask backoff before announcing so callers observing child_finished
        // also observe the settled task state without a post-commit race.
        self.owned.agent_wakes.task_settled(&task.task_id);
        let told_while_work_ran = self
            .owned
            .durable_state_store
            .agent_task_publication_told(task)?;
        // The parent hears of every ended task, whatever else the child still has open.
        let told = self
            .publish_to_parent_once(task, failure, public_answer.as_ref(), terminal)
            .await?;
        // Whoever tells the parent right now settles its Room afterwards, a blocking call with its
        // receipt.
        if !told && told_while_work_ran {
            self.settle_in_parent_room(task, public_answer.as_ref())?;
        }
        self.spawn_peer_agent_outcome_delivery();
        Ok(told)
    }

    /// Tells the parent of a finished task once, whichever path asks first: false when the
    /// parent was told already or another path tells it right now. The claim, committed with the
    /// task's own terminal outcome (`terminal`), keeps what it tells until the parent was told,
    /// so a telling that fails or is cut short (a deadline's cleanup runs under a time limit)
    /// is told again by the finished-task publisher.
    pub async fn publish_to_parent_once(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
        public_answer: Option<&serde_json::Value>,
        terminal: Option<Operation>,
    ) -> Result<bool, DaemonError> {
        // Taken before the claim commits: the publisher that commit wakes finds it in hand.
        let telling = self.hold_telling(task);
        let delivery = PublicationDelivery {
            failure: failure.cloned(),
            public_answer: public_answer.cloned(),
        };
        // Committed by every path, as it records the task's outcome; the first claim stays.
        self.owned
            .durable_state_store
            .claim_agent_task_publication(task, &delivery, terminal)?;
        let Some(telling) = telling else {
            return Ok(false);
        };
        match self.tell_claimed(task, telling).await {
            Ok(told) => Ok(told),
            Err(error) => {
                tracing::warn!(%error, agent_id=%task.agent_id,
                    "child_finished not told yet; the finished-task publisher tells it again");
                Ok(true)
            }
        }
    }

    /// Tells the parent of a task whose claimed publication has not reached it, with what the
    /// claim kept. Nothing while another path tells it: that path ends telling it, or lets go of
    /// the telling and a later pass of the publisher resumes it.
    async fn resume_task_publication(&self, task: &AgentTaskExecution) -> Result<(), DaemonError> {
        let Some(telling) = self.hold_telling(task) else {
            return Ok(());
        };
        self.tell_claimed(task, telling).await.map(drop)
    }

    /// Whether a path asked to tell the parent of `task`, or found it told, while another path
    /// told it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn telling_refused_for_test(&self, task: &AgentTaskExecution) -> bool {
        self.task_work
            .hold_refused(&format!("{TELL_PARENT}{}", task.task_id))
    }

    /// The hold on telling the parent of `task`; none while another path tells it.
    fn hold_telling(&self, task: &AgentTaskExecution) -> Option<Telling> {
        let hold = self
            .task_work
            .hold(&format!("{TELL_PARENT}{}", task.task_id))?;
        Some(self.telling_under(Arc::new(hold)))
    }

    fn telling_under(&self, hold: Arc<super::task_work_flight::TaskWorkClaim>) -> Telling {
        Telling {
            hold: Some(hold),
            store: self.owned.durable_state_store.clone(),
            ended: false,
        }
    }

    /// A worker's end a blocking call took under the hold on telling its parent and never
    /// returned: the call's hold tells the claim, which the call left pending, to the inbox.
    pub async fn tell_returned_worker_end(
        &self,
        task: &AgentTaskExecution,
        hold: Arc<super::task_work_flight::TaskWorkClaim>,
    ) -> Result<bool, DaemonError> {
        self.tell_claimed(task, self.telling_under(hold)).await
    }

    /// Under the hold on telling the task's parent, tells it what the claim still has to tell,
    /// read again under the hold: false when the parent was told already.
    async fn tell_claimed(
        &self,
        task: &AgentTaskExecution,
        mut telling: Telling,
    ) -> Result<bool, DaemonError> {
        let hold = telling.hold.clone();
        let told = async {
            let (Some(hold), Some(delivery)) = (
                hold,
                self.owned
                    .durable_state_store
                    .agent_task_publication_pending(task)?,
            ) else {
                return Ok(false);
            };
            self.announce_claimed_child_finished(task, &delivery, &hold)
                .await?;
            Ok::<_, DaemonError>(true)
        }
        .await;
        telling.ended = true;
        told
    }
}

/// The hold on telling one task's parent. Let go of before its telling ended (its caller was
/// cut short, as a deadline's cleanup is by its time limit), it wakes the finished-task
/// publisher, which tells the claim again without waiting for another committed step.
struct Telling {
    /// Shared with a blocking call that took the end, which keeps it until its receipt.
    hold: Option<Arc<super::task_work_flight::TaskWorkClaim>>,
    store: crate::durable_state::DurableKernelStateStore,
    ended: bool,
}

impl Drop for Telling {
    fn drop(&mut self) {
        // Let go of first, so the publisher's resume finds the telling free.
        drop(self.hold.take());
        if !self.ended {
            self.store.reread_finished_tasks();
        }
    }
}

/// Keeps the finished-task publisher from racing a task's in-flight cancellation/failure
/// settlement. Dropping the guard releases the hold and wakes the publisher.
pub struct TaskSettlementGuard {
    hold: Option<super::task_work_flight::TaskWorkClaim>,
    store: crate::durable_state::DurableKernelStateStore,
}

impl Drop for TaskSettlementGuard {
    fn drop(&mut self) {
        drop(self.hold.take());
        self.store.reread_finished_tasks();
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
pub fn resolved_by_receipts(task: &AgentTaskExecution) -> bool {
    task.goal.is_none()
        && task.reason == crate::durable_state::agent_lifecycle::RESOLVED_WAIT_REASON
}
