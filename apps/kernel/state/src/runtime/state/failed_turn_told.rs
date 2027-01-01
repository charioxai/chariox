//! Row 1272: a turn the kernel ended in failure (never a person's Stop) is told at once, so nobody
//! sits idle waiting on it. A child's parent hears it through `child_finished`. An agent without a
//! parent tells the agents on this kernel whose messages started the turn, with one urgent
//! `message_turn_failed` each; when no agent is told and no owner card stands for the task, the
//! Room owner's Inbox gets a notice. The Room's own notice is written with the task's settlement.
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, AgentTaskExecution, ExecutionState};
use crate::provider::TurnOutcome;

/// The inbox kind a sender gets when the turn its message started failed.
pub const MESSAGE_TURN_FAILED: &str = "message_turn_failed";
/// Card ID prefix for kernel-owned failed-turn owner Inbox notices.
pub const TURN_FAILED_NOTICE_PREFIX: &str = "turn_failed_";
/// Row 1477: grace period before escalating a parent/coordinator-notified turn failure to the
/// person's Inbox if nobody acts (2 minutes; overridable in tests).
pub const DEFAULT_PARENT_FAILURE_ESCALATION_GRACE_MS: u64 = 120_000;

struct FailedTurnEscalation {
    task: AgentTaskExecution,
    failed_prompt_id: String,
    name: String,
    reason: String,
    notified_agents: Vec<(String, String)>,
    failed_at_ms: u64,
    dedupe_open: bool,
}

impl KernelRuntimeState {
    /// Why the turn stopped, in the words the Room and every told party read.
    pub fn failed_turn_reason(
        &self,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        failure: &TurnOutcome,
    ) -> String {
        self.usage_limit_resume_notice(agent_id, prompt, failure)
            .unwrap_or_else(|| failure.notice())
    }

    /// Tells whoever waits on the failed turn `prompt` of `task`. `changed` is false for a retried
    /// settlement: the senders' events are idempotent per turn, the Inbox notice is written once.
    ///
    /// Row 1477: failure/stopped notices go to the agent's parent or coordinator FIRST, and reach
    /// the person's Inbox ONLY if nobody acts within the escalation grace window (or immediately
    /// when no parent/coordinator exists on this kernel).
    pub async fn tell_failed_turn(
        &self,
        task: &AgentTaskExecution,
        prompt: &crate::session::PromptQueueItem,
        failure: &TurnOutcome,
        reason: &str,
        changed: bool,
    ) -> Result<(), DaemonError> {
        let agent = match self.owned.agent_store.get_agent(&task.agent_id) {
            Ok(agent) => agent,
            Err(DaemonError::AgentNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let active_call_failed = self
            .owned
            .calls
            .active_agent_call_of(&task.room_id, &task.agent_id)
            .is_some_and(|(_, conversation)| {
                conversation.has_agent_failed() || conversation.is_retrying_turn()
            });
        let name = self.agent_notice_name(&task.agent_id);
        let owner_body = self.owner_failed_turn_body(&agent, prompt, failure, reason);
        // A matching usage-limit stop suppresses the blocked-task owner card, so an Asking/Declined
        // stop reaches the owner's Inbox even when the failed turn had a goal, obligation, or owed
        // reply. An Armed stop goes on by itself and needs nothing from the person, so it emits no
        // Inbox notice or delayed escalation (also not on repeated tries).
        let matching_usage_stop = failure.kind == crate::provider::TurnOutcomeKind::UsageLimit
            && agent
                .usage_limit_stop()
                .is_some_and(|stop| stop.prompt_id == prompt.id());
        let armed_usage_stop = matching_usage_stop
            && agent.usage_limit_stop().is_some_and(|stop| {
                matches!(stop.state, crate::agent::UsageLimitStopState::Armed { .. })
            });
        let owner_notice_allowed = changed
            && !armed_usage_stop
            && (task.state != ExecutionState::Blocked || matching_usage_stop)
            && !active_call_failed;
        let failed_at_ms = crate::session::unix_epoch_ms();
        let occurrence = format!("turn-failed-{}", prompt.id());
        let mark_for_a_guest = task.for_a_guest
            || agent.works_for_a_guest()
            || !self.acts_for_kernel_owner(agent.owner_user_id());
        let mut told_waiters: Vec<(String, String)> = Vec::new();
        // Row 3053: when a resumable provider error stops a turn that owes a reply, tell every
        // waiting requester once (even when the stopped agent has a parent) with one plain
        // sentence while leaving its reply wait alive and writing no new notice to the person.
        if task.state == ExecutionState::Blocked
            && !self.stopped_reply_recipient_moved_on_task(task, prompt.id())
        {
            let reference = agent.alias().unwrap_or(agent.agent_ref());
            let plain_reason = one_line_plain_reason(reason);
            let note = format!(
                "{name} stopped ({plain_reason}) and can be resumed with `agent resume {reference}`; your reply wait stays open until it continues."
            );
            let resume_command = format!("agent resume {reference}");
            for (room, sender, sequences) in self.unsettled_reply_waiters(task)? {
                told_waiters.push((room.clone(), sender.clone()));
                if self
                    .owned
                    .durable_state_store
                    .agent_inbox_occurrence(&room, &sender, &occurrence)?
                    .iter()
                    .any(|event| event.source_id == task.agent_id)
                {
                    continue;
                }
                let mut event = ledger::occurrence(
                    &room,
                    &sender,
                    &task.agent_id,
                    &occurrence,
                    MESSAGE_TURN_FAILED,
                    serde_json::json!({
                        "agent_id": task.agent_id,
                        "agent_alias": agent.alias(),
                        "room_id": task.room_id,
                        "prompt_id": prompt.id(),
                        "agent_task_id": task.task_id,
                        "message_sequences": sequences,
                        "outcome": failure,
                        "reason": reason,
                        "resumable": true,
                        "wait_alive": true,
                        "resume_command": resume_command,
                        "note": note,
                        "summary": note,
                    }),
                );
                if mark_for_a_guest {
                    event.payload["for_a_guest"] = true.into();
                }
                event.urgent = true;
                self.owned
                    .durable_state_store
                    .agent_lifecycle(ledger::Operation::Occur(event))?;
                if let Err(error) = Box::pin(self.deliver_agent_inbox(&room, &sender)).await {
                    tracing::warn!(%error, room_id=%room, agent_id=%sender,
                        "row 3053: a stopped reply recipient's waiter is woken by the periodic delivery sweep");
                }
            }
        }
        let parent = agent
            .parent_agent_id()
            .and_then(|parent| self.owned.agent_store.get_agent(parent).ok())
            .filter(|parent| !parent.archived() && !agent.answers_visitor());
        if let Some(parent) = parent {
            if owner_notice_allowed {
                self.spawn_parent_failure_person_escalation(FailedTurnEscalation {
                    task: task.clone(),
                    failed_prompt_id: prompt.id().to_owned(),
                    name,
                    reason: owner_body,
                    notified_agents: vec![(parent.session_id().to_owned(), parent.id().to_owned())],
                    failed_at_ms,
                    dedupe_open: matching_usage_stop,
                });
            }
            return Ok(());
        }
        let mut told = !told_waiters.is_empty();
        let mut notified_agents: Vec<(String, String)> = told_waiters;
        let mut recipients = self.turn_starters(task, prompt.id())?;
        if recipients.is_empty() && !told && !agent.answers_visitor() {
            if let Some(coordinator) = self.recent_coordinator_for_agent(task, &agent)? {
                recipients.push(coordinator);
            }
        }
        for (room, sender, sequences) in recipients {
            if notified_agents
                .iter()
                .any(|(r, s)| *r == room && *s == sender)
            {
                continue;
            }
            told = true;
            notified_agents.push((room.clone(), sender.clone()));
            // Told already: a settlement that runs again tells nobody twice.
            if self
                .owned
                .durable_state_store
                .agent_inbox_occurrence(&room, &sender, &occurrence)?
                .iter()
                .any(|event| event.source_id == task.agent_id)
            {
                continue;
            }
            let mut event = ledger::occurrence(
                &room,
                &sender,
                &task.agent_id,
                &occurrence,
                MESSAGE_TURN_FAILED,
                serde_json::json!({
                    "agent_id": task.agent_id,
                    "agent_alias": agent.alias(),
                    "room_id": task.room_id,
                    "prompt_id": prompt.id(),
                    // Not `task_id`: that key names a task of the recipient, whose wake it is.
                    "agent_task_id": task.task_id,
                    "message_sequences": sequences,
                    "outcome": failure,
                    "reason": reason,
                    "summary": format!(
                        "{name} stopped without a final answer to your message: {reason} Read its turn with chariox.history.turn (agent_ref: {}, turn_ref: {}).",
                        task.agent_id,
                        prompt.id(),
                    ),
                }),
            );
            if mark_for_a_guest {
                event.payload["for_a_guest"] = true.into();
            }
            event.urgent = true;
            self.owned
                .durable_state_store
                .agent_lifecycle(ledger::Operation::Occur(event))?;
            if let Err(error) = Box::pin(self.deliver_agent_inbox(&room, &sender)).await {
                tracing::warn!(%error, room_id=%room, agent_id=%sender,
                    "row 1272: a failed turn's sender is woken by the periodic delivery sweep");
            }
        }
        // A blocked task's owner card already asks the person (except a matching usage-limit stop,
        // which suppresses that card), and an active call's failure already hands the call over
        // with its own plain-word Inbox notice.
        if owner_notice_allowed {
            if told {
                self.spawn_parent_failure_person_escalation(FailedTurnEscalation {
                    task: task.clone(),
                    failed_prompt_id: prompt.id().to_owned(),
                    name,
                    reason: owner_body,
                    notified_agents,
                    failed_at_ms,
                    dedupe_open: matching_usage_stop,
                });
            } else {
                self.notify_owner_of_failed_turn(
                    task,
                    prompt.id(),
                    &name,
                    &owner_body,
                    matching_usage_stop,
                )?;
            }
        }
        Ok(())
    }

    /// Finds the most recent live, same-owner coordinator agent on this kernel that sent a message
    /// to `agent` (for root lane agents whose failed turn was triggered by a wake or goal rather
    /// than directly by the coordinator's message).
    fn recent_coordinator_for_agent(
        &self,
        task: &AgentTaskExecution,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<(String, String, Vec<u64>)>, DaemonError> {
        let events =
            self.owned
                .durable_state_store
                .agent_inbox_recent(&task.room_id, &task.agent_id, 64)?;
        for event in events {
            if event.kind != "message"
                || !event.payload["sender_kernel_id"].is_null()
                || event.source_id == task.agent_id
            {
                continue;
            }
            let room = event.payload["sender_room_id"]
                .as_str()
                .unwrap_or(&event.room_id)
                .to_owned();
            let live = self.owned.session_store.get_session(&room).is_ok()
                && self
                    .owned
                    .agent_store
                    .get_agent(&event.source_id)
                    .is_ok_and(|sender| {
                        !sender.archived()
                            && sender.session_id() == room
                            && sender.owner_user_id() == agent.owner_user_id()
                    });
            if live {
                return Ok(Some((room, event.source_id, vec![event.sequence])));
            }
        }
        Ok(None)
    }

    fn spawn_parent_failure_person_escalation(&self, escalation: FailedTurnEscalation) {
        let grace_ms = self
            .owned
            .parent_failure_escalation_grace_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        let state = self.clone();
        tokio::spawn(async move {
            if grace_ms > 0 {
                tokio::time::sleep(Duration::from_millis(grace_ms)).await;
            }
            if state.anyone_acted_after_turn_failure(
                &escalation.task,
                &escalation.failed_prompt_id,
                escalation.failed_at_ms,
                &escalation.notified_agents,
            ) {
                return;
            }
            let _ = state.notify_owner_of_failed_turn(
                &escalation.task,
                &escalation.failed_prompt_id,
                &escalation.name,
                &escalation.reason,
                escalation.dedupe_open,
            );
        });
    }

    fn anyone_acted_after_turn_failure(
        &self,
        task: &AgentTaskExecution,
        failed_prompt_id: &str,
        failed_at_ms: u64,
        notified_agents: &[(String, String)],
    ) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(&task.agent_id) else {
            return true;
        };
        if agent.archived() {
            return true;
        }
        let Ok(session) = self.owned.session_store.get_session(&task.room_id) else {
            return true;
        };
        if session.status() == crate::session::SessionStatus::Ended {
            return true;
        }
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_some()
            || session
                .queued_prompts_for_agent(&task.agent_id)
                .is_some_and(|queue| !queue.is_empty())
        {
            return true;
        }
        // Check if any newer task or turn ran on this agent after the failed prompt.
        if let Ok(tasks) = self
            .owned
            .durable_state_store
            .agent_tasks(Some(&task.room_id), Some(&task.agent_id))
        {
            if tasks.iter().any(|candidate| {
                candidate.prompt_id != failed_prompt_id
                    && (candidate.last_progress_at_ms > failed_at_ms
                        || candidate.state == ExecutionState::Working)
            }) {
                return true;
            }
        }
        // Check if any notified parent/coordinator acknowledged the failure receipt for this task.
        let occurrence = format!("turn-failed-{failed_prompt_id}");
        let child_occurrence = format!("child-finished-{}", task.task_id);
        for (room, notified) in notified_agents {
            if let Ok(events) =
                self.owned
                    .durable_state_store
                    .agent_inbox_occurrence(room, notified, &occurrence)
            {
                // A reply waiter gets an automatic acknowledgement on delivery of
                // the stop notice. Its wait is still open and the owner must decide.
                if events.iter().any(|event| {
                    event.source_id == task.agent_id
                        && (event.state == "handled"
                            || (event.state == "acknowledged"
                                && event.payload["wait_alive"] != true))
                }) {
                    return true;
                }
            }
            if let Ok(events) = self.owned.durable_state_store.agent_inbox_occurrence(
                room,
                notified,
                &child_occurrence,
            ) {
                if events.iter().any(|event| {
                    event.source_id == task.agent_id
                        && event.kind == "child_finished"
                        && matches!(event.state.as_str(), "handled" | "acknowledged")
                }) {
                    return true;
                }
            }
        }
        false
    }

    /// The agents on this kernel whose messages the turn's prompt delivered, with the sequences of
    /// those messages. A sender on another kernel is not among them: its owner is told instead.
    fn turn_starters(
        &self,
        task: &AgentTaskExecution,
        prompt: &str,
    ) -> Result<Vec<(String, String, Vec<u64>)>, DaemonError> {
        let mut starters: Vec<(String, String, Vec<u64>)> = Vec::new();
        for event in self.owned.durable_state_store.agent_events_for_prompt(
            &task.room_id,
            &task.agent_id,
            prompt,
        )? {
            if event.kind != "message" || !event.payload["sender_kernel_id"].is_null() {
                continue;
            }
            let room = event.payload["sender_room_id"]
                .as_str()
                .unwrap_or(&event.room_id)
                .to_owned();
            let live = self.owned.session_store.get_session(&room).is_ok()
                && self
                    .owned
                    .agent_store
                    .get_agent(&event.source_id)
                    .is_ok_and(|sender| !sender.archived() && sender.session_id() == room);
            if !live {
                continue;
            }
            match starters
                .iter_mut()
                .find(|(r, sender, _)| *r == room && *sender == event.source_id)
            {
                Some((_, _, sequences)) => sequences.push(event.sequence),
                None => starters.push((room, event.source_id, vec![event.sequence])),
            }
        }
        Ok(starters)
    }

    fn owner_failed_turn_body(
        &self,
        agent: &crate::agent::AgentInstance,
        prompt: &crate::session::PromptQueueItem,
        failure: &TurnOutcome,
        reason: &str,
    ) -> String {
        if failure.kind != crate::provider::TurnOutcomeKind::UsageLimit {
            return reason.to_owned();
        }
        let recorded = agent
            .usage_limit_stop()
            .filter(|stop| stop.prompt_id == prompt.id());
        let account = recorded
            .map(|stop| stop.account_label.trim())
            .filter(|label| !label.is_empty() && !label.eq_ignore_ascii_case("default"))
            .map(str::to_owned)
            .unwrap_or_else(|| {
                self.owned
                    .account_label(agent, agent.provider_account_profile())
            });
        format!("Usage is over on {account}.")
    }

    /// Takes back every open kernel-written `turn_failed_*` owner Inbox notice for
    /// `(room_id, agent_id)` (used when an agent's usage-limit stop moves to auto-resuming or ends).
    pub fn retract_all_failed_turn_notices_for_agent(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let session = match self.owned.session_store.get_session(room_id) {
            Ok(session) => session,
            Err(DaemonError::SessionNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let now_ms = crate::session::unix_epoch_ms();
        let session_owner = session.owner_user_id().to_owned();
        let authority_owner = self.provider_account_authority_owner_user_id(&session_owner);
        let mut owners = vec![session_owner.clone()];
        if authority_owner != session_owner {
            owners.push(authority_owner);
        }
        let mut removed = false;
        for owner in owners {
            let notices = self
                .owned
                .durable_state_store
                .open_person_notice_ids_for_agent(
                    &owner,
                    room_id,
                    agent_id,
                    TURN_FAILED_NOTICE_PREFIX,
                    now_ms,
                )?;
            for (card_id, _) in notices {
                self.owned
                    .durable_state_store
                    .remove_person_notice(&owner, &card_id)?;
                removed = true;
            }
        }
        if removed {
            self.record_person_inbox_change();
        }
        Ok(())
    }

    /// Takes back any open kernel-written `turn_failed_*` owner Inbox notices for `(room_id, agent_id)`
    /// written strictly before the good turn `succeeded_prompt_id` started, by their exact card IDs.
    pub fn retract_failed_turn_notices(
        &self,
        room_id: &str,
        agent_id: &str,
        succeeded_prompt_id: &str,
        source: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let session = match self.owned.session_store.get_session(room_id) {
            Ok(session) => session,
            Err(DaemonError::SessionNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let now_ms = crate::session::unix_epoch_ms();
        let session_owner = session.owner_user_id().to_owned();
        let authority_owner = self.provider_account_authority_owner_user_id(&session_owner);
        let mut owners = vec![session_owner.clone()];
        if authority_owner != session_owner {
            owners.push(authority_owner);
        }
        let mut open_by_owner = Vec::new();
        for owner in owners {
            let notices = self
                .owned
                .durable_state_store
                .open_person_notice_ids_for_agent(
                    &owner,
                    room_id,
                    agent_id,
                    TURN_FAILED_NOTICE_PREFIX,
                    now_ms,
                )?;
            if !notices.is_empty() {
                open_by_owner.push((owner, notices));
            }
        }
        if open_by_owner.is_empty() {
            return Ok(());
        }
        // Only retract notices written before this good turn actually started. Synthetic supervisor
        // recovery prompts carry settlement time in `created_at_ms`, so they rely strictly on the
        // stored `user_prompt` history timestamp; if no start time is stored, leave the notice.
        let started_at_ms = self
            .owned
            .operational_history_store
            .prompt_turn_started_at_ms(room_id, agent_id, succeeded_prompt_id)?
            .or_else(|| {
                (source.source_attachment_id() != "kernel-supervisor"
                    && source.id() == succeeded_prompt_id)
                    .then(|| source.created_at_ms())
            });
        let Some(started_at_ms) = started_at_ms else {
            return Ok(());
        };
        let mut removed = false;
        for (owner, notices) in open_by_owner {
            for (card_id, created_at_ms) in notices {
                if card_id.strip_prefix(TURN_FAILED_NOTICE_PREFIX) == Some(succeeded_prompt_id)
                    || created_at_ms >= started_at_ms
                {
                    continue;
                }
                self.owned
                    .durable_state_store
                    .remove_person_notice(&owner, &card_id)?;
                removed = true;
            }
        }
        if removed {
            self.record_person_inbox_change();
        }
        Ok(())
    }

    /// Live agents on this kernel with an unsettled `reply_requested` wait bound to `task`.
    fn unsettled_reply_waiters(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Vec<(String, String, Vec<u64>)>, DaemonError> {
        let mut waiters: Vec<(String, String, Vec<u64>)> = Vec::new();
        for event in self
            .owned
            .durable_state_store
            .agent_unsettled_reply_events_for_task(&task.room_id, &task.agent_id, &task.task_id)?
        {
            if event.kind != "message" || !event.payload["sender_kernel_id"].is_null() {
                continue;
            }
            let room = event.payload["sender_room_id"]
                .as_str()
                .unwrap_or(&event.room_id)
                .to_owned();
            let live = self.owned.session_store.get_session(&room).is_ok()
                && self
                    .owned
                    .agent_store
                    .get_agent(&event.source_id)
                    .is_ok_and(|sender| !sender.archived() && sender.session_id() == room);
            if !live {
                continue;
            }
            match waiters
                .iter_mut()
                .find(|(r, sender, _)| *r == room && *sender == event.source_id)
            {
                Some((_, _, sequences)) => sequences.push(event.sequence),
                None => waiters.push((room, event.source_id, vec![event.sequence])),
            }
        }
        Ok(waiters)
    }

    /// True if the stopped reply recipient has already gone on (resumed, auto-repeated, switched
    /// account, answered, or gone away) so a pending stop notice should not be delivered.
    pub(super) fn stopped_reply_recipient_moved_on(&self, event: &ledger::InboxEvent) -> bool {
        let Some(task_id) = event.payload["agent_task_id"].as_str() else {
            return false;
        };
        let Some(prompt_id) = event.payload["prompt_id"].as_str() else {
            return false;
        };
        let Ok(Some(task)) = self.owned.durable_state_store.agent_task(task_id) else {
            return true;
        };
        self.stopped_reply_recipient_moved_on_task(&task, prompt_id)
    }

    fn stopped_reply_recipient_moved_on_task(
        &self,
        task: &AgentTaskExecution,
        failed_prompt_id: &str,
    ) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(&task.agent_id) else {
            return true;
        };
        if agent.archived() {
            return true;
        }
        let Ok(session) = self.owned.session_store.get_session(&task.room_id) else {
            return true;
        };
        if session.status() == crate::session::SessionStatus::Ended {
            return true;
        }
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_some_and(|prompt| prompt.id() != failed_prompt_id)
            || session
                .queued_prompts_for_agent(&task.agent_id)
                .is_some_and(|queue| !queue.is_empty())
        {
            return true;
        }
        let current = match self.owned.durable_state_store.agent_task(&task.task_id) {
            Ok(Some(current)) => current,
            _ => return true,
        };
        if current.state != ExecutionState::Blocked || current.prompt_id != failed_prompt_id {
            return true;
        }
        !self
            .owned
            .durable_state_store
            .agent_task_owes_reply(&current)
            .unwrap_or(false)
    }

    fn notify_owner_of_failed_turn(
        &self,
        task: &AgentTaskExecution,
        prompt: &str,
        name: &str,
        reason: &str,
        dedupe_open: bool,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&task.room_id)?;
        let owner = session.owner_user_id().to_owned();
        let now_ms = crate::session::unix_epoch_ms();
        if dedupe_open
            && !self
                .owned
                .durable_state_store
                .open_person_notice_ids_for_agent(
                    &owner,
                    &task.room_id,
                    &task.agent_id,
                    TURN_FAILED_NOTICE_PREFIX,
                    now_ms,
                )?
                .is_empty()
        {
            return Ok(());
        }
        self.owned.durable_state_store.record_person_notice(
            crate::durable_state::StoredNotice {
                card_id: format!("{TURN_FAILED_NOTICE_PREFIX}{prompt}"),
                owner_user_id: owner,
                session_id: task.room_id.clone(),
                agent_id: task.agent_id.clone(),
                title: format!("{name} stopped"),
                body: Some(reason.to_owned()),
                link: None,
                priority: crate::local::PersonInboxPriority::High,
                created_at_ms: now_ms,
                read: false,
                seen_at_ms: None,
                folded: 0,
            },
        )?;
        self.record_person_inbox_change();
        Ok(())
    }
}

fn one_line_plain_reason(reason: &str) -> String {
    let cleaned = crate::terminal::public_task_failure_reason(reason);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "provider error".to_owned()
    } else {
        trimmed.to_owned()
    }
}
