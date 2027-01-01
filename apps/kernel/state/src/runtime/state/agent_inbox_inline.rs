//! The wake prompt carries the text of the events it wakes the agent for, so an
//! agent that can act on them does not open its inbox first. What does not fit
//! stays in the inbox behind the counts-and-kinds pointer.
use super::agent_inbox_wake_text::{arrival_suffix, event_label, kind_label, wake_text};
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, InboxEvent};

/// One event's quoted text never exceeds this many characters: an answer of
/// `EVENT_ANSWER_CHARS` fits as JSON, with its event's own fields.
const BODY_LIMIT: usize = 2 * ledger::answer_excerpt::EVENT_ANSWER_CHARS + 1_000;
/// All quoted text of one wake never exceeds this many characters.
const TEXT_LIMIT: usize = 18_000;
/// The beginnings of the events that did not fit: of one, and of all in one wake.
const BEGINNING_LIMIT: usize = 400;
const BEGINNINGS_LIMIT: usize = 2_000;
/// Events that did not fit and are named one by one.
const NAMED_LIMIT: usize = 20;
const REPLY_RULE: &str =
    "If this request started your turn, your final answer goes back to the sender.";

pub struct InlineWake {
    pub text: String,
    /// The events whose text is in `text`: the agent was shown them.
    pub shown: Vec<u64>,
}

/// What the agent reads of an event: a message is its text, any other event its payload.
/// A `child_finished` or `message_turn_failed` notice with a `note` leads with that single
/// plain line before the JSON, and drops the duplicate field from the JSON body so there is
/// never a second line for it.
fn body(event: &InboxEvent) -> String {
    if event.kind == "message" {
        if let Some(message) = event.payload["message"].as_str() {
            return message.to_owned();
        }
    }
    if event.kind == ledger::MESSAGE_DELIVERED {
        if let Some(summary) = event.payload["summary"].as_str() {
            return summary.to_owned();
        }
    }
    let mut payload = ledger::work_payload(event.payload.clone());
    let top_note = if matches!(
        event.kind.as_str(),
        "child_finished" | super::failed_turn_told::MESSAGE_TURN_FAILED
    ) {
        payload
            .as_object_mut()
            .and_then(|fields| fields.remove("note"))
            .and_then(|value| value.as_str().map(str::trim).map(str::to_owned))
            .filter(|note| !note.is_empty())
    } else {
        None
    };
    if let Some(fields) = payload.as_object_mut() {
        fields.remove("attachments");
    }
    match top_note {
        Some(note) => format!("{note}\n{payload}"),
        None => payload.to_string(),
    }
}

/// The text another agent wrote in `event`, without the kernel's fields around it.
fn agent_text(event: &InboxEvent) -> Option<&str> {
    match event.kind.as_str() {
        "message" => event.payload["message"].as_str(),
        _ => event.payload["public_answer"]["excerpt"].as_str(),
    }
}

/// A named reply arrives as the message and as the outcome of the request: a wake that already
/// quotes the message does not carry the same text again.
fn same_reply_shown<'a>(event: &InboxEvent, shown: &[&'a InboxEvent]) -> Option<&'a InboxEvent> {
    if !ledger::replies::is_reply_outcome(&event.occurrence_id) {
        return None;
    }
    let text = agent_text(event)?;
    let sender = event.payload["public_answer"]["agent_id"].as_str()?;
    shown.iter().copied().find(|message| {
        message.kind == "message"
            && message.source_id == sender
            && agent_text(message).is_some_and(|message| message.trim_end().ends_with(text))
    })
}

fn quoted(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl KernelRuntimeState {
    /// The exact room command a holder runs to answer or pass an open `child_decision` event.
    pub fn child_decision_action_guidance(
        &self,
        room: &str,
        event: &InboxEvent,
        sender_room: Option<&str>,
    ) -> String {
        let Some(id) = event
            .payload
            .get("interaction_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return " It stays open until you answer or pass the decision.".to_owned();
        };
        let answer_arg = if event.payload["text_allowed"].as_bool() == Some(true) {
            "<choice|text>"
        } else {
            "<choice>"
        };
        let card_room = self
            .owned
            .pending_interactions
            .write()
            .get(id)
            .map(|pending| pending.session_id.clone())
            .or_else(|| {
                event
                    .payload
                    .get("room_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| sender_room.map(str::to_owned));
        let answer_command = match card_room.as_deref() {
            Some(other) if !other.is_empty() && other != room => {
                format!("agent answer {id} {answer_arg} --room {other}")
            }
            _ => format!("agent answer {id} {answer_arg}"),
        };
        format!(
            " It stays open until you answer or pass it via chariox.room.run_command: `{answer_command}`, or `agent pass {id}` to pass it up."
        )
    }

    /// The events whose text did not fit, each with its sender; what an agent wrote also with its
    /// beginning and its length.
    fn left_in_inbox(
        &self,
        room: &str,
        reader: &crate::agent::AgentInstance,
        left: &[&InboxEvent],
    ) -> String {
        let mut text = String::from("\n\nNot shown here (chariox.events.inbox with its sequence reads one whole); lines starting with > are quoted:");
        let mut beginnings = 0;
        for event in left.iter().take(NAMED_LIMIT) {
            let sender = self.event_sender(room, reader, event);
            text.push_str(&format!(
                "\n- event {} ({}) from {}",
                event.sequence,
                kind_label(&event.kind),
                sender.name
            ));
            let Some(written) = agent_text(event).map(str::trim).filter(|t| !t.is_empty()) else {
                continue;
            };
            text.push_str(&format!(", {} characters", written.chars().count()));
            if beginnings + BEGINNING_LIMIT > BEGINNINGS_LIMIT {
                continue;
            }
            let beginning: String = written.chars().take(BEGINNING_LIMIT).collect();
            beginnings += beginning.chars().count();
            let more = if beginning.len() < written.len() {
                " …"
            } else {
                ""
            };
            text.push_str(&format!(", begins:\n{}{more}", quoted(&beginning)));
        }
        if left.len() > NAMED_LIMIT {
            text.push_str(&format!("\n- and {} more", left.len() - NAMED_LIMIT));
        }
        text
    }

    /// `after` is the sequence the agent's inbox read starts behind.
    pub fn inline_wake(
        &self,
        room: &str,
        agent: &str,
        lead: &InboxEvent,
        batch: &[InboxEvent],
        after: u64,
    ) -> Result<InlineWake, DaemonError> {
        let mut wake = self.render_wake(room, agent, lead, batch, after)?;
        if self.owned.sudo_work_task(room, agent).is_none() {
            self.include_quiet_notices(
                room,
                agent,
                lead.sequence,
                &mut wake.text,
                &mut wake.shown,
            )?;
        }
        Ok(wake)
    }

    /// Summaries only mark the original notices shown after admission succeeds.
    /// Keep each answer open for an explicit inbox read and acknowledgement.
    pub(super) fn include_quiet_notices(
        &self,
        room: &str,
        agent: &str,
        before: u64,
        text: &mut String,
        shown: &mut Vec<u64>,
    ) -> Result<(), DaemonError> {
        let mut by_sender = std::collections::BTreeMap::<String, (String, Vec<u64>)>::new();
        let mut after = 0;
        while after < before.saturating_sub(1) {
            let page = self.owned.durable_state_store.agent_unread_inbox(
                room,
                agent,
                after,
                before - 1,
                None,
            )?;
            let full = page.len() == ledger::INBOX_PAGE;
            for row in page {
                after = row.sequence;
                if !row.quiet_notice() {
                    continue;
                }
                let (latest, sequences) = by_sender.entry(row.source_id.clone()).or_default();
                *latest = row.payload["wake_summary"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{}: message delivered", row.source_id));
                sequences.push(row.sequence);
            }
            if !full {
                break;
            }
        }
        if by_sender.is_empty() {
            return Ok(());
        }
        text.push_str(
            "

Earlier notices in your inbox (quoted). Read each original with chariox.events.inbox.",
        );
        let mut remaining = BEGINNINGS_LIMIT;
        for (latest, sequences) in by_sender.into_values() {
            let n = sequences.len();
            let noun = if n == 1 { "notice" } else { "notices" };
            let line = format!(
                "
> {latest} ({n} {noun}, latest event {})",
                sequences[n - 1]
            );
            if line.len() > remaining {
                text.push_str(
                    "
More notices remain in the inbox.",
                );
                break;
            }
            remaining -= line.len();
            text.push_str(&line);
            shown.extend(sequences);
        }
        Ok(())
    }

    fn render_wake(
        &self,
        room: &str,
        agent: &str,
        lead: &InboxEvent,
        batch: &[InboxEvent],
        after: u64,
    ) -> Result<InlineWake, DaemonError> {
        let reader = self.owned.agent_store.get_agent(agent)?;
        let events: Vec<&InboxEvent> = std::iter::once(lead).chain(batch).collect();
        let mut blocks = Vec::new();
        let mut used = 0;
        for event in &events {
            let text = match same_reply_shown(event, &events[..blocks.len()]) {
                Some(message) => {
                    let mut short = (*event).clone();
                    short.payload["public_answer"]["excerpt"] =
                        format!("The text of event {} above.", message.sequence).into();
                    body(&short)
                }
                None => body(event),
            };
            let sender = self.event_sender(room, &reader, event);
            let mut block = format!(
                "Event {} ({}{}). {}",
                event.sequence,
                event_label(event),
                arrival_suffix(event.arrived_at_ms),
                sender.relation.guidance(&sender.name)
            );
            if matches!(
                event.kind.as_str(),
                "child_finished" | "peer_event" | "child_blocked"
            ) {
                if let Some(summary) = event.payload["wake_summary"].as_str() {
                    block.push_str(&format!(" {summary}."));
                }
            }
            if event.kind == "message" && !event.reply_requested {
                if let Some(route) = sender.reply_route(room, event) {
                    block.push_str(&format!(
                        " To answer it, call chariox.send_agent_message with {route}."
                    ));
                }
            }
            if ledger::needs_answer(event) {
                block.push_str(&self.child_decision_action_guidance(room, event, sender.room_id()));
            } else if event.needs_handling() {
                block.push_str(&format!(
                    " It stays open until you settle it: chariox.events.ack with sequence {}, handled true once you dealt with it.",
                    event.sequence
                ));
            }
            block.push('\n');
            block.push_str(&quoted(&text));
            if text.chars().count() > BODY_LIMIT || used + block.chars().count() > TEXT_LIMIT {
                break;
            }
            used += block.chars().count();
            blocks.push(block);
        }
        let inlined = blocks.len();
        if inlined == 0 {
            return Ok(InlineWake {
                text: format!(
                    "{}{}",
                    wake_text(lead, batch, after),
                    self.left_in_inbox(room, &reader, &events)
                ),
                shown: Vec::new(),
            });
        }
        let noun = if inlined == 1 { "event" } else { "events" };
        let mut text = format!(
            "Inbox: {inlined} new {noun}; lines starting with > are quoted from {}.\n\n{}",
            if inlined == 1 { "it" } else { "them" },
            blocks.join("\n\n")
        );
        if lead.reply_requested {
            text.push_str("\n\n");
            text.push_str(REPLY_RULE);
        }
        if let Some((rest_lead, rest)) = events[inlined..].split_first() {
            let rest: Vec<InboxEvent> = rest.iter().map(|event| (*event).clone()).collect();
            text.push_str("\n\n");
            text.push_str(&wake_text(rest_lead, &rest, after));
            text.push_str(&self.left_in_inbox(room, &reader, &events[inlined..]));
        }
        Ok(InlineWake {
            text,
            shown: events[..inlined].iter().map(|e| e.sequence).collect(),
        })
    }
}
