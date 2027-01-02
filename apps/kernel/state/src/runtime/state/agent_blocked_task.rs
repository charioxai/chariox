//! A blocked task is status, never a card. The agent's row shows it blocked with its reason, what
//! unblocks it and the command; the parent agent is told with one `child_blocked` event that
//! carries the same words. `agent resume <agent>` resumes the task and `agent resume cancel
//! <agent>` cancels it, for the person (CLI) and for the agents above (agent command) alike.
//! A card is raised only for what no command can give: the agent's own question, a secret, a
//! login, a payment or a consent each have their own kind of card.
use super::agent_task_owner_resolution::OwnerTaskAction;
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, CancelInitiator, ExecutionState, Operation,
    TaskOwnerAction, TaskUnblock,
};
use crate::local::UsageLimitStopAction;

pub const CHILD_BLOCKED_EVENT: &str = "child_blocked";

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "blocked task",
        message: message.into(),
    }
}

impl KernelRuntimeOwnedState {
    /// What unblocks `task`, and the commands that settle it.
    pub fn task_unblock(
        &self,
        agent: &crate::agent::AgentInstance,
        task: &AgentTaskExecution,
    ) -> TaskUnblock {
        let reference = agent.alias().unwrap_or(agent.agent_ref());
        let fresh = crate::provider::switch_turn::needs_fresh_agent(&task.reason);
        let steps = if fresh && agent.answers_visitor() {
            "Cancel its work and delete it: the visitor's next request starts a new agent."
                .to_owned()
        } else if fresh {
            "Start a fresh agent to continue with the brief.".to_owned()
        } else if let Some(stop) = self.fresh_usage_stop(task) {
            match stop.state {
                crate::agent::UsageLimitStopState::Armed { at_ms } => format!(
                    "Nothing to do: it goes on by itself at {}.",
                    super::usage_limit_runtime::clock(at_ms, self.owner_time_zone().as_deref())
                ),
                _ => "Nothing to do: the person decides when usage is back.".to_owned(),
            }
        } else {
            match self.task_settle_steps(task) {
                Ok(steps) if !steps.is_empty() => format!("Open: {}.", steps.join("; ")),
                Ok(_) => "Resume it to continue, or cancel it.".to_owned(),
                Err(error) => {
                    let reason =
                        crate::secret_redaction::redact_secrets(&error.to_string()).into_owned();
                    format!("Recovery instructions could not be read: {reason}. Cancel the agent's work or restore its authoritative receipts before resuming.")
                }
            }
        };
        TaskUnblock {
            steps,
            resume_command: format!("agent resume {reference}"),
            cancel_command: format!("agent resume cancel {reference}"),
        }
    }

    /// The blocked task of `agent_id` that only a command settles: not the agent's own question
    /// (the person answers that), not a usage stop (it resumes at its reset).
    pub fn blocked_task_for_command(
        &self,
        room: &str,
        agent_id: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        Ok(self
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
            .into_iter()
            .rev()
            .find(|task| {
                task.state == ExecutionState::Blocked
                    && task.owner_action != Some(TaskOwnerAction::Question)
                    && self.blocked_task_is_open(task).unwrap_or(false)
            }))
    }

    /// The task of `agent_id` that waits on the agent's own question card: the person, or the
    /// agent the card is passed to, answers it.
    fn open_question_task(
        &self,
        room: &str,
        agent_id: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        for task in self
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
            .into_iter()
            .rev()
        {
            if task.owner_action == Some(TaskOwnerAction::Question)
                && self.blocked_task_is_open(&task)?
            {
                return Ok(Some(task));
            }
        }
        Ok(None)
    }
}

impl KernelRuntimeOwnedState {
    /// The answer route `caller` may run for `agent`'s open question, decided by the same checks
    /// the answer itself meets: the card's holder, then the owner-card authorization.
    fn question_answerer(
        &self,
        agent: &crate::agent::AgentInstance,
        question: &AgentTaskExecution,
        caller_agent_id: Option<&str>,
    ) -> Result<QuestionAnswerer, DaemonError> {
        let card = super::agent_task_owner_interactions::question_card_id(question);
        let target = self.session_store.get_session(agent.session_id())?;
        let Some(interaction) = target
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == card)
            .cloned()
        else {
            return Ok(QuestionAnswerer::NotOpenYet);
        };
        // A card restored without its reply channel is not answerable until it is raised again.
        let answerable = self
            .pending_interactions
            .write()
            .get(&card)
            .is_some_and(|pending| {
                pending.belongs_to(&self.session_store)
                    && pending
                        .responder
                        .lock()
                        .expect("interaction responder")
                        .as_ref()
                        .is_some_and(|sender| !sender.is_closed())
            });
        if !answerable {
            return Ok(QuestionAnswerer::NotOpenYet);
        }
        let Some(caller_id) = caller_agent_id else {
            return Ok(QuestionAnswerer::Person);
        };
        let caller = self.agent_store.get_agent(caller_id)?;
        let source = self.session_store.get_session(caller.session_id())?;
        let rooms = self.session_store.read();
        let pending = self.pending_interactions.write();
        let Some(pending) = pending.get(&card) else {
            return Ok(QuestionAnswerer::NotOpenYet);
        };
        // The answer rechecks the holder's current authority, so the short route needs both.
        if pending.holder == super::DecisionHolder::Agent(caller_id.to_owned())
            && self.holder_may_answer(&rooms, pending, &interaction, caller_id)
        {
            return Ok(QuestionAnswerer::Holder);
        }
        Ok(
            match self.authorize_owner_card(
                &rooms,
                &source,
                &caller,
                &target,
                pending,
                &interaction,
            ) {
                Ok(()) => QuestionAnswerer::RoomAgent,
                Err(_) => QuestionAnswerer::PersonOnly,
            },
        )
    }
}

/// Who asks `agent resume` of an agent waiting on its question, and so which route answers it.
#[derive(Clone, Copy)]
enum QuestionAnswerer {
    Person,
    /// The agent that holds the card answers it in its own Room.
    Holder,
    /// Another agent the card-answer authorization admits answers through owner room reach.
    RoomAgent,
    /// An agent the card-answer authorization refuses: only the person answers this card.
    PersonOnly,
    /// The card is not open yet (its projection is deferred, e.g. while the person controls the
    /// computer): there is nothing to answer until it opens.
    NotOpenYet,
}

/// A question is answered, not resumed: the refusal names the card and the commands that answer
/// or stop it, the ones the caller may run.
fn question_refusal(
    agent: &crate::agent::AgentInstance,
    task: &AgentTaskExecution,
    answerer: QuestionAnswerer,
) -> String {
    let name = agent.alias().unwrap_or(agent.agent_ref());
    let question = crate::terminal::public_task_failure_reason(&task.reason);
    let card = super::agent_task_owner_interactions::question_card_id(task);
    let room = agent.session_id();
    let routes = match answerer {
        QuestionAnswerer::Person => format!(
            "Answer the card in the Room or run \
             `chariox interaction answer {card} reply --reply \"<text>\"`. To end its task \
             instead, answer `stop`: `chariox interaction answer {card} stop`."
        ),
        QuestionAnswerer::Holder => format!(
            "You hold the card: answer it with `agent answer {card} <text>`. To end its task \
             instead: `agent answer {card} stop`."
        ),
        QuestionAnswerer::RoomAgent => format!(
            "You do not hold the card: read it with `room cards {room}` and answer it with \
             `agent answer {card} <text> --room {room}`. To end its task instead: \
             `agent answer {card} stop --room {room}`."
        ),
        QuestionAnswerer::PersonOnly => {
            "You may not answer this card: the person, or the agent that holds it, answers it in \
             the Room."
                .to_string()
        }
        QuestionAnswerer::NotOpenYet => format!(
            "Its card is not open yet (for example while the person controls the computer); it \
             opens in Room {room} and is answered there. Run this command again then for how to \
             answer it."
        ),
    };
    // A card that is not answerable yet is not named: no command can reach it.
    let card = match answerer {
        QuestionAnswerer::NotOpenYet => String::new(),
        _ => format!(" (card {card})"),
    };
    format!(
        "{name} is not blocked: it waits for the answer to its question \"{question}\"{card}. \
         {routes}"
    )
}

impl KernelRuntimeState {
    /// Tells the agent that started the blocked task's agent. A root agent has no parent: its row is
    /// the only place, and the person acts from there.
    /// Records the durable `child_blocked` inbox event for the parent and returns its `(room, id)`.
    fn record_blocked_task_event(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<(String, String)>, DaemonError> {
        let owned = &self.owned;
        let Ok(child) = owned.agent_store.get_agent(&task.agent_id) else {
            return Ok(None);
        };
        let Some(parent) = child
            .parent_agent_id()
            .and_then(|id| owned.agent_store.get_agent(id).ok())
            .filter(|parent| !parent.archived() && !child.answers_visitor())
        else {
            return Ok(None);
        };
        let occurrence = format!("child-blocked-{}-{}", task.task_id, task.blocked_revision);
        // Told once, in the words of that moment: what unblocks the task can read differently
        // later (a usage stop's time), and that is no second notice.
        let told = owned
            .durable_state_store
            .agent_inbox_occurrence(parent.session_id(), parent.id(), &occurrence)?
            .iter()
            .any(|event| event.source_id == child.id());
        if !told {
            let unblock = owned.task_unblock(&child, task);
            let mut payload = serde_json::json!({
                "child_agent_id": child.id(),
                "child_alias": child.alias(),
                // Not `task_id`: that key names a task of the recipient, and a notice about work
                // its recipient does not have open expires instead of waking it.
                "child_task_id": task.task_id,
                "reason": crate::terminal::public_task_failure_reason(&task.reason),
                "unblock": unblock.steps,
                "needs_answer": false,
            });
            // Under Ask me a resume is refused to an agent, and a cancel would take the decision
            // away from the person.
            if owned.fresh_usage_stop(task).is_none() || !owned.person_decides_usage_stops() {
                payload["resume_command"] = unblock.resume_command.into();
                payload["cancel_command"] = unblock.cancel_command.into();
            }
            let mut event = ledger::occurrence(
                parent.session_id(),
                parent.id(),
                child.id(),
                &occurrence,
                CHILD_BLOCKED_EVENT,
                payload,
            );
            event.urgent = true;
            owned
                .durable_state_store
                .agent_lifecycle(Operation::Occur(event))?;
        }
        Ok(Some((
            parent.session_id().to_owned(),
            parent.id().to_owned(),
        )))
    }

    /// Stores the durable `child_blocked` event in line and delivers the parent's inbox in the
    /// background so the lifecycle sweep never waits inline on turn admission.
    pub fn schedule_blocked_task_notice(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        let Some((room, parent)) = self.record_blocked_task_event(task)? else {
            return Ok(());
        };
        self.schedule_inbox_delivery(room, parent);
        Ok(())
    }

    pub async fn announce_blocked_task(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        let Some((room, parent)) = self.record_blocked_task_event(task)? else {
            return Ok(());
        };
        Box::pin(self.deliver_agent_inbox(&room, &parent)).await
    }

    /// `agent resume` / `agent resume cancel` on an agent that has no usage stop: settles its
    /// blocked task. The person, an agent above the target, and another of the owner's agents the peer check admits may; the authority is the one that
    /// answered the card before.
    pub async fn resolve_blocked_task_command(
        &self,
        agent: &crate::agent::AgentInstance,
        caller_agent_id: Option<&str>,
        action: UsageLimitStopAction,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        if let Some(caller) = caller_agent_id {
            // Row 405: the same control check that admitted the command (an agent above, or
            // another of the owner's agents within its own authority, in this Room or another).
            let caller = owned.agent_store.get_agent(caller)?;
            self.authorize_peer_control(&caller, agent, super::peer_rooms::PeerControl::Cancel)?;
        }
        let resume = match action {
            UsageLimitStopAction::ResumeWhenBack => true,
            UsageLimitStopAction::Cancel | UsageLimitStopAction::NotNow => false,
            UsageLimitStopAction::ContinueOn { .. } => {
                return Err(refused("this agent is not stopped by a usage limit"))
            }
        };
        let Some(task) = owned.blocked_task_for_command(agent.session_id(), agent.id())? else {
            if let Some(question) = owned.open_question_task(agent.session_id(), agent.id())? {
                let answerer = owned.question_answerer(agent, &question, caller_agent_id)?;
                return Err(refused(question_refusal(agent, &question, answerer)));
            }
            return Err(refused(
                "this agent is not waiting for a resume and is not stopped by a usage limit",
            ));
        };
        let action = match (
            resume,
            crate::provider::switch_turn::needs_fresh_agent(&task.reason),
        ) {
            (true, true) => OwnerTaskAction::StartFreshAgent,
            (true, false) => OwnerTaskAction::Resume,
            // Row 212: an agent's stop of a blocked task is an agent cancel, as #1314 made it
            // for a running one; the person's stays the owner's.
            (false, _) => OwnerTaskAction::Cancel(match caller_agent_id {
                Some(_) => CancelInitiator::Agent,
                None => CancelInitiator::Owner,
            }),
        };
        self.try_resolve_agent_task_owner_action(&task, action)
            .await?;
        self.retract_stale_task_owner_interactions(agent.session_id())
            .await;
        Ok(())
    }
}
