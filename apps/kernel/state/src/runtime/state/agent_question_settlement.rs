// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Automatic settlement of answered blocked-task Question cards.
//!
//! Only blocked-task Question cards (`ExecutionState::Blocked` + `TaskOwnerAction::Question`,
//! excluding human-control waits and tasks with unfinished goals/obligations) are eligible.
//! Secret, payment, Vault, sudo, passkey, sign-in, and all other cards are never touched.
use super::agent_task_owner_interactions::question_card_id;
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, ExecutionState, Operation, Outcome, TaskOwnerAction,
};
use std::collections::{BTreeMap, BTreeSet};

const QUESTION_PREVIEW_CHARS: usize = 48;

/// Who sent the message that may answer an agent's open Question card.
#[derive(Debug, Clone, Copy)]
pub enum QuestionAnswerSource<'a> {
    Person {
        text: &'a str,
        source_key: Option<&'a str>,
    },
    AgentMessage {
        sender_agent_id: &'a str,
        text: &'a str,
        source_key: Option<&'a str>,
    },
}

impl<'a> QuestionAnswerSource<'a> {
    fn text(self) -> &'a str {
        match self {
            Self::Person { text, .. } | Self::AgentMessage { text, .. } => text,
        }
    }

    fn source_key(self) -> Option<&'a str> {
        match self {
            Self::Person { source_key, .. } | Self::AgentMessage { source_key, .. } => source_key,
        }
    }

    fn settled_reason(self) -> &'static str {
        match self {
            Self::Person { .. } => "The owner answered the question in a message",
            Self::AgentMessage { .. } => "The asked agent answered the question in a message",
        }
    }
}

/// Result of checking whether an incoming message answered an agent's open Question cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionSettlementOutcome {
    /// No open Question card matched this sender.
    None,
    /// One card was unambiguously answered and settled.
    Settled(Vec<String>),
    /// Multiple open Question cards matched this sender and none was uniquely named.
    /// Each entry is `(card_id, short_question_preview)`.
    Ambiguous(Vec<(String, String)>),
}

/// Formats the single short line appended to an agent's turn ONLY when an answer arrived while
/// multiple Question cards of that agent were open and none was uniquely named.
pub fn format_ambiguous_open_questions_line(open: &[(String, String)]) -> String {
    let items = open
        .iter()
        .map(|(id, preview)| format!("{id} (\"{preview}\")"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Open question cards still waiting (close answered ones with `agent withdraw <id>`): {items}."
    )
}

fn question_preview(reason: &str) -> String {
    let cleaned = crate::terminal::public_task_failure_reason(reason);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(QUESTION_PREVIEW_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn contains_word_bounded_number(haystack_lower: &str, prefix: &str, number: u64) -> bool {
    let needle = format!("{prefix}{number}");
    let bytes = haystack_lower.as_bytes();
    let mut offset = 0;
    while let Some(pos) = haystack_lower[offset..].find(&needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

/// True when `text` explicitly names this specific question: by card ID, by task ID (if at least
/// 8 characters), or by `message <seq>` / `Reply to message <seq>` matching a `child_decision`
/// inbox sequence sent to the answering agent for this card.
fn message_names_question(
    text: &str,
    card_id: &str,
    task_id: &str,
    decision_sequences: &[u64],
) -> bool {
    if text.contains(card_id) || (task_id.len() >= 8 && text.contains(task_id)) {
        return true;
    }
    if decision_sequences.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    decision_sequences
        .iter()
        .any(|seq| contains_word_bounded_number(&lower, "message ", *seq))
}

impl KernelRuntimeOwnedState {
    fn is_auto_settleable_question(&self, task: &AgentTaskExecution) -> Result<bool, DaemonError> {
        Ok(task.state == ExecutionState::Blocked
            && task.owner_action == Some(TaskOwnerAction::Question)
            && !task.owns_unfinished_work()
            && !super::agent_task_human_control_wait::describes_human_control_wait(&task.reason)
            && self.blocked_task_is_open(task)?
            && !self
                .durable_state_store
                .task_card_is_dismissed(&task.task_id, task.blocked_revision)?)
    }

    /// Returns `(was_asked, decision_sequences_for_sender)` for `sender_agent_id` on `task`'s
    /// Question card. An agent was asked if it currently holds the card (in memory or in durable
    /// `decision_holders`), or — when no holder has been recorded yet — if it received a
    /// `child_decision` for this card or is the asking agent's `parent_agent_id`.
    fn agent_was_asked_for_question(
        &self,
        task: &AgentTaskExecution,
        sender_agent_id: &str,
    ) -> Result<(bool, Vec<u64>), DaemonError> {
        let card_id = question_card_id(task);
        let active_holder = self
            .pending_interactions
            .write()
            .get(&card_id)
            .map(|pending| pending.holder.clone());
        let current_holder_is_sender = if let Some(holder) = active_holder.as_ref() {
            match holder {
                super::DecisionHolder::User => return Ok((false, Vec::new())),
                super::DecisionHolder::Agent(holder_id) if holder_id != sender_agent_id => {
                    return Ok((false, Vec::new()));
                }
                super::DecisionHolder::Agent(_) => true,
            }
        } else if let Some(stored) = self.durable_state_store.decision_holder(&card_id)? {
            match stored.holder_agent_id.as_deref() {
                Some(holder_id) if holder_id == sender_agent_id => true,
                _ => return Ok((false, Vec::new())),
            }
        } else {
            false
        };
        let holders = self
            .durable_state_store
            .child_decision_holders_for_card(&card_id)?;
        let sequences: Vec<u64> = holders
            .into_iter()
            .filter_map(|(holder, seq)| (holder == sender_agent_id).then_some(seq))
            .collect();
        if !sequences.is_empty() || current_holder_is_sender {
            return Ok((true, sequences));
        }
        let is_parent = self
            .agent_store
            .get_agent(&task.agent_id)
            .ok()
            .and_then(|agent| agent.parent_agent_id().map(str::to_owned))
            .is_some_and(|parent| parent == sender_agent_id);
        Ok((is_parent, Vec::new()))
    }

    fn match_question_candidates<'a>(
        &self,
        open: &'a [AgentTaskExecution],
        source: QuestionAnswerSource<'_>,
    ) -> Result<Vec<(&'a AgentTaskExecution, Vec<u64>)>, DaemonError> {
        let mut matched = Vec::new();
        for task in open {
            match source {
                QuestionAnswerSource::Person { .. } => {
                    matched.push((task, Vec::new()));
                }
                QuestionAnswerSource::AgentMessage {
                    sender_agent_id, ..
                } => {
                    let (was_asked, seqs) =
                        self.agent_was_asked_for_question(task, sender_agent_id)?;
                    if was_asked {
                        matched.push((task, seqs));
                    }
                }
            }
        }
        Ok(matched)
    }

    /// Selects the uniquely answered question (if any) from `open` for `source`.
    fn resolve_question_match<'a>(
        &self,
        open: &'a [AgentTaskExecution],
        source: QuestionAnswerSource<'_>,
    ) -> Result<Result<Option<&'a AgentTaskExecution>, Vec<(String, String)>>, DaemonError> {
        let candidates = self.match_question_candidates(open, source)?;
        if candidates.is_empty() {
            return Ok(Ok(None));
        }
        let text = source.text();
        if candidates.len() == 1 {
            let (task, seqs) = &candidates[0];
            let card = question_card_id(task);
            // If the message explicitly names a different `work-blocked-...` card, it does not
            // answer this unrelated open question.
            if text.contains(crate::session::BLOCKED_TASK_DECISION_PREFIX)
                && !message_names_question(text, &card, &task.task_id, seqs)
            {
                return Ok(Ok(None));
            }
            return Ok(Ok(Some(*task)));
        }
        let named: Vec<&AgentTaskExecution> = candidates
            .iter()
            .filter_map(|(task, seqs)| {
                let card = question_card_id(task);
                message_names_question(text, &card, &task.task_id, seqs).then_some(*task)
            })
            .collect();
        if named.len() == 1 {
            return Ok(Ok(Some(named[0])));
        }
        let previews = candidates
            .into_iter()
            .map(|(task, _)| (question_card_id(task), question_preview(&task.reason)))
            .collect();
        Ok(Err(previews))
    }

    fn apply_question_settlement(
        &self,
        task: &AgentTaskExecution,
        reason: &str,
        source_key: Option<&str>,
    ) -> Result<bool, DaemonError> {
        let Outcome::Task(updated) =
            self.durable_state_store
                .agent_lifecycle(Operation::SettleAnsweredQuestion {
                    room: task.room_id.clone(),
                    task: task.task_id.clone(),
                    blocked_revision: task.blocked_revision,
                    reason: reason.to_owned(),
                    source_key: source_key.map(str::to_owned),
                })?
        else {
            return Ok(false);
        };
        Ok(updated.state != ExecutionState::Blocked)
    }
    fn attachment_is_not_a_persons(&self, attachment_id: &str) -> bool {
        crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id)
            || attachment_id.starts_with("agent-message-")
            || crate::session::is_not_a_persons_client(attachment_id)
            || self
                .attachment_store
                .get_attachment(attachment_id)
                .ok()
                .is_some_and(|att| crate::session::is_not_a_persons_client(att.client_id()))
    }

    pub fn prompt_is_from_person(&self, prompt: &crate::session::PromptQueueItem) -> bool {
        prompt.writer() == Some(crate::session::PromptWriter::Person)
            && !is_non_person_prompt_id(prompt.id())
            && !self.attachment_is_not_a_persons(prompt.source_attachment_id())
    }

    fn is_person_history_prompt(&self, entry: &crate::history::SessionHistoryEntry) -> bool {
        if entry.kind != crate::history::SessionHistoryEntryKind::UserPrompt {
            return false;
        }
        if entry.prompt_origin != Some(crate::session::PromptOrigin::Chariox) {
            return false;
        }
        if entry.prompt_author.is_some() {
            return false;
        }
        if entry
            .merge_key
            .as_deref()
            .is_some_and(|key| is_non_person_prompt_id(prompt_id_from_history_merge_key(key)))
        {
            return false;
        }
        if entry
            .source_attachment_id
            .as_deref()
            .is_some_and(|att| self.attachment_is_not_a_persons(att))
        {
            return false;
        }
        true
    }
}

fn prompt_id_from_history_merge_key(key: &str) -> &str {
    key.strip_prefix(crate::history::STARTED_PROMPT_MERGE_KEY_PREFIX)
        .or_else(|| key.strip_prefix(crate::history::STEERING_PROMPT_MERGE_KEY_PREFIX))
        .or_else(|| key.strip_prefix(crate::history::RESUMED_PROMPT_MERGE_KEY_PREFIX))
        .unwrap_or(key)
}

fn is_non_person_prompt_id(id: &str) -> bool {
    id.starts_with("agent-event-")
        || id.starts_with("task-correction-")
        || id.starts_with("phone-call-")
        || id.starts_with("pending-draft:")
        || crate::session::is_internal_prompt_echo_id(id)
}

impl KernelRuntimeState {
    /// Read-only check used when formatting a delivered turn prompt: returns the list of open
    /// Question cards ONLY when `> 1` open Question cards match `source` and none is uniquely
    /// named. Never mutates task state, so a message already settled on arrival cannot double-settle.
    pub fn ambiguous_open_questions_for_message(
        &self,
        room: &str,
        agent_id: &str,
        source: QuestionAnswerSource<'_>,
    ) -> Result<Option<Vec<(String, String)>>, DaemonError> {
        let mut open = Vec::new();
        for task in self
            .owned
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
        {
            if self.owned.is_auto_settleable_question(&task)? {
                open.push(task);
            }
        }
        if open.len() < 2 {
            return Ok(None);
        }
        open.sort_by(|a, b| {
            a.last_progress_at_ms
                .cmp(&b.last_progress_at_ms)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        match self.owned.resolve_question_match(&open, source)? {
            Err(ambiguous) => Ok(Some(ambiguous)),
            Ok(_) => Ok(None),
        }
    }

    /// Checks whether an incoming message (from the person or another agent) answers an open
    /// blocked-task Question card of `agent_id`. If unambiguous, settles the task and closes its
    /// card everywhere. If multiple matching cards are open and none is uniquely named, returns
    /// `Ambiguous` so the caller can add the one-line `agent withdraw` note to the turn.
    pub async fn settle_answered_questions_for_message(
        &self,
        room: &str,
        agent_id: &str,
        source: QuestionAnswerSource<'_>,
    ) -> Result<QuestionSettlementOutcome, DaemonError> {
        let mut open = Vec::new();
        for task in self
            .owned
            .durable_state_store
            .agent_unfinished_tasks(room, Some(agent_id))?
        {
            if self.owned.is_auto_settleable_question(&task)? {
                open.push(task);
            }
        }
        if open.is_empty() {
            return Ok(QuestionSettlementOutcome::None);
        }
        open.sort_by(|a, b| {
            a.last_progress_at_ms
                .cmp(&b.last_progress_at_ms)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        match self.owned.resolve_question_match(&open, source)? {
            Ok(None) => Ok(QuestionSettlementOutcome::None),
            Ok(Some(target)) => {
                let card_id = question_card_id(target);
                if self.owned.apply_question_settlement(
                    target,
                    source.settled_reason(),
                    source.source_key(),
                )? {
                    self.retract_stale_task_owner_interactions(room).await;
                    let _ = self.owned.session_snapshot(room);
                    return Ok(QuestionSettlementOutcome::Settled(vec![card_id]));
                }
                Ok(QuestionSettlementOutcome::None)
            }
            Err(ambiguous) => {
                if let Some(key) = source.source_key() {
                    self.owned
                        .durable_state_store
                        .record_consumed_question_answer_key(room, agent_id, key)?;
                }
                Ok(QuestionSettlementOutcome::Ambiguous(ambiguous))
            }
        }
    }

    /// Replays open blocked-task Question cards chronologically against subsequent person prompts
    /// and asked-agent `message` events using the exact same rule as live arrival. Settles cards
    /// left over from before an upgrade or restart without deleting anything from history.
    pub async fn settle_leftover_answered_questions(&self) -> Result<(), DaemonError> {
        let tasks = self.owned.durable_state_store.agent_tasks_to_sweep()?;
        let mut by_agent: BTreeMap<(String, String), Vec<AgentTaskExecution>> = BTreeMap::new();
        for task in tasks {
            if self.owned.is_auto_settleable_question(&task)? {
                by_agent
                    .entry((task.room_id.clone(), task.agent_id.clone()))
                    .or_default()
                    .push(task);
            }
        }
        if by_agent.is_empty() {
            return Ok(());
        }
        let mut rooms_changed = BTreeSet::new();
        for ((room, agent_id), mut remaining) in by_agent {
            remaining.sort_by(|a, b| {
                a.last_progress_at_ms
                    .cmp(&b.last_progress_at_ms)
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            let min_ts = remaining.first().map_or(0, |task| task.last_progress_at_ms);

            let mut consumed = self
                .owned
                .durable_state_store
                .consumed_question_answer_keys(&room, &agent_id)?;
            enum ReplaySource {
                Person {
                    text: String,
                    key: String,
                },
                Agent {
                    sender: String,
                    text: String,
                    key: String,
                },
            }
            let mut events: Vec<(u64, u64, ReplaySource)> = Vec::new();
            for msg in self
                .owned
                .durable_state_store
                .agent_inbox_messages_for(&room, &agent_id)?
            {
                let key = format!("inbox:{}", msg.sequence);
                if consumed.contains(&key) {
                    continue;
                }
                let ts = msg.arrived_at_ms.unwrap_or(0);
                if ts <= min_ts {
                    continue;
                }
                let text = msg
                    .payload
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                events.push((
                    ts,
                    msg.sequence,
                    ReplaySource::Agent {
                        sender: msg.source_id,
                        text,
                        key,
                    },
                ));
            }
            let open_prompt_ids: BTreeSet<String> = remaining
                .iter()
                .map(|task| task.prompt_id.clone())
                .collect();
            if let Ok(history) = self
                .owned
                .operational_history_store
                .load_session_history_entries(&room, Some(&agent_id))
            {
                for entry in history {
                    let is_own_prompt = entry.merge_key.as_deref().is_some_and(|key| {
                        open_prompt_ids.contains(prompt_id_from_history_merge_key(key))
                    });
                    if entry.timestamp_ms > min_ts
                        && !is_own_prompt
                        && self.owned.is_person_history_prompt(&entry)
                    {
                        let key = entry
                            .merge_key
                            .as_deref()
                            .map(|k| format!("prompt:{}", prompt_id_from_history_merge_key(k)))
                            .unwrap_or_else(|| format!("history-ts:{}", entry.timestamp_ms));
                        if consumed.contains(&key) {
                            continue;
                        }
                        events.push((
                            entry.timestamp_ms,
                            0,
                            ReplaySource::Person {
                                text: entry.text,
                                key,
                            },
                        ));
                    }
                }
            }
            events.sort_by_key(|(ts, seq, _)| (*ts, *seq));

            for (ts, _, source) in &events {
                if remaining.is_empty() {
                    break;
                }
                let eligible: Vec<AgentTaskExecution> = remaining
                    .iter()
                    .filter(|task| task.last_progress_at_ms < *ts)
                    .cloned()
                    .collect();
                if eligible.is_empty() {
                    continue;
                }
                let answer_source = match source {
                    ReplaySource::Person { text, key } => QuestionAnswerSource::Person {
                        text,
                        source_key: Some(key),
                    },
                    ReplaySource::Agent { sender, text, key } => {
                        QuestionAnswerSource::AgentMessage {
                            sender_agent_id: sender,
                            text,
                            source_key: Some(key),
                        }
                    }
                };
                match self
                    .owned
                    .resolve_question_match(&eligible, answer_source)?
                {
                    Ok(Some(target)) => {
                        let settled_id = target.task_id.clone();
                        if self.owned.apply_question_settlement(
                            target,
                            answer_source.settled_reason(),
                            answer_source.source_key(),
                        )? {
                            if let Some(key) = answer_source.source_key() {
                                consumed.insert(key.to_owned());
                            }
                            remaining.retain(|task| task.task_id != settled_id);
                            rooms_changed.insert(room.clone());
                        }
                    }
                    Err(_ambiguous) => {
                        if let Some(key) = answer_source.source_key() {
                            self.owned
                                .durable_state_store
                                .record_consumed_question_answer_key(&room, &agent_id, key)?;
                            consumed.insert(key.to_owned());
                        }
                    }
                    Ok(None) => {}
                }
            }
        }
        for room in rooms_changed {
            self.retract_stale_task_owner_interactions(&room).await;
            let _ = self.owned.session_snapshot(&room);
        }
        Ok(())
    }
}
