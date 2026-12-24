//! MP-08 / MP-09 / MP-10 / MP-11: a sub-agent whose turn ended while a `run_in_background` call
//! still runs has not finished: the provider will wake it with a notification turn when the call
//! ends. Its one task stays Working through that turn, so its parent hears of one finish that
//! carries the notification's text.
use super::*;
use crate::app::BackgroundCalls;
use crate::durable_state::agent_lifecycle::{AgentObligation, AgentTaskExecution, ExecutionState};

/// How long the notification turn has to start after the last background call ended.
const NOTIFICATION_GRACE_MS: u64 = 60_000;
/// What a parent reads when the child was released with a call still running.
pub(super) const STILL_RUNNING_NOTE: &str =
    "A background command was still running when this agent was released; its result is not part of this answer.";

/// Work the child still owes that a held call cannot wait for. An outcome the agent was already
/// told of and has not acknowledged (`settling`: a timer that ran out, a finished job) is not
/// work: a wake turn that starts a call and ends without acknowledging it must still be held.
fn blocks_a_hold(obligation: &AgentObligation) -> bool {
    obligation.requires_resolution() && obligation.status != "settling"
}

#[derive(Clone)]
pub(super) struct HeldTask {
    room: String,
    agent: String,
    run: String,
    pub(super) prompt: String,
    /// The provider's notification turn has produced output: it is executing, not waiting.
    notification_started: bool,
}

/// The tasks held for background calls, by task id. A restart drops them: the run's calls end
/// with it, and the ledger sweep settles the task like any answered turn.
#[derive(Clone, Default)]
pub(super) struct BackgroundHolds(Arc<std::sync::Mutex<BTreeMap<String, HeldTask>>>);

impl BackgroundHolds {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, HeldTask>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn hold(&self, task: &AgentTaskExecution, run: &str) {
        self.lock()
            .entry(task.task_id.clone())
            .or_insert_with(|| HeldTask {
                room: task.room_id.clone(),
                agent: task.agent_id.clone(),
                run: run.into(),
                prompt: task.prompt_id.clone(),
                notification_started: false,
            });
    }
    pub(super) fn get(&self, task_id: &str) -> Option<HeldTask> {
        self.lock().get(task_id).cloned()
    }
    pub(super) fn note_output_of_run(&self, run: &str, active_prompt: Option<&str>) {
        // A different task's reply is not the held job's completion notification.
        for held in self.lock().values_mut().filter(|held| {
            held.run == run && active_prompt.is_none_or(|prompt| prompt == held.prompt)
        }) {
            held.notification_started = true;
        }
    }
    pub(super) fn release(&self, task_id: &str) {
        self.lock().remove(task_id);
    }
    /// These runs still own work after their prompted turn ended.
    pub(super) fn provider_run_ids_for_session(&self, room: &str) -> BTreeSet<String> {
        self.lock()
            .values()
            .filter(|held| held.room == room)
            .map(|held| held.run.clone())
            .collect()
    }

    pub(super) fn holds_run(&self, run: &str) -> bool {
        self.lock().values().any(|held| held.run == run)
    }

    /// The projected worker run that holds a task of a leased `agent`, if one does.
    pub(super) fn leased_run_of_agent(&self, room: &str, agent: &str) -> Option<String> {
        self.lock()
            .values()
            .find(|held| {
                held.room == room && held.agent == agent && held.run.starts_with("leased:")
            })
            .map(|held| held.run.clone())
    }

    pub(super) fn of_run(&self, room: &str, agent: &str, run: &str) -> Vec<(String, HeldTask)> {
        self.lock()
            .iter()
            .filter(|(_, held)| held.room == room && held.agent == agent && held.run == run)
            .map(|(task_id, held)| (task_id.clone(), held.clone()))
            .collect()
    }
}

impl KernelRuntimeOwnedState {
    /// A run held for background calls produced output: a turn is executing on it.
    pub(super) fn note_output_of_held_run(
        &self,
        run: &str,
        active_prompt: Option<&str>,
        chunks: &[crate::provider::ProviderPromptChunk],
    ) {
        if chunks
            .iter()
            .any(|chunk| crate::app::is_work_of_a_turn(&chunk.kind, &chunk.bytes))
        {
            self.background_holds.note_output_of_run(run, active_prompt);
        }
    }

    fn background_calls_of_prompt(
        &self,
        room: &str,
        run: &str,
        prompt: &str,
    ) -> Result<BackgroundCalls, DaemonError> {
        Ok(crate::app::background_calls(
            self.provider_calls_of_prompt(room, run, prompt)?,
        ))
    }

    /// The rows of the provider's own calls in `prompt`'s turn. Row 1899: the kernel's row of an
    /// earlier task's wait can be filed there too, and is no command this turn left running.
    pub(super) fn provider_calls_of_prompt(
        &self,
        room: &str,
        run: &str,
        prompt: &str,
    ) -> Result<Vec<crate::history::SessionHistoryEntry>, DaemonError> {
        let mut entries = self
            .operational_history_store
            .load_provider_tool_entries_for_prompt(room, run, prompt)?;
        entries.retain(|entry| !super::agent_wait_rows::is_wait_row(entry));
        Ok(entries)
    }

    /// A child's plain turn ends while a background call runs: its task stays Working, so the
    /// parent is told once, after the notification turn. Only a child waits this way, and only
    /// while the call can end. An explicit deadline or cancellation stops the child; elapsed
    /// time alone is not a successful result of running work.
    pub(super) fn holds_task_for_background_calls(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
    ) -> Result<bool, DaemonError> {
        let Some(task) = self
            .durable_state_store
            .agent_turn_task(room, agent, prompt)?
        else {
            return Ok(false);
        };
        if self.background_answer_target(&task)?.is_some() {
            self.background_holds.release(&task.task_id);
            return Ok(false);
        }
        let plain = task.state == ExecutionState::Working
            && task.goal.is_none()
            && task.wait.is_none()
            && task.pending_prompt_id.is_none()
            && !task.obligations.iter().any(blocks_a_hold);
        if !plain
            || !self
                .agent_store
                .get_agent(agent)
                .is_ok_and(|agent| agent.parent_agent_id().is_some())
            || self.background_calls_of_prompt(room, run, prompt)? != BackgroundCalls::Running
        {
            self.background_holds.release(&task.task_id);
            return Ok(false);
        }
        self.background_holds.hold(&task, run);
        // The provider turn ended even though its task did not: a request it read settles now,
        // not after the call and the notification turn.
        self.durable_state_store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::EndHeldTurn {
                task: task.task_id.clone(),
                prompt: prompt.into(),
            },
        )?;
        Ok(true)
    }

    /// Whether the sweep settles a held task now. Without a call still running, the
    /// notification turn has `NOTIFICATION_GRACE_MS` to start; once it executes it is held until
    /// it completes. Running work keeps its task until it ends or is explicitly stopped.
    pub(super) fn held_task_due(
        &self,
        task: &AgentTaskExecution,
        now: u64,
    ) -> Result<bool, DaemonError> {
        let Some(held) = self.background_holds.get(&task.task_id) else {
            return Ok(false);
        };
        if self.background_answer_target(task)?.is_some() {
            return Ok(true);
        }
        if self.held_turn_answered_elsewhere(task)? {
            return Ok(false);
        }
        // Its notification turn runs, waiting for adoption behind another prompt: the turn's end
        // releases it, after the output that answers it is in history.
        if self.prompt_state_owner.provider_turn_pending_for_held(
            &held.room,
            &held.agent,
            &held.run,
            &held.prompt,
        ) && self
            .provider_store
            .get_run(&held.run)
            .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
        {
            return Ok(false);
        }
        Ok(
            match self.background_calls_of_prompt(&held.room, &held.run, &held.prompt)? {
                BackgroundCalls::None => true,
                BackgroundCalls::Running => false,
                BackgroundCalls::Ended { last_ended_at_ms } => {
                    !held.notification_started
                        && now.saturating_sub(last_ended_at_ms) >= NOTIFICATION_GRACE_MS
                }
            },
        )
    }

    /// The prompt of the held task a notification turn on `run` reports for: the one that
    /// launched a call whose end `ended_now` (the batch that starts the turn) reports, else one
    /// whose calls have ended, else the first one held.
    pub(super) fn held_prompt_for_notification_turn(
        &self,
        room: &str,
        agent: &str,
        run: &str,
        ended_now: &BTreeSet<String>,
    ) -> Result<Option<String>, DaemonError> {
        let held = self.background_holds.of_run(room, agent, run);
        if !ended_now.is_empty() {
            for (_, task) in &held {
                let launched = self
                    .operational_history_store
                    .load_provider_tool_entries_for_prompt(room, run, &task.prompt)?;
                if launched.iter().any(|entry| {
                    entry
                        .merge_key
                        .as_ref()
                        .is_some_and(|id| ended_now.contains(id))
                }) {
                    return Ok(Some(task.prompt.clone()));
                }
            }
        }
        for (_, task) in &held {
            if self.background_calls_of_prompt(room, run, &task.prompt)? != BackgroundCalls::Running
            {
                return Ok(Some(task.prompt.clone()));
            }
        }
        Ok(held.into_iter().next().map(|(_, task)| task.prompt))
    }

    /// Whether another turn took in the end of a call of the held `task` and still runs. Once that
    /// turn ended, the held task is over too, even if the other task goes on waiting for more or is
    /// itself held for a command of its own.
    pub(super) fn held_turn_answered_elsewhere(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        let Some(answer) = self.durable_state_store.answer_turn(&task.task_id)? else {
            return Ok(false);
        };
        Ok(self.is_held_for_background_calls(&task.task_id)
            && self
                .durable_state_store
                .agent_task(&answer.turn.task_id)?
                .is_some_and(|target| {
                    target.state == ExecutionState::Working
                        && target.prompt_id == answer.turn.prompt_id
                        && !self.is_held_for_background_calls(&target.task_id)
                }))
    }

    /// The held `task` and why it failed, when the provider's program ended before the follow-up
    /// turn: the command went with it and nobody reported its result. A leased run ends on its
    /// worker, which says so itself.
    pub(super) fn held_task_of_ended_run(
        &self,
        task: &AgentTaskExecution,
    ) -> Option<(HeldTask, crate::provider::TurnOutcome)> {
        let held = self
            .background_holds
            .get(&task.task_id)
            .filter(|held| !held.run.starts_with("leased:"))?;
        let run = self.provider_store.get_run(&held.run).ok();
        if run
            .as_ref()
            .is_some_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
        {
            return None;
        }
        let mut reason = "The agent's program ended before it reported on the background command \
                          this turn left running, so its result is not known."
            .to_owned();
        if let Some(diagnostic) = run.as_ref().and_then(|run| run.terminal_diagnostic()) {
            reason = format!("{reason} {diagnostic}");
        }
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::ProviderCrashed,
            false,
            &reason,
        );
        Some((held, outcome))
    }

    /// Settles a held task whose turn ended without a text of its own.
    pub(super) fn settle_silent_held_turn(
        &self,
        task: &AgentTaskExecution,
        source: &crate::session::PromptQueueItem,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        let Some(run) = task.provider_run_id.as_deref().filter(|_| {
            task.state == ExecutionState::Working
                && self.is_held_for_background_calls(&task.task_id)
        }) else {
            return Ok(None);
        };
        let answer_run =
            super::agent_task_projection::task_answer_history_run(Some(run)).unwrap_or(run);
        Ok(self
            .settle_agent_task_answered_by(
                &task.room_id,
                &task.agent_id,
                source,
                run,
                answer_run,
                false,
            )?
            .filter(|(settled, _)| settled.revision != task.revision))
    }

    pub(super) fn is_held_for_background_calls(&self, task_id: &str) -> bool {
        self.background_holds.get(task_id).is_some()
    }

    /// The tasks of `agent` held on `run` whose background calls have all ended: the turn
    /// that just completed was the provider's notification.
    pub(super) fn held_tasks_after_notification(
        &self,
        room: &str,
        agent: &str,
        run: &str,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        let mut tasks = Vec::new();
        for (task_id, held) in self.background_holds.of_run(room, agent, run) {
            if self.background_calls_of_prompt(room, run, &held.prompt)? == BackgroundCalls::Running
            {
                continue;
            }
            if let Some(task) = self.durable_state_store.agent_task(&task_id)? {
                tasks.push(task);
            }
        }
        Ok(tasks)
    }

    /// The answer of a task that is stopped or released while its run still has a background
    /// call running, so the parent does not take the call's absence for a result.
    pub(super) fn answer_with_running_background_note(
        &self,
        task: &AgentTaskExecution,
        answer: Option<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let Some(run) = task.provider_run_id.as_deref() else {
            return Ok(answer);
        };
        if self.background_calls_of_prompt(&task.room_id, run, &task.prompt_id)?
            != BackgroundCalls::Running
        {
            return Ok(answer);
        }
        let mut answer = answer.unwrap_or_else(|| {
            serde_json::json!({"agent_id":task.agent_id,"task_id":task.task_id,"prompt_id":task.prompt_id,"excerpt":""})
        });
        if let Some(excerpt) = answer.get_mut("excerpt") {
            let text = excerpt.as_str().unwrap_or_default().trim_end();
            *excerpt = if text.is_empty() {
                STILL_RUNNING_NOTE.into()
            } else {
                format!("{text}\n\n{STILL_RUNNING_NOTE}").into()
            };
        }
        Ok(Some(answer))
    }
}

impl KernelRuntimeState {
    /// Ends the held task `task_id` failed with `outcome`, and tells its parent.
    pub(super) async fn fail_held_task(
        &self,
        task_id: &str,
        held: HeldTask,
        outcome: &crate::provider::TurnOutcome,
    ) -> Result<(), DaemonError> {
        self.owned.background_holds.release(task_id);
        let still_working = self
            .owned
            .durable_state_store
            .agent_task(task_id)?
            .is_some_and(|task| task.state == ExecutionState::Working);
        if !still_working {
            return Ok(());
        }
        let prompt = crate::session::PromptQueueItem::new(
            held.prompt,
            "kernel-supervisor",
            &held.agent,
            "",
            crate::session::PromptStatus::Completed,
        );
        let settlement = self.owned.end_failed_agent_task(
            &held.room,
            &held.agent,
            &prompt,
            &held.run,
            outcome,
        )?;
        Box::pin(self.finish_failed_agent_task_settlement(settlement, &prompt, Some(outcome))).await
    }
}
