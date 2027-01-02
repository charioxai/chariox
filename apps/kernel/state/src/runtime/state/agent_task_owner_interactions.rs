// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A12-S02: shared owner decision projection.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState};

pub use crate::session::{is_blocked_task_decision, BLOCKED_TASK_DECISION_PREFIX};

pub const DISMISS_BLOCKED_TASK_CARD: &str = "dismiss";
const STOP_BLOCKED_TASK: &str = "stop";

/// The card of the agent's own question that blocks `task` at its current revision.
pub fn question_card_id(task: &AgentTaskExecution) -> String {
    format!(
        "{BLOCKED_TASK_DECISION_PREFIX}{}-{}",
        task.task_id, task.blocked_revision
    )
}

fn blocked_card_task(interaction_id: &str) -> Option<(&str, u64)> {
    let (task, revision) = interaction_id
        .strip_prefix(BLOCKED_TASK_DECISION_PREFIX)?
        .rsplit_once('-')?;
    Some((task, revision.parse().ok()?))
}

impl KernelRuntimeOwnedState {
    pub fn record_task_question_answer(
        &self,
        room: &str,
        interaction: &crate::session::RuntimeInteraction,
        choice: &str,
        reply: &str,
    ) -> Result<(), DaemonError> {
        if interaction.kind() != crate::session::RuntimeInteractionKind::Choice
            || !is_blocked_task_decision(interaction.id())
        {
            return Ok(());
        }
        let (task, revision) = blocked_card_task(interaction.id()).ok_or_else(|| {
            crate::durable_state::agent_lifecycle::error("invalid task question binding")
        })?;
        self.durable_state_store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::AnswerTaskQuestion {
                room: room.into(),
                task: task.into(),
                revision,
                reply: (choice == "reply").then(|| reply.into()),
                now: crate::session::unix_epoch_ms(),
            },
        )?;
        Ok(())
    }

    pub fn dismiss_blocked_task_card(
        &self,
        room: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        use crate::durable_state::agent_lifecycle::Operation;
        let (task, blocked_revision) =
            blocked_card_task(interaction_id).ok_or_else(|| DaemonError::LocalTransport {
                operation: "dismiss blocked task card",
                message: "Invalid card ID. Read the Room again.".into(),
            })?;
        self.durable_state_store
            .agent_lifecycle(Operation::DismissTaskCard {
                room: room.into(),
                task: task.into(),
                blocked_revision,
            })?;
        Ok(())
    }

    /// Withdraws a blocked-task Question card raised by `agent_id` in `room`, closing it across the
    /// Room, Notification Center, and any parent `child_decision` inbox event.
    pub fn withdraw_own_blocked_task_card(
        &self,
        room: &str,
        agent_id: &str,
        interaction_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some((task_id, blocked_revision)) = blocked_card_task(interaction_id) else {
            return Ok(false);
        };
        let Some(task) = self.durable_state_store.agent_task(task_id)? else {
            return Ok(false);
        };
        if task.room_id != room || task.agent_id != agent_id {
            return Err(DaemonError::LocalTransport {
                operation: "withdraw card",
                message: "Only the agent that raised a card can withdraw it.".into(),
            });
        }
        let already_dismissed = task.blocked_revision != blocked_revision
            || self
                .durable_state_store
                .task_card_is_dismissed(task_id, blocked_revision)?;
        if !already_dismissed {
            self.dismiss_blocked_task_card(room, interaction_id)?;
        }
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "withdraw card",
                    message: "interaction store unavailable".into(),
                })?;
        let pending = self.pending_interactions.write().remove(interaction_id);
        if let Some(pending) = pending.as_ref() {
            self.withdraw_settled_child_decision(interaction_id, pending);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let removed = sessions.get_session(room).ok().and_then(|mut session| {
            let card = session.remove_active_interaction(interaction_id)?;
            sessions.restore_session(session);
            Some(card)
        });
        drop(sessions);
        activity_mutation.record();
        if let Some(pending) = pending.as_ref() {
            if let Some(sender) = pending
                .responder
                .lock()
                .expect("pending interaction responder mutex poisoned")
                .take()
            {
                let _ = sender.send(super::PendingInteractionResolution {
                    status: "timed_out",
                    choice_id: None,
                    reply: None,
                    withdrawn: true,
                    files: Vec::new(),
                    site_login: false,
                });
            }
        }
        if let Some(card) = removed {
            let _ = self.publish_outside_interaction(room, &card, InteractionPhase::cancelled());
            self.session_snapshot(room)?;
            self.terminal_stream.notify_terminal_projection_change(room);
            self.person_inbox_changes.record_change();
            return Ok(true);
        }
        if pending.is_some() || !already_dismissed {
            self.person_inbox_changes.record_change();
            return Ok(true);
        }
        Ok(false)
    }

    /// Only the agent's own question is a card here: it asks the person for something only they can
    /// give. Any other blocked task is status on the agent's row and an event to its parent
    /// (`agent_blocked_task.rs`), settled by `agent resume`.
    fn task_needs_owner_interaction(&self, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
        Ok(task.owner_action
            == Some(crate::durable_state::agent_lifecycle::TaskOwnerAction::Question)
            && self.blocked_task_is_open(task)?
            && !self
                .durable_state_store
                .task_card_is_dismissed(&task.task_id, task.blocked_revision)?)
    }

    /// A blocked task is open while a blocker is current: the task is blocked, not a paused goal,
    /// not a usage-limit stop (a stop of any state is the agent's own status and resumes at its
    /// reset, or by the decision on its stop: a person's "Not now" ends no stop's status), and its
    /// agent is not deleted.
    pub fn blocked_task_is_open(&self, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
        if task.state != ExecutionState::Blocked
            || task.goal.as_ref().is_some_and(|goal| goal.paused)
            || !self
                .session_store
                .get_session(&task.room_id)
                .is_ok_and(|session| session.status() != crate::session::SessionStatus::Ended)
            // A usage-limit stop has its own status and its own resume, whatever its state.
            || self.agent_store.get_agent(&task.agent_id).is_ok_and(|agent| {
                agent.archived()
                    || agent
                        .usage_limit_stop()
                        .is_some_and(|stop| stop.prompt_id == task.prompt_id)
            })
            || self
                .durable_state_store
                .agent_deletion_recorded(&task.agent_id)?
            || self
                .durable_state_store
                .agent_task(&format!(
                    "{}{}",
                    crate::app::TURN_REPEAT_PREFIX,
                    task.task_id
                ))?
                .is_some()
        {
            return Ok(false);
        }
        // A synthetic delivery task only represents a receipt that still needs
        // reconciliation. A terminal receipt already told whoever was waiting.
        let sequence = task
            .task_id
            .strip_prefix("delivery-")
            .and_then(|id| id.parse().ok());
        if let Some(sequence) = sequence {
            return Ok(self
                .durable_state_store
                .agent_inbox_event(sequence)?
                .is_some_and(|(event, _)| {
                    event.room_id == task.room_id
                        && event.agent_id == task.agent_id
                        && event.state == "blocked"
                }));
        }
        Ok(true)
    }

    /// True while this agent has an open task blocked on its owner (a recovery block or the
    /// agent's own question). Idle-queue resume leaves queued successors behind that hold
    /// instead of starting them and superseding the blocked task. The home's repeat of a leased
    /// turn is no successor: it goes on with work that ran beside such a task or left one.
    pub fn agent_has_open_blocked_task(
        &self,
        room: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        if self.session_store.get_session(room).is_ok_and(|session| {
            self.prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
                .is_some_and(|next| next.id().starts_with(crate::app::TURN_REPEAT_PREFIX))
        }) {
            return Ok(false);
        }
        for task in self
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
        {
            if self.blocked_task_is_open(&task)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// True while this agent has an open blocked task that a later turn may not replace: its own
    /// question, a goal or open work. The person's next message starts the queue behind any other
    /// one, and the turn that starts retires it (`retire_superseded_restart_task`).
    pub fn agent_has_blocked_task_a_message_keeps(
        &self,
        room: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        for task in self
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
        {
            if (task.owner_action
                == Some(crate::durable_state::agent_lifecycle::TaskOwnerAction::Question)
                || task.owns_unfinished_work())
                && self.blocked_task_is_open(&task)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// True while this agent has a committed leased turn ending whose post-commit steps
    /// (including blocking the task on refusal) have not finished yet.
    pub fn agent_has_pending_remote_prompt_settlement(
        &self,
        room: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .durable_state_store
            .pending_remote_prompt_settlements()?
            .into_iter()
            .any(|settlement| settlement.session_id == room && settlement.agent_id == agent_id))
    }

    /// Admission cannot wait for the asynchronous task pump to release ended decisions.
    pub fn sweep_stale_task_owner_interactions(&self) -> Result<(), DaemonError> {
        let mut rooms = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(id, pending)| {
                is_blocked_task_decision(id) && pending.belongs_to(&self.session_store)
            })
            .map(|(_, pending)| pending.session_id.clone())
            .collect::<BTreeSet<_>>();
        for session in self
            .session_store
            .list_non_ended_sessions_including_hidden()
        {
            if session
                .active_interactions()
                .iter()
                .any(|interaction| is_blocked_task_decision(interaction.id()))
            {
                rooms.insert(session.id().to_owned());
            }
        }
        if rooms.is_empty() {
            return Ok(());
        }
        for room in rooms {
            self.retract_stale_task_owner_interactions(&room)?;
        }
        Ok(())
    }

    /// A task that left Blocked (for example cancelled with its parent) or
    /// re-blocked at a later revision withdraws its older owner decision.
    pub fn retract_stale_task_owner_interactions(&self, room: &str) -> Result<(), DaemonError> {
        let Ok(session) = self.session_store.get_session(room) else {
            return Ok(());
        };
        // Each decision names its task; only those are read, not the Room's finished turns.
        let mut stale = Vec::new();
        for id in session.active_interactions().iter().map(|i| i.id()) {
            if !is_blocked_task_decision(id) {
                continue;
            }
            let current = match blocked_card_task(id) {
                Some((task, revision)) => match self.durable_state_store.agent_task(task)? {
                    Some(task) if task.room_id == room && revision == task.blocked_revision => {
                        self.task_needs_owner_interaction(&task)?
                    }
                    _ => false,
                },
                None => false,
            };
            if !current {
                stale.push(id.to_owned());
            }
        }
        for id in stale {
            self.withdraw_runtime_interaction(room, &id)?;
            self.withdraw_stale_child_decision_events(&id, None);
            tracing::debug!(interaction_id=%id, room_id=room, "resolved task owner decision withdrawn");
        }
        Ok(())
    }
}

impl KernelRuntimeState {
    pub async fn retract_stale_task_owner_interactions(&self, room: &str) {
        if let Err(error) = self.owned.retract_stale_task_owner_interactions(room) {
            tracing::warn!(%error, room_id=room, "task owner decision withdrawal failed; interaction admission will retry");
        }
    }
    /// The person is alerted to a card they hold; a card an agent holds alerts them only when it is
    /// handed up to them.
    fn notify_owner_if_theirs(
        &self,
        task: &AgentTaskExecution,
        id: &str,
    ) -> Result<(), DaemonError> {
        let theirs = self
            .owned
            .pending_interactions
            .write()
            .get(id)
            .is_none_or(|pending| pending.holder == super::DecisionHolder::User);
        if theirs {
            self.owned.emit_task_owner_notification(task, id)?;
        }
        Ok(())
    }

    pub async fn ensure_task_owner_interaction(
        &self,
        task: AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        // The sweep may have read its candidate before a reply or cancellation committed.
        let Some(task) = self
            .owned
            .durable_state_store
            .agent_task(&task.task_id)?
            .filter(|current| {
                current.state == ExecutionState::Blocked
                    && current.blocked_revision == task.blocked_revision
            })
        else {
            self.retract_stale_task_owner_interactions(&task.room_id)
                .await;
            return Ok(());
        };
        if self.owned.goal_has_native_approval(&task) {
            return Ok(());
        }
        // A workflow step never raises a card: its run ends and says why.
        if self.end_run_step_of_blocked_task(&task).await? {
            return Ok(());
        }
        if self.defer_task_for_human_control(&task).await {
            return Ok(());
        }
        if !self.owned.task_needs_owner_interaction(&task)? {
            self.retract_stale_task_owner_interactions(&task.room_id)
                .await;
            if task.owner_action
                != Some(crate::durable_state::agent_lifecycle::TaskOwnerAction::Question)
                && (self.owned.blocked_task_is_open(&task)?
                    || self.owned.fresh_usage_stop(&task).is_some())
            {
                Box::pin(self.announce_blocked_task(&task)).await?;
            }
            return Ok(());
        }
        // Close any ended or stale owner interaction immediately instead of waiting for the next
        // 30 s lifecycle sweep.
        self.retract_stale_task_owner_interactions(&task.room_id)
            .await;
        let id = question_card_id(&task);
        let session = self.owned.session_store.get_session(&task.room_id)?;
        let agent = self.owned.agent_store.get_agent(&task.agent_id).ok();
        let name = agent
            .as_ref()
            .map(|agent| agent.alias().unwrap_or(agent.agent_ref()));
        // The agent's own words: the person answers them, so the recovery steps are not shown.
        let reason = crate::terminal::public_task_failure_reason(&task.reason);
        let message = match name {
            Some(name) => format!("{name}: {reason}"),
            None => reason,
        };
        // The agent sets the box's label and placeholder; with none the card has a plain box.
        let reply_choice =
            super::runtime_interaction_owned_state::InteractionRequest::question_reply(
                task.question_reply
                    .as_ref()
                    .and_then(|reply| reply.label.clone()),
                task.question_reply
                    .as_ref()
                    .and_then(|reply| reply.placeholder.clone()),
            );
        if let Some(existing) = session.active_interactions().iter().find(|i| i.id() == id) {
            let live = self
                .owned
                .pending_interactions
                .write()
                .get(&id)
                .is_some_and(|pending| {
                    pending.belongs_to(&self.owned.session_store)
                        && pending
                            .responder
                            .lock()
                            .expect("interaction responder")
                            .as_ref()
                            .is_some_and(|sender| !sender.is_closed())
                });
            if live {
                if existing.message() != message
                    || existing.related_agent_id() != Some(task.agent_id.as_str())
                    || existing.custom_choice() != Some(&reply_choice)
                {
                    let mutation = self.owned.begin_managed_activity_mutation();
                    let mut sessions = self.owned.session_store.write();
                    let mut latest = sessions.get_session(&task.room_id)?;
                    if latest.update_active_interaction(&id, |current| {
                        current
                            .with_message(message)
                            .with_related_agent_id(task.agent_id.clone())
                            .with_question_reply(reply_choice.clone())
                    }) {
                        sessions.restore_session(latest);
                    }
                    drop(sessions);
                    mutation.record();
                    self.owned.session_snapshot(&task.room_id)?;
                    self.owned
                        .terminal_stream
                        .notify_terminal_projection_change(&task.room_id);
                }
                self.notify_owner_if_theirs(&task, &id)?;
                return Ok(());
            }
            // Hot reload retains the task's decision, but an in-memory reply channel must be reattached.
            self.owned.timeout_runtime_interaction(&task.room_id, &id)?;
        }
        let interrupted = self
            .owned
            .durable_state_store
            .task_block_is_interrupted(&task.task_id, task.blocked_revision)?;
        let super::runtime_interaction_owned_state::InteractionRequest(surface, interaction) =
            super::runtime_interaction_owned_state::InteractionRequest::question(
                &id,
                &message,
                name,
                (DISMISS_BLOCKED_TASK_CARD, STOP_BLOCKED_TASK),
                reply_choice,
            );
        let interaction = interaction.with_related_agent_id(task.agent_id.clone());
        // An interrupted wait shows in the pane, at the Critical level, instead of as a card.
        let (surface, interaction) = if interrupted {
            (
                super::InteractionSurface::PaneStatus,
                interaction.with_level(crate::session::RuntimeInteractionLevel::Critical),
            )
        } else {
            (surface, interaction)
        };

        let rx = self
            .create_kernel_operation_interaction(
                surface,
                &task.room_id,
                session.owner_user_id(),
                interaction,
            )
            .await?;
        // The agent that holds the card is told; a card nobody above can hold is the person's.
        self.announce_child_decision(&task.room_id, &id).await?;
        let notification = self.notify_owner_if_theirs(&task, &id);
        let state = self.as_kernel();
        let room_id = task.room_id.clone();
        let agent_id = task.agent_id.clone();
        tokio::spawn(async move {
            if let Ok(answer) = rx.await {
                if answer.status == "timed_out" {
                    return;
                }
                if answer.choice_id.as_deref() == Some(STOP_BLOCKED_TASK) {
                    if let Err(error) = state.resume_idle_agent_trigger_queue(&room_id, &agent_id) {
                        tracing::warn!(
                            %error,
                            session_id = %room_id,
                            agent_id = %agent_id,
                            "failed to resume queued prompts after stopping question-blocked task"
                        );
                    }
                }
                state.schedule_agent_lifecycle_sweep();
            }
        });
        notification?;
        Ok(())
    }

    /// A later turn of an agent replaces its interrupted attempts (a restart, a refused or
    /// unacknowledged dispatch, a wake that never resumed them), not a goal or open work. Every such
    /// attempt still waiting on the owner is cancelled with that reason, however many turns ago it
    /// was interrupted, so no card stays open for work the agent has moved past. A task with a
    /// live obligation or registration keeps its card and its real reason.
    pub async fn retire_superseded_restart_task(
        &self,
        room: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        if prompt.prompt_origin() != crate::session::PromptOrigin::Chariox
            || prompt.workflow_run_id().is_some()
            || prompt
                .durable_operation_fingerprint()
                .is_some_and(|value| value.starts_with("task:"))
        {
            return Ok(false);
        }
        let mut retired_any = false;
        for task in self
            .owned
            .durable_state_store
            .agent_unfinished_tasks(room, Some(prompt.target_agent_id()))?
            .into_iter()
            .filter(|task| {
                task.prompt_id != prompt.id()
                    && task.state == ExecutionState::Blocked
                    && !task.owns_unfinished_work()
            })
        {
            let crate::durable_state::agent_lifecycle::Outcome::Task(retired) =
                self.owned.durable_state_store.agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::RetireRestartFailure {
                        task: task.task_id,
                        revision: task.blocked_revision,
                        later_prompt: prompt.id().to_owned(),
                        now: crate::session::unix_epoch_ms(),
                    },
                )?
            else {
                unreachable!()
            };
            retired_any |= retired.state != ExecutionState::Blocked;
        }
        if retired_any {
            self.retract_stale_task_owner_interactions(room).await;
        }
        Ok(retired_any)
    }
}
