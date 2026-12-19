//! Row 1272: a turn the kernel ended in failure (never a person's Stop) is told at once, so nobody
//! sits idle waiting on it. A child's parent hears it through `child_finished`. An agent without a
//! parent tells the agents on this kernel whose messages started the turn, with one urgent
//! `message_turn_failed` each; when no agent is told and no owner card stands for the task, the
//! Room owner's Inbox gets a notice. The Room's own notice is written with the task's settlement.
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, AgentTaskExecution, ExecutionState};
use crate::provider::TurnOutcome;

/// The inbox kind a sender gets when the turn its message started failed.
pub(super) const MESSAGE_TURN_FAILED: &str = "message_turn_failed";

impl KernelRuntimeState {
    /// Why the turn stopped, in the words the Room and every told party read.
    pub(super) fn failed_turn_reason(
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
    pub(super) async fn tell_failed_turn(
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
        let has_parent = agent
            .parent_agent_id()
            .and_then(|parent| self.owned.agent_store.get_agent(parent).ok())
            .is_some_and(|parent| !parent.archived());
        if has_parent {
            return Ok(());
        }
        let name = self.agent_notice_name(&task.agent_id);
        let mut told = false;
        let occurrence = format!("turn-failed-{}", prompt.id());
        for (room, sender, sequences) in self.turn_starters(task, prompt.id())? {
            told = true;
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
            event.urgent = true;
            self.owned
                .durable_state_store
                .agent_lifecycle(ledger::Operation::Occur(event))?;
            if let Err(error) = Box::pin(self.deliver_agent_inbox(&room, &sender)).await {
                tracing::warn!(%error, room_id=%room, agent_id=%sender,
                    "row 1272: a failed turn's sender is woken by the periodic delivery sweep");
            }
        }
        // A blocked task's owner card already asks the person, and an active call's failure
        // already hands the call over with its own plain-word Inbox notice.
        let active_call_failed = self
            .owned
            .calls
            .active_agent_call_of(&task.room_id, &task.agent_id)
            .is_some_and(|(_, conversation)| {
                conversation.has_agent_failed() || conversation.is_retrying_turn()
            });
        if !told && changed && task.state != ExecutionState::Blocked && !active_call_failed {
            self.notify_owner_of_failed_turn(task, prompt.id(), &name, reason)?;
        }
        Ok(())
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

    fn notify_owner_of_failed_turn(
        &self,
        task: &AgentTaskExecution,
        prompt: &str,
        name: &str,
        reason: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&task.room_id)?;
        self.owned.durable_state_store.record_person_notice(
            crate::durable_state::StoredNotice {
                card_id: format!("turn_failed_{prompt}"),
                owner_user_id: session.owner_user_id().to_owned(),
                session_id: task.room_id.clone(),
                agent_id: task.agent_id.clone(),
                title: format!("{name} stopped"),
                body: Some(reason.to_owned()),
                link: None,
                priority: crate::local::PersonInboxPriority::High,
                created_at_ms: crate::session::unix_epoch_ms(),
                read: false,
                seen_at_ms: None,
                folded: 0,
            },
        )?;
        self.record_person_inbox_change();
        Ok(())
    }
}
