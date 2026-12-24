//! MP-08 / MP-09 / MP-10 / MP-11 A02: exact task cancellation via normal runtime paths.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, ExecutionState, Operation, Outcome,
};
#[cfg(test)]
thread_local! {
    /// Runs once on a Stop's thread after it found the agent's work parked, before it cancels it.
    pub(super) static AFTER_PARKED_STOP_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    /// Runs once on the delegate cascade thread after reading the child task, before cancelling it.
    pub(super) static AFTER_DELEGATE_CASCADE_TASK_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}
/// A queued prompt the kernel wrote itself to go on with work that already ran (a reload's
/// continuation, a resume, a goal's next step). An agent's or a person's message is none.
fn continues_started_work(prompt: &str) -> bool {
    crate::session::is_internal_prompt_echo_id(prompt)
        && !crate::session::is_agent_inbox_prompt_id(prompt)
}

impl KernelRuntimeOwnedState {
    /// Commits `cancellation`, which ends a task of `room`'s `agent`, under the prompt-owner
    /// lock queued activation decides in: the task's queued turn either started first, and is
    /// then the task's active turn for the canceller to end, or readiness reads the task
    /// Cancelled and leaves the turn queued for the canceller to remove.
    pub(super) fn commit_task_cancellation(
        &self,
        room: &str,
        agent: &str,
        cancellation: Operation,
    ) -> Result<Outcome, DaemonError> {
        let session = self.session_store.get_session(room)?;
        self.prompt_state_owner
            .with_active_prompt(&session, agent, |_| {
                self.durable_state_store.agent_lifecycle(cancellation)
            })
    }

    /// A01-S01: removed queued prompts never reached a provider. A wake or
    /// message one carried goes back to the inbox as a refused attempt: a
    /// terminal task then expires it and a live receiver gets it later, so it
    /// never strands as an unconfirmed delivery that asks the owner.
    pub(super) fn release_unsent_agent_events(
        &self,
        room: &str,
        prompts: &[crate::session::PromptQueueItem],
    ) {
        for prompt in prompts {
            let agent = prompt.target_agent_id();
            let event = match self.durable_state_store.agent_event_for_prompt(
                room,
                agent,
                prompt.id(),
            ) {
                Ok(Some(event)) if event.state == "submitting" => event,
                Ok(_) => continue,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.agent_task",
                        "unsent agent event lookup failed",
                        serde_json::json!({"session_id": room, "agent_id": agent, "prompt_id": prompt.id(), "error": error.to_string()}),
                    );
                    continue;
                }
            };
            if let Err(error) = self
                .durable_state_store
                .agent_lifecycle(Operation::Receipt {
                    room: room.into(),
                    agent: agent.into(),
                    sequence: event.sequence,
                    state: "rejected".into(),
                    now: crate::session::unix_epoch_ms(),
                })
            {
                crate::logging::warn_with_fields(
                    "daemon.agent_task",
                    "unsent agent event release failed",
                    serde_json::json!({"session_id": room, "agent_id": agent, "sequence": event.sequence, "error": error.to_string()}),
                );
            }
        }
    }
    /// MP-08 / MP-09 / MP-10 / MP-11 A10/G03: the worker has settled this
    /// exact prompt; cancel its home task before promoting a queued successor.
    pub(super) fn cancel_settled_remote_prompt_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<(), DaemonError> {
        let owner = self
            .session_store
            .get_session(room)?
            .owner_user_id()
            .to_string();
        // The worker's word that a stop settled is no new Stop: a task already stopped on purpose
        // keeps that stop as recorded, a handover a pending move will finish included.
        if let Some(task) = self
            .remote_prompt_task(room, agent, prompt)?
            .filter(|task| !task.cancelled_on_purpose())
        {
            let initiator = task.recorded_cancel_initiator();
            self.durable_state_store
                .agent_lifecycle(initiator.cancel_task(task.task_id, owner, task.revision))?;
        }
        Ok(())
    }

    /// The task a leased prompt runs or continues.
    pub(super) fn remote_prompt_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        if !self.config_projection.snapshot().room_agent_tools {
            return Ok(None);
        }
        Ok(self
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?
            .into_iter()
            .find(|task| {
                task.prompt_id == prompt || task.pending_prompt_id.as_deref() == Some(prompt)
            }))
    }

    /// Read current resource state: task cancellation is intent, not physical
    /// settlement. A matched process can outlive its satisfied obligation.
    pub(super) fn agent_task_resources_unsettled(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        let current = self
            .durable_state_store
            .agent_task(&task.task_id)?
            .filter(|current| current.room_id == task.room_id && current.agent_id == task.agent_id)
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error("task resource authority unavailable")
            })?;
        let session = self.session_store.get_session(&task.room_id)?;
        // Row 1216: a person's open card is not work of the task; cancelling leaves it open.
        Ok(current
            .obligations
            .iter()
            .any(|o| o.status == "open" && !o.is_person_card())
            || self
                .durable_state_store
                .agent_wakes(Some(&task.room_id), Some(&task.agent_id))?
                .iter()
                .any(|w| {
                    w.task_id == task.task_id
                        && !is_person_card_wake(w)
                        && matches!(
                            w.state.as_str(),
                            "starting" | "running" | "cancelling" | "scheduled"
                        )
                })
            || self.agent_task_has_prompt(&session, &current))
    }

    /// Whether a turn of `task` runs or waits in its agent's queue.
    fn agent_task_has_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        task: &AgentTaskExecution,
    ) -> bool {
        let of_task = |prompt: &crate::session::PromptQueueItem| {
            prompt.id() == task.prompt_id || task.pending_prompt_id.as_deref() == Some(prompt.id())
        };
        self.prompt_state_owner
            .active_prompt_for_agent(session, &task.agent_id)
            .is_some_and(|prompt| of_task(&prompt))
            || session
                .queued_prompts_for_agent(&task.agent_id)
                .is_some_and(|queue| queue.iter().any(of_task))
    }

    /// What a finished turn left running, by the names its agent gave it, for the parent to read.
    pub(super) fn work_left_running(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Vec<String>, DaemonError> {
        if !self.finished_task_left_work(task)? {
            return Ok(Vec::new());
        }
        self.names_of_running_work(task, &task.task_id, |_| true)
    }

    /// The names of the work `holder`, a task of `task`'s agent, still has running, where `of`
    /// takes the obligation's id.
    fn names_of_running_work(
        &self,
        task: &AgentTaskExecution,
        holder: &str,
        of: impl Fn(&str) -> bool,
    ) -> Result<Vec<String>, DaemonError> {
        const NAMED: usize = 8;
        let wakes = self
            .durable_state_store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))?;
        Ok(self
            .durable_state_store
            .agent_task(holder)?
            .into_iter()
            .flat_map(|current| current.obligations)
            .filter(|o| o.status == "open" && !o.is_person_card() && of(&o.id))
            .take(NAMED)
            .map(|o| {
                wakes
                    .iter()
                    .find(|wake| wake.id == o.id && !wake.label.is_empty())
                    .map_or(o.kind, |wake| wake.label.chars().take(200).collect())
            })
            .collect())
    }

    /// Adds to what the parent reads of the finished `task` the work that goes on after it: what its
    /// turn left running, or what a newer task of its agent took over and still waits for (row
    /// 1892), and the earlier tasks whose taken-over work has ended by now.
    pub(super) fn tell_work_going_on(
        &self,
        task: &AgentTaskExecution,
        told: &mut serde_json::Value,
    ) -> Result<(), DaemonError> {
        let store = &self.durable_state_store;
        let mut still_running = self.work_left_running(task)?;
        if let Some(takeover) = store.agent_wait_takeover(&task.task_id)? {
            still_running = self.names_of_running_work(task, &takeover.task_id, |id| {
                takeover.obligation_ids.iter().any(|taken| taken == id)
            })?;
            told["continues_in_task"] = takeover.task_id.as_str().into();
            told["note"] = format!(
                "Replaced by a newer wait of the same agent; nothing was interrupted and there is nothing to do. The work named in background_work_still_running still runs. Task {} waits for it now. Once that work has ended, a later finish notice of this agent names this task in ends_earlier_tasks.",
                takeover.task_id
            )
            .into();
        }
        if !still_running.is_empty() {
            told["background_work_still_running"] = still_running.into();
        }
        let earlier = store.agent_tasks_ended_in(task)?;
        if !earlier.is_empty() {
            told["ends_earlier_tasks"] = earlier.into();
        }
        Ok(())
    }

    /// Row 777: whether `task` is done and only work its turn may leave running is still open (a
    /// watched process, a command left in the background, a job). Its parent hears of the finish
    /// now; the task's sources stay unsettled until that work ends, so Stop still reaches it.
    pub(super) fn finished_task_left_work(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<bool, DaemonError> {
        let Some(current) = self
            .durable_state_store
            .agent_task(&task.task_id)?
            .filter(|current| current.state == ExecutionState::Done)
        else {
            return Ok(false);
        };
        let mut open = current
            .obligations
            .iter()
            .filter(|o| o.status == "open" && !o.is_person_card())
            .peekable();
        Ok(open.peek().is_some()
            && open.all(|o| o.outlives_turn())
            && !self
                .agent_task_has_prompt(&self.session_store.get_session(&task.room_id)?, &current))
    }
}
impl KernelRuntimeState {
    pub(super) fn agent_cancellation_response(
        &self,
        room: &str,
        task_id: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        self.owned.session_snapshot(room)?;
        self.owned
            .terminal_stream
            .notify_terminal_projection_change(room);
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), None)?
            .into_iter()
            .find(|task| task.task_id == task_id)
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error(
                    "cancelled task projection unavailable",
                )
            })?;
        Ok(crate::local::LocalDaemonResponse::AgentTaskUpdated {
            session_id: room.into(),
            task: Box::new(task),
        })
    }

    /// Row 868: a Stop carries what the person approved it to end. When that is no longer what a
    /// Stop of the agent ends, or a turn started although the person stopped only its waits,
    /// nothing is cancelled: the answer carries the current list for the person to confirm.
    /// Both lists are the one `requester` is shown, without the sub-agents it may not see. The Stop
    /// ends none of those: it ends the agent's sub-agents that the Room's owner owns
    /// (`cancel_agent_task_resources`), and only the agent's owner may Stop it, who owns its own.
    pub(crate) fn changed_stop_scope(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
        requester: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        let Some(expected) = request.expected_stop_ends.as_ref() else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let active_prompt_id = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .map(|prompt| prompt.id().to_string());
        // As the requester reads the Room: by the identity the Room keeps for it.
        let member = self.room_member_user_id_in(session.owner_user_id(), requester);
        let current = crate::runtime::projection::stop_ends(
            agent,
            &crate::runtime::projection::YieldedSources::of_room(
                &self.owned.durable_state_store,
                session.id(),
                &self.owned.agent_store.get_session_sub_agents(session.id()),
            ),
            &crate::runtime::projection::SourceLabels::of_session(&session),
            |child| {
                crate::runtime::agent_tree_projection::sees_tree_agent(
                    &session,
                    &member,
                    &|owner: &str| owner == member,
                    &child.owner_user_id,
                    &child.room_id,
                )
            },
        );
        let turn_started = request.expected_prompt_id.is_none() && active_prompt_id.is_some();
        // The list's order moves with the agent's progress; what the person approved is its items.
        let items = |ends: &[crate::runtime::projection::AgentStopTarget]| {
            let mut ends = ends.to_vec();
            ends.sort();
            ends
        };
        if !turn_started && items(&current) == items(expected) {
            return Ok(None);
        }
        Ok(Some(crate::local::LocalDaemonResponse::StopScopeChanged {
            session_id: session.id().to_string(),
            agent_id: agent.to_string(),
            stop_ends: current,
            active_prompt_id,
        }))
    }

    /// Stop still owns parked work when its provider turn has already ended.
    pub(crate) async fn cancel_parked_agent_task(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        let session = self.owned.session_store.get_session(&request.session_id)?;
        self.owned
            .ensure_attachment_in_session(session.id(), &request.attachment_id)?;
        // A Stop of one turn ends other tasks only as listed: `cancel_listed_parked_agent_tasks`.
        if request.expected_prompt_id.is_some()
            || self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent)
                .is_some()
            || !self.owned.config_projection.snapshot().room_agent_tools
        {
            return Ok(None);
        }
        // AgentRuntime already checked the caller against the agent owner,
        // just as it does before cancelling an active prompt.
        let Some(last) = self
            .end_parked_agent_tasks(session.id(), &request.attachment_id, agent, None)
            .await?
        else {
            return Ok(None);
        };
        // The stopped work may have held the queue (a failed turn waits for the person): what waits
        // behind it goes on, as after Cancel on its card.
        if let Err(error) = self.resume_idle_agent_trigger_queue(session.id(), agent) {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "waiting messages could not go on after Stop",
                serde_json::json!({
                    "session_id": session.id(),
                    "agent_id": agent,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            );
        }
        self.agent_cancellation_response(session.id(), &last)
            .map(Some)
    }

    /// Row 868: the person approved this Stop of `turn` with the agent's other work listed, the
    /// waits of its earlier parked tasks among them. `changed_stop_scope` found that list current,
    /// so ending those tasks ends the listed items; a Stop of the turn alone (no list) ends only it.
    pub(crate) async fn cancel_listed_parked_agent_tasks(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<(), DaemonError> {
        let Some(turn) = request.expected_prompt_id.as_deref() else {
            return Ok(());
        };
        if request
            .expected_stop_ends
            .as_ref()
            .is_none_or(|ends| ends.is_empty())
            || !self.owned.config_projection.snapshot().room_agent_tools
        {
            return Ok(());
        }
        // Checked only once there is listed work: the turn's cancel is already committed, and a
        // revocation since then refuses what is left, never the Stop of the turn alone.
        self.authorize_current_external_command()?;
        let ended = self
            .end_parked_agent_tasks(
                &request.session_id,
                &request.attachment_id,
                agent,
                Some(turn),
            )
            .await;
        if !matches!(ended, Ok(None)) {
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(&request.session_id);
        }
        ended.map(|_| ())
    }

    /// Cancels the agent's parked tasks with their resources, besides the task running or
    /// continuing `turn`, which that turn's own cancel ends. Answers the last one cancelled, or the
    /// first resource that would not end once every task has been tried.
    async fn end_parked_agent_tasks(
        &self,
        room: &str,
        attachment_id: &str,
        agent: &str,
        turn: Option<&str>,
    ) -> Result<Option<String>, DaemonError> {
        let session = self.owned.session_store.get_session(room)?;
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent))?;
        // A message that still waits for its first turn is no parked work: Stop leaves it in the
        // queue, as the Stop of a running turn does. Only its sender's removal takes it out.
        let (_, waiting) = self.owned.prompt_state_owner.state_parts(&session, agent);
        let parked: Vec<_> = tasks
            .into_iter()
            .filter(|task| {
                !waiting.iter().any(|prompt| {
                    prompt.id() == task.prompt_id && !continues_started_work(prompt.id())
                })
            })
            .filter(|task| {
                turn.is_none_or(|turn| {
                    task.prompt_id != turn && task.pending_prompt_id.as_deref() != Some(turn)
                })
            })
            .filter(|task| {
                !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                    || task
                        .obligations
                        .iter()
                        .any(|obligation| obligation.status == "open")
            })
            .map(|task| task.task_id)
            .collect();
        if parked.is_empty() {
            return Ok(None);
        }
        #[cfg(test)]
        AFTER_PARKED_STOP_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        // An agent that wakes on events leaves one parked task per wait; Stop ends them all.
        let owner: String = session.owner_user_id().into();
        let mut last = None;
        let mut first_error = None;
        for task_id in parked {
            // An earlier cancellation may already have ended this one.
            let Some(task) = self.owned.durable_state_store.agent_task(&task_id)? else {
                continue;
            };
            if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
                && !task
                    .obligations
                    .iter()
                    .any(|obligation| obligation.status == "open")
            {
                continue;
            }
            let cancel = self.owned.cancel_initiator(attachment_id).cancel_task(
                task.task_id,
                owner.clone(),
                task.revision,
            );
            let Outcome::Task(cancelled) =
                self.owned
                    .commit_task_cancellation(session.id(), agent, cancel)?
            else {
                unreachable!()
            };
            self.retract_stale_task_owner_interactions(session.id())
                .await;
            if let Err(error) = Box::pin(self.cancel_agent_task_resources(&cancelled)).await {
                first_error.get_or_insert(error);
            }
            last = Some(cancelled.task_id);
        }
        first_error.map_or(Ok(last), Err)
    }

    /// Whether `prompt` is still the agent's turn and no cancel has reached it yet.
    fn turn_waits_for_its_cancel(
        &self,
        task: &AgentTaskExecution,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.owned.session_store.get_session(&task.room_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_some_and(|active| {
                active.id() == prompt && active.status() != crate::session::PromptStatus::Cancelling
            }))
    }

    pub(super) async fn cancel_agent_task_resources(
        &self,
        root: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        let answer = self.owned.public_agent_task_answer(root)?;
        self.cancel_agent_task_resources_answering(root, answer, None)
            .await
    }

    /// `root_answer` is what the root task's waiters read when it ends, such as
    /// the outcome of the failed turn that cancelled it.
    pub(super) async fn cancel_agent_task_resources_answering(
        &self,
        root: &AgentTaskExecution,
        root_answer: Option<serde_json::Value>,
        root_failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        let mut pending = vec![root.clone()];
        let mut seen = BTreeSet::new();
        let mut first_error = None;
        while let Some(task) = pending.pop() {
            if !seen.insert(task.task_id.clone()) {
                continue;
            }
            self.owned.record_wait_cancelled(&task);
            self.owe_held_run_a_stop(&task)?;
            let session = self.owned.session_store.get_session(&task.room_id)?;
            let active = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &task.agent_id)
                .filter(|p| {
                    p.id() == task.prompt_id || task.pending_prompt_id.as_deref() == Some(p.id())
                });
            let mut physical_pending = false;
            if let Some(prompt) = active {
                physical_pending = true;
                let cancellation = Box::pin(self.cancel_remote_agent_prompt_if_matches(
                    &task.room_id,
                    &task.agent_id,
                    prompt.source_attachment_id(),
                    Some(prompt.id()),
                    None,
                ))
                .await;
                match cancellation {
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        match self.owned.cancel_local_prompt_if_matches(
                            &task.room_id,
                            &task.agent_id,
                            prompt.source_attachment_id(),
                            Some(prompt.id()),
                        ) {
                            Ok(Some(cancellation)) => {
                                if let Some(dispatch) = cancellation.dispatch {
                                    self.spawn_prompt_abort(
                                        dispatch,
                                        self.provider_runtime_lanes.clone(),
                                    );
                                }
                            }
                            Ok(None) => {}
                            // Another cancel of this turn (the sweep's, beside a Stop) got there
                            // first: it ended the run and settles the turn, so nothing is left
                            // to abort here.
                            Err(
                                DaemonError::NoActiveProviderRun { .. }
                                | DaemonError::NoActivePrompt { .. },
                            ) if !self.turn_waits_for_its_cancel(&task, prompt.id())? => {}
                            Err(error) => return Err(error),
                        }
                    }
                }
            }
            if let Some(queued) = session.queued_prompts_for_agent(&task.agent_id) {
                for prompt in queued.iter().filter(|p| {
                    p.id() == task.prompt_id || task.pending_prompt_id.as_deref() == Some(p.id())
                }) {
                    if let Err(error) = self.owned.cancel_task_queued_prompt(
                        &task.room_id,
                        &task.agent_id,
                        prompt.source_attachment_id(),
                        prompt.id(),
                    ) {
                        first_error.get_or_insert(error);
                    }
                }
            }
            for obligation in task
                .obligations
                .iter()
                .filter(|o| o.dispatch_state == "cancel_requested")
            {
                let Some(resource) = &obligation.resource_id else {
                    continue;
                };
                match obligation.kind.as_str() {
                    "delegate" => {
                        let child = match self.owned.agent_store.get_agent(resource) {
                            Ok(child) => child,
                            Err(_) => {
                                self.owned.durable_state_store.agent_lifecycle(
                                    Operation::SourceOutcome {
                                        now: crate::session::unix_epoch_ms(),
                                        public_answer: None,
                                        room: task.room_id.clone(),
                                        source: obligation
                                            .completion_source()
                                            .unwrap_or(resource)
                                            .into(),
                                        occurrence: format!("cancel-missing-{}", obligation.id),
                                        success: false,
                                    },
                                )?;
                                continue;
                            }
                        };
                        // A child placed in another Room stays the parent's: the stop reaches it
                        // there.
                        if child.owner_user_id() != session.owner_user_id()
                            || child.parent_agent_id() != Some(&task.agent_id)
                        {
                            first_error.get_or_insert_with(|| {
                                crate::durable_state::agent_lifecycle::error(
                                    "delegate cancellation creator binding changed",
                                )
                            });
                            continue;
                        }
                        let child_room = child.session_id();
                        if let Some(id) = &obligation.completion_task_id {
                            if let Some(child_task) = self
                                .owned
                                .durable_state_store
                                .agent_tasks(Some(child_room), Some(resource))?
                                .into_iter()
                                .find(|t| &t.task_id == id)
                            {
                                // A Done child that retains work is ended too; with none, this changes nothing.
                                #[cfg(test)]
                                AFTER_DELEGATE_CASCADE_TASK_READ.with(|hook| {
                                    if let Some(hook) = hook.borrow_mut().take() {
                                        hook();
                                    }
                                });
                                if let Outcome::Task(cancelled) =
                                    self.owned.commit_task_cancellation(
                                        child_room,
                                        resource,
                                        Operation::CancelTask {
                                            task: id.clone(),
                                            owner: session.owner_user_id().into(),
                                            revision: child_task.revision,
                                        },
                                    )?
                                {
                                    pending.push(cancelled);
                                }
                            }
                        } else if self
                            .owned
                            .durable_state_store
                            .agent_tasks(Some(child_room), Some(resource))?
                            .is_empty()
                            && {
                                let child_session =
                                    self.owned.session_store.get_session(child_room)?;
                                self.owned
                                    .prompt_state_owner
                                    .active_prompt_for_agent(&child_session, resource)
                                    .is_none()
                                    && child_session
                                        .queued_prompts_for_agent(resource)
                                        .is_none_or(|q| q.is_empty())
                            }
                        {
                            self.owned.durable_state_store.agent_lifecycle(
                                Operation::SourceOutcome {
                                    now: crate::session::unix_epoch_ms(),
                                    public_answer: None,
                                    room: task.room_id.clone(),
                                    source: resource.clone(),
                                    occurrence: format!("cancel-unused-{}", obligation.id),
                                    success: false,
                                },
                            )?;
                        }
                    }
                    _ if obligation.tracks_workflow_run() => {
                        let mut resolved_resource = resource.clone();
                        if resource.starts_with("gate_") {
                            if let Some((entry, creator)) = self
                                .owned
                                .durable_state_store
                                .gate_task_entry(session.id(), resource)?
                            {
                                if !entry.disposition.is_terminal() {
                                    if creator.as_deref() != Some(task.agent_id.as_str()) {
                                        first_error.get_or_insert(
                                            crate::durable_state::agent_lifecycle::error(
                                                "gate cancellation creator binding changed",
                                            ),
                                        );
                                        continue;
                                    }
                                    self.owned.durable_state_store.gate(
                                        crate::durable_state::workflow_gate::Operation::Cancel {
                                            owner: session.owner_user_id().into(),
                                            id: resource.clone(),
                                            reason: "creating task cancelled".into(),
                                        },
                                    )?;
                                    continue;
                                }
                                if let Some(run) =
                                    self.owned.agent_workflow_source(&session, resource)?
                                {
                                    resolved_resource = run.id().into();
                                } else if let Some(id) = entry.queued_prompt_id {
                                    if session.workflow_queued_prompts().iter().any(|q| {
                                        q.id() == id
                                            && q.created_by_agent_id()
                                                == Some(task.agent_id.as_str())
                                    }) {
                                        if let Err(error) =
                                            self.owned.workflow_remove_queued_prompt(
                                                crate::local::RemoveQueuedWorkflowPromptRequest {
                                                    session_id: task.room_id.clone(),
                                                    queue_item_ref: id,
                                                },
                                            )
                                        {
                                            first_error.get_or_insert(error);
                                        }
                                    }
                                    continue;
                                } else {
                                    continue;
                                }
                            }
                        }
                        if let Some(run) = self
                            .owned
                            .agent_workflow_source(&session, &resolved_resource)?
                        {
                            if run.created_by_agent_id() != Some(&task.agent_id) {
                                first_error.get_or_insert(
                                    crate::durable_state::agent_lifecycle::error(
                                        "workflow cancellation creator binding changed",
                                    ),
                                );
                                continue;
                            }
                            let (result, _) = self
                                .execute_workflow_cancel_run_request(
                                    crate::local::CancelWorkflowRunRequest {
                                        session_id: task.room_id.clone(),
                                        workflow_run_ref: resolved_resource,
                                    },
                                )
                                .await;
                            if let Err(error) = result {
                                first_error.get_or_insert(error);
                            }
                        }
                    }
                    "timer" | "process" => {
                        let cancelled = match self.owned.durable_state_store.agent_wake(resource) {
                            Ok(Some(wake)) => {
                                self.cancel_agent_wake(&wake, &task.task_id, None).await
                            }
                            Ok(None) => Err(crate::durable_state::agent_lifecycle::error(
                                "wake unavailable",
                            )),
                            Err(error) => Err(error),
                        };
                        if let Err(error) = cancelled {
                            first_error.get_or_insert(error);
                        }
                    }
                    // MP-11 A07: cancellation withdraws the owner popup; a
                    // hand-off already gone settles as lost.
                    super::HANDOFF_OBLIGATION_KIND => {
                        if !self.withdraw_handoff(&task.room_id, resource) {
                            self.owned.durable_state_store.agent_lifecycle(
                                Operation::SourceOutcome {
                                    public_answer: None,
                                    room: task.room_id.clone(),
                                    source: resource.clone(),
                                    occurrence: format!("cancel-missing-{}", obligation.id),
                                    success: false,
                                    now: crate::session::unix_epoch_ms(),
                                },
                            )?;
                        }
                    }
                    _ => {}
                }
            }
            // A source may have satisfied its obligation while it still runs.
            // Cancellation owns that resource too.
            for wake in self
                .owned
                .durable_state_store
                .agent_wakes(Some(&task.room_id), Some(&task.agent_id))?
                .into_iter()
                .filter(|w| {
                    w.task_id == task.task_id
                        && !is_person_card_wake(w)
                        && matches!(
                            w.state.as_str(),
                            "scheduled" | "starting" | "running" | "cancelling"
                        )
                })
            {
                if let Err(error) = self.cancel_agent_wake(&wake, &task.task_id, None).await {
                    first_error.get_or_insert(error);
                }
            }
            // A Done task ended its turn long ago: its completion is published by the finished-task
            // publisher once the work Stop just ended has settled, not announced here as a cancellation.
            if task.state != ExecutionState::Done
                && !physical_pending
                && !self.owned.agent_task_resources_unsettled(&task)?
            {
                let is_root = task.task_id == root.task_id;
                let recovered = self.owned.recover_background_answer_outcome(&task)?;
                let failure = if is_root {
                    root_failure.or(recovered.as_ref())
                } else {
                    recovered.as_ref()
                };
                let source_answer = is_root
                    .then(|| root_answer.clone())
                    .flatten()
                    .or_else(|| failure.map(|outcome| serde_json::json!({ "outcome": outcome })));
                let terminal = Operation::SourceOutcome {
                    now: crate::session::unix_epoch_ms(),
                    public_answer: source_answer,
                    room: task.room_id.clone(),
                    source: task.task_id.clone(),
                    occurrence: format!("task-terminal-{}", task.task_id),
                    success: false,
                };
                // A task cancelled from outside (a deadline, the owner, an archive) ends like any other:
                // the parent hears of it, once, whichever path publishes the task first. Its outcome
                // is recorded with the claim of that telling.
                if is_root {
                    self.publish_to_parent_once(
                        &task,
                        failure,
                        root_answer.as_ref(),
                        Some(terminal),
                    )
                    .await?;
                } else {
                    self.owned.durable_state_store.agent_lifecycle(terminal)?;
                }
                self.owned.agent_wakes.task_settled(&task.task_id);
            }
        }
        self.owned.durable_state_store.reread_finished_tasks();
        first_error.map_or(Ok(()), Err)
    }
}

/// Row 1216: the wake of a person's card, which ends with the answer, the card's expiry, its
/// asker's withdrawal or the asker's removal, never with the work that raised it.
fn is_person_card_wake(wake: &crate::durable_state::agent_lifecycle::AgentWake) -> bool {
    matches!(
        wake.kind.as_str(),
        super::interaction_wake::KIND | super::owner_wait::KIND
    )
}

#[cfg(test)]
mod growth_tests {
    use super::*;

    // MP-08 / MP-09 / MP-10 / MP-11 KR-06: every CompletePrompt checks this
    // task's resources. Reading all of its agent's finished turns here held
    // the shared reader connection longer on each turn, delaying state reads.
    #[tokio::test]
    async fn task_resource_checks_do_not_decode_the_finished_turn_history() {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let Outcome::Task(task) = state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: "current".into(),
                run: None,
                now: 1,
            })
            .unwrap()
        else {
            panic!("task should start");
        };
        let mut db = rusqlite::Connection::open(state.owned.durable_state_store.path()).unwrap();
        let mut allocations = Vec::new();
        let mut next = 0;
        for count in [10, 500] {
            let tx = db.transaction().unwrap();
            while next < count {
                let mut finished = task.clone();
                finished.task_id = format!("finished-{next}");
                finished.prompt_id = finished.task_id.clone();
                finished.state = ExecutionState::Done;
                tx.execute("INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,?3,?4,?5)", rusqlite::params![finished.task_id, finished.room_id, finished.agent_id, finished.prompt_id, serde_json::to_string(&finished).unwrap()]).unwrap();
                next += 1;
            }
            tx.commit().unwrap();
            let (unsettled, measured) = crate::test_support::allocation::measure(|| {
                state.owned.agent_task_resources_unsettled(&task)
            });
            assert!(!unsettled.unwrap());
            allocations.push(measured.allocated);
        }
        assert!(
            allocations[1] <= allocations[0] + 4096,
            "checking one task allocated {} bytes after 10 turns and {} after 500",
            allocations[0],
            allocations[1]
        );
    }
    #[tokio::test]
    async fn session_state_reads_do_not_clone_finished_provider_runs() {
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let room = state.owned.session_store.list_all_sessions().pop().unwrap();
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let mut allocations = Vec::new();
        let mut next = 0;
        for count in [10, 500] {
            while next < count {
                let mut run =
                    crate::provider::RuntimeProviderRun::from_control_capability_inference(
                        format!("finished-run-{next}"),
                        room.id().into(),
                        Some(agent.id().into()),
                        "dev-stub".into(),
                    );
                run.mark_ended();
                state.owned.provider_store.write().insert_run_for_test(run);
                next += 1;
            }
            let (response, measured) = crate::test_support::allocation::measure(|| {
                state.session_state_response(crate::local::GetSessionStateRequest {
                    session_id: room.id().into(),
                })
            });
            assert!(response.is_ok());
            allocations.push(measured.allocated);
        }
        eprintln!(
            "GetSessionState provider history allocated10={} allocated500={}",
            allocations[0], allocations[1]
        );
        assert!(
            allocations[1] <= allocations[0] + 4096,
            "one session state read allocated {} bytes after10 provider runs and {} after500",
            allocations[0],
            allocations[1]
        );
    }
}
