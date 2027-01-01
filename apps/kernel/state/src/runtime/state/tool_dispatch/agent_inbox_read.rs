//! The inbox tools: what an agent reads after a short wake, and how it acks.
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, InboxEvent, Operation};
use crate::runtime::state::agent_inbox_sender::SenderRelation;
use crate::runtime::state::decision_holder::DecisionHolder;
use std::ops::ControlFlow;

/// Events one read returns unless the agent asks for another count.
const READ_LIMIT_DEFAULT: usize = 16;
const READ_LIMIT_MAX: usize = 64;
/// One read returns at most this many bytes of a payload; the rest is read with `offset`.
pub const PAYLOAD_LIMIT: usize = 16 * 1024;
const SUMMARY_LIMIT: usize = 160;
const READING_NOTICE: &str = "Each event says who sent it (source.relation) and what that means for you (guidance). Follow the guidance of each event.";

/// Outcome of checking whether a `child_decision` inbox row is still open for its card and tenure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecisionOpen {
    Open,
    Closed,
    /// Durable holder lookup failed during the pre-recovery window: never expire, defer delivery.
    Unknown,
}

/// One window of an event's payload: the whole payload when it fits, otherwise the next
/// `PAYLOAD_LIMIT` bytes of its JSON text from `offset`.
pub struct PayloadWindow {
    pub value: serde_json::Value,
    /// Bytes of the whole payload's JSON text.
    pub total: usize,
    /// Where the next window starts; `None` when this one reaches the end.
    pub next_offset: Option<usize>,
}

pub fn payload_window(
    payload: &serde_json::Value,
    offset: usize,
) -> Result<PayloadWindow, DaemonError> {
    let text = payload.to_string();
    if offset == 0 && text.len() <= PAYLOAD_LIMIT {
        return Ok(PayloadWindow {
            value: payload.clone(),
            total: text.len(),
            next_offset: None,
        });
    }
    if offset > text.len() || !text.is_char_boundary(offset) {
        return Err(ledger::error(
            "offset is not a position in this payload: use the next_offset of the previous read",
        ));
    }
    let mut end = (offset + PAYLOAD_LIMIT).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(PayloadWindow {
        value: serde_json::Value::String(text[offset..end].to_owned()),
        total: text.len(),
        next_offset: (end < text.len()).then_some(end),
    })
}

/// The sender of an inbox event: what the tree says it is and the name the reader sees.
pub struct EventSender {
    agent: Option<crate::agent::AgentInstance>,
    remote: Option<crate::transport::relay_peer::PeerAgentStamp>,
    kind: &'static str,
    alias: Option<String>,
    pub name: String,
    pub relation: SenderRelation,
}

impl EventSender {
    pub fn room_id(&self) -> Option<&str> {
        self.agent
            .as_ref()
            .map(|agent| agent.session_id())
            .or_else(|| self.remote.as_ref().map(|stamp| stamp.room_id.as_str()))
    }

    /// What `chariox.send_agent_message` needs to answer this sender, when its name is not enough:
    /// the sender is in another room or on another kernel.
    pub fn reply_route(&self, room: &str, event: &InboxEvent) -> Option<String> {
        match (&self.agent, &self.remote) {
            (Some(agent), _) if agent.session_id() != room => Some(format!(
                "agent {:?}, room {:?}",
                event.source_id,
                agent.session_id()
            )),
            (None, Some(stamp)) => Some(format!(
                "agent {:?}, room {:?}, kernel {:?}",
                stamp.agent_id, stamp.room_id, stamp.kernel_id
            )),
            _ => None,
        }
    }
}

impl KernelRuntimeState {
    pub fn read_agent_inbox(
        &self,
        room: &str,
        actor: &str,
        turn: Option<ledger::InboxReader>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let after = args["after"].as_u64().unwrap_or(0);
        let limit = args["limit"].as_u64().map_or(READ_LIMIT_DEFAULT, |n| {
            (n as usize).clamp(1, READ_LIMIT_MAX)
        });
        let work = self.owned.sudo_work_task(room, actor);
        let store = &self.owned.durable_state_store;
        if let Some(sequence) = args["sequence"].as_u64() {
            return self.read_inbox_event(room, actor, turn, work.as_deref(), sequence, args);
        }
        let hold_guest = self.is_owner_turn_holding_guest_inbox(room, actor);
        let mut held_guest_sequences = std::collections::BTreeSet::new();
        // `after` only pages: a row at or below it that was never shown is returned again.
        // Page through all unread rows up to `after` so >128 held guest messages never hide
        // an owner-visible unread row behind them or keep `more` permanently true.
        let mut open = Vec::new();
        let mut has_more_visible_unread = false;
        let mut unread_cursor = 0u64;
        if after > 0 {
            loop {
                let raw_unread =
                    store.agent_unread_inbox(room, actor, unread_cursor, after, work.as_deref())?;
                let batch_len = raw_unread.len();
                let last_seq = raw_unread.last().map(|event| event.sequence);
                for event in raw_unread {
                    if hold_guest && self.is_from_a_guests_agent(&event) {
                        held_guest_sequences.insert(event.sequence);
                    } else if open.len() <= limit {
                        open.push(event);
                    } else {
                        has_more_visible_unread = true;
                    }
                }
                if batch_len < ledger::INBOX_PAGE {
                    break;
                }
                let Some(last_seq) = last_seq.filter(|&seq| seq < after) else {
                    break;
                };
                unread_cursor = last_seq;
            }
        }
        store.scan_agent_inbox_open(room, actor, after, work.as_deref(), |event| {
            if ledger::is_open(&event) {
                if hold_guest && self.is_from_a_guests_agent(&event) {
                    held_guest_sequences.insert(event.sequence);
                } else if open.len() <= limit {
                    open.push(event);
                } else {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        })?;
        let reader = self.owned.agent_store.get_agent(actor)?;
        let mut events = Vec::new();
        let mut shown = Vec::new();
        let mut untrusted = false;
        // Leave room for the envelope and its cursor.
        let mut remaining = 60 * 1024;
        for event in open.iter().take(limit) {
            let (row_untrusted, row) = self.inbox_event_view(room, &reader, event, 0)?;
            let bytes = row.to_string().len() + 1;
            if bytes > remaining {
                break;
            }
            remaining -= bytes;
            untrusted |= row_untrusted;
            events.push(row);
            shown.push(event.sequence);
        }
        let more = shown.len() < open.len() || has_more_visible_unread;
        let next_after = shown.last().copied().unwrap_or(after);
        if !shown.is_empty() {
            let reader_task = turn.as_ref().map(|reader| reader.task.clone());
            let payment_approvals: Vec<String> = if reader_task.is_some() {
                open.iter()
                    .take(shown.len())
                    .filter(|event| {
                        event.payload["after_turn"] == true
                            && super::super::vault_use::is_vault_payment_decision(&event.source_id)
                    })
                    .map(|event| event.source_id.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let shown_len = shown.len();
            store.agent_lifecycle(Operation::MarkRead {
                room: room.into(),
                agent: actor.into(),
                sequences: shown,
                reader: turn,
            })?;
            self.publish_messages_read(room, actor);
            self.wake_delayed_message_senders(
                room,
                open.iter()
                    .take(shown_len)
                    .filter(|event| event.state == "pending" || event.state == "accepted"),
            );
            if let Some(reader_task) = reader_task.as_deref() {
                if !payment_approvals.is_empty() {
                    self.owned
                        .bind_vault_payment_grants_for_delivery(
                            actor,
                            &payment_approvals,
                            reader_task,
                        )
                        .commit();
                }
            }
        }
        let guest_messages_waiting = held_guest_sequences.len();
        let notice = if guest_messages_waiting > 0 {
            let word = if guest_messages_waiting == 1 {
                "1 message from a guest is"
            } else {
                "Messages from a guest are"
            };
            format!(
                "{READING_NOTICE} {word} waiting ({guest_messages_waiting}) for a guest turn and omitted from this page."
            )
        } else {
            READING_NOTICE.to_string()
        };
        let mut response = serde_json::json!({
            "untrusted": untrusted,
            "notice": notice,
            "next_after": next_after,
            "more": more,
            "events": events,
        });
        if guest_messages_waiting > 0 {
            response["guest_messages_waiting"] = serde_json::json!(guest_messages_waiting);
        }
        Ok(response)
    }

    fn is_owner_turn_holding_guest_inbox(&self, room: &str, actor: &str) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(actor) else {
            return false;
        };
        if agent.works_for_a_guest() || !self.acts_for_kernel_owner(agent.owner_user_id()) {
            return false;
        }
        self.owned
            .session_store
            .get_session(room)
            .is_ok_and(|session| !self.a_guest_wrote_in_the_turn(&session, actor))
    }

    /// A message released, read, acknowledged or steered in leaves the Room's queue, which only a
    /// snapshot shows: built when the published Room still lists one for this agent.
    pub(crate) fn publish_messages_read(&self, room: &str, agent: &str) {
        let listed = self
            .owned
            .session_projection
            .get_shared(room)
            .is_some_and(|published| {
                published
                    .queued_agent_messages()
                    .iter()
                    .any(|message| message.agent_id == agent)
            });
        if listed {
            self.publish_task_change(room);
        }
    }

    /// One event read by its sequence, whatever its state: the way to read a payload that did
    /// not fit one read, window by window with `offset`.
    fn read_inbox_event(
        &self,
        room: &str,
        actor: &str,
        turn: Option<ledger::InboxReader>,
        work: Option<&str>,
        sequence: u64,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let store = &self.owned.durable_state_store;
        let event = store
            .agent_work_inbox_event(room, actor, sequence, work)?
            .ok_or_else(|| ledger::error("event unavailable in this inbox"))?;
        let reader = self.owned.agent_store.get_agent(actor)?;
        let (row_untrusted, view) = self.inbox_event_view(room, &reader, &event, offset)?;
        self.note_events_read(room, actor, std::iter::once(&event));
        if ledger::is_open(&event) {
            let reader_task = turn.as_ref().map(|reader| reader.task.clone());
            store.agent_lifecycle(Operation::MarkRead {
                room: room.into(),
                agent: actor.into(),
                sequences: vec![sequence],
                reader: turn,
            })?;
            self.publish_messages_read(room, actor);
            if event.state == "pending" || event.state == "accepted" {
                self.wake_delayed_message_senders(room, std::iter::once(&event));
            }
            if let Some(reader_task) = reader_task.as_deref() {
                if event.payload["after_turn"] == true
                    && super::super::vault_use::is_vault_payment_decision(&event.source_id)
                {
                    self.owned
                        .bind_vault_payment_grants_for_delivery(
                            actor,
                            std::slice::from_ref(&event.source_id),
                            reader_task,
                        )
                        .commit();
                }
            }
        }
        Ok(serde_json::json!({
            "untrusted": row_untrusted,
            "notice": READING_NOTICE,
            "next_after": args["after"].as_u64().unwrap_or(0),
            "more": false,
            "events": [view],
        }))
    }

    /// A decision event needs an answer only while its card is open, unexpired, and its agent
    /// holds it: a card another holder (or the user) has now, or one that expired or ended without
    /// an answer (its asker stopped, withdrew it, or the kernel stopped), leaves this agent
    /// nothing to answer, so its event can be acknowledged or retired without waking the agent.
    pub fn decision_open(&self, room: &str, event: &InboxEvent) -> bool {
        !matches!(
            self.owned.decision_open_state(room, event),
            DecisionOpen::Closed
        )
    }
}

impl crate::runtime::state::KernelRuntimeOwnedState {
    pub(crate) fn decision_open_state(&self, room: &str, event: &InboxEvent) -> DecisionOpen {
        if !ledger::needs_answer(event) {
            return DecisionOpen::Closed;
        }
        let Some(card) = event.payload["interaction_id"].as_str() else {
            return DecisionOpen::Open;
        };
        let now_ms = crate::session::unix_epoch_ms();
        if let Ok(Some(wake)) = self.durable_state_store.agent_wake(card) {
            if !matches!(wake.state.as_str(), "starting" | "running")
                || wake.next_due_ms.is_some_and(|deadline| deadline <= now_ms)
            {
                return DecisionOpen::Closed;
            }
        }
        if let Some(pending) = self.pending_interactions.write().get(card) {
            return if pending.holder == DecisionHolder::Agent(event.agent_id.clone())
                && event.occurrence_id
                    == crate::runtime::state::decision_holder::child_decision_occurrence(
                        card,
                        &event.agent_id,
                        pending.holder_tenure,
                    )
                && pending
                    .kernel_operation_deadline
                    .is_none_or(|deadline| std::time::Instant::now() < deadline)
            {
                DecisionOpen::Open
            } else {
                DecisionOpen::Closed
            };
        }
        let card_room = event.payload["room_id"].as_str().unwrap_or(room);
        let active_in_session = self
            .session_store
            .get_session(card_room)
            .is_ok_and(|session| {
                session
                    .active_interactions()
                    .iter()
                    .any(|open| open.id() == card)
            });
        if !active_in_session {
            return DecisionOpen::Closed;
        }
        // Before `driver.recover` repopulates `pending_interactions` after a restart, still gate
        // stale tenures and former holders against the durable holder record while preserving the
        // current occurrence. A read error defers delivery instead of guessing open or closed.
        match self.durable_state_store.decision_holder(card) {
            Ok(Some(stored)) if stored.room_id == card_room && stored.tenure > 0 => {
                if stored.holder_agent_id.as_deref() == Some(event.agent_id.as_str())
                    && event.occurrence_id
                        == crate::runtime::state::decision_holder::child_decision_occurrence(
                            card,
                            &event.agent_id,
                            stored.tenure,
                        )
                {
                    DecisionOpen::Open
                } else {
                    DecisionOpen::Closed
                }
            }
            Ok(_) => DecisionOpen::Open,
            Err(_) => DecisionOpen::Unknown,
        }
    }
}

impl KernelRuntimeState {
    /// Who sent `event`, as far as the agent tree and the peer stamps tell.
    pub fn event_sender(
        &self,
        room: &str,
        reader: &crate::agent::AgentInstance,
        event: &InboxEvent,
    ) -> EventSender {
        let agent = self.owned.agent_store.get_agent(&event.source_id).ok();
        let session = self.owned.session_store.get_session(room).ok();
        let is_run = session.is_some_and(|session| {
            session
                .workflow_runs()
                .iter()
                .any(|run| run.id() == event.source_id)
        });
        // A followed peer on another kernel is named by where it runs there.
        let remote = agent
            .is_none()
            .then(|| match event.kind.as_str() {
                "peer_event" => super::super::peer_source_stamp(&event.source_id),
                "message" => super::super::peer_message_stamp(&event.source_id, &event.payload),
                _ => None,
            })
            .flatten();
        let kind = if agent.is_some() || remote.is_some() {
            "agent"
        } else if is_run {
            "workflow_run"
        } else {
            "source"
        };
        let alias = agent
            .as_ref()
            .map(|agent| agent.alias().unwrap_or(agent.agent_ref()).to_owned());
        let remote_name = remote
            .as_ref()
            .map(|stamp| format!("{}/{}", stamp.kernel_id, stamp.agent_id));
        let name = alias
            .clone()
            .or(remote_name)
            .unwrap_or_else(|| event.source_id.clone());
        let relation = if remote.is_some() {
            SenderRelation::Peer
        } else {
            SenderRelation::of(reader, agent.as_ref(), |id, target| {
                self.owned.agent_store.is_ancestor(id, target)
            })
        };
        EventSender {
            agent,
            remote,
            kind,
            alias,
            name,
            relation,
        }
    }

    fn inbox_event_view(
        &self,
        room: &str,
        reader: &crate::agent::AgentInstance,
        event: &InboxEvent,
        offset: usize,
    ) -> Result<(bool, serde_json::Value), DaemonError> {
        let EventSender {
            agent,
            remote,
            kind: source_kind,
            alias,
            name,
            relation,
        } = self.event_sender(room, reader, event);
        let from_guest = self.is_from_a_guests_agent(event);
        let row_untrusted = from_guest || !relation.is_instruction();
        let name = name.as_str();
        let what = super::super::agent_inbox_wake_text::event_label(event);
        let mut summary = format!("{what} from {name}");
        summary.truncate(summary.floor_char_boundary(SUMMARY_LIMIT));
        let mut payload =
            crate::durable_state::agent_lifecycle::work_payload(event.payload.clone());
        let attachments = payload
            .as_object_mut()
            .and_then(|fields| fields.remove("attachments"))
            .unwrap_or_else(|| serde_json::json!([]));
        let window = payload_window(&payload, offset)?;
        // The kernel stamps an agent sender with where it runs; a peer may be in another room.
        let (kernel_id, sender_room) = match &agent {
            Some(agent) => (
                Some(self.owned.config_projection.snapshot().daemon_id),
                Some(agent.session_id().to_owned()),
            ),
            None => match &remote {
                Some(stamp) => (Some(stamp.kernel_id.clone()), Some(stamp.room_id.clone())),
                None => (None, None),
            },
        };
        let needs_answer = self.decision_open(room, event);
        let mut guidance = if from_guest {
            relation.guest_guidance(name)
        } else {
            relation.guidance(name)
        };
        if needs_answer {
            guidance.push_str(&self.child_decision_action_guidance(
                room,
                event,
                sender_room.as_deref(),
            ));
        }
        let mut view = serde_json::json!({
            "sequence": event.sequence,
            "arrived_at_ms": event.arrived_at_ms,
            "state": event.state,
            "kind": event.kind,
            "urgent": event.urgent,
            "untrusted": row_untrusted,
            "from_guest": from_guest,
            "needs_answer": needs_answer,
            "reply_requested": event.reply_requested,
            "source": {
                "kind": source_kind,
                "id": event.source_id,
                "alias": alias,
                "kernel_id": kernel_id,
                "room": sender_room,
                "relation": relation.name(),
                "from_guest": from_guest,
            },
            "guidance": guidance,
            "summary": summary,
            "payload": window.value,
            "payload_bytes": window.total,
            "payload_offset": offset,
            "next_offset": window.next_offset,
            "truncated": window.next_offset.is_some(),
            "attachments": attachments,
        });
        if view.to_string().len() + 1 > 60 * 1024 {
            let omitted = view["attachments"].as_array().map_or(0, Vec::len);
            view["attachments"] = serde_json::json!([]);
            view["attachments_omitted"] = serde_json::json!(omitted);
        }
        Ok((row_untrusted, view))
    }

    fn is_timer_event(&self, event: &InboxEvent) -> Result<bool, DaemonError> {
        if event.is_timer_event() {
            return Ok(true);
        }
        if !event.is_source_outcome() {
            return Ok(false);
        }
        Ok(self
            .owned
            .durable_state_store
            .agent_wake(&event.source_id)?
            .is_some_and(|wake| wake.kind == "timer"))
    }

    pub async fn ack_agent_inbox(
        &self,
        room: &str,
        actor: &str,
        turn: Option<ledger::InboxReader>,
        args: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, DaemonError> {
        const ACK_WRITER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
        let handled = args["handled"].as_bool().unwrap_or(false);
        let work = self.owned.sudo_work_task(room, actor);
        let hold_guest = self.is_owner_turn_holding_guest_inbox(room, actor);
        if let Some(through) = args["through"].as_u64() {
            let (mut candidates, mut skipped) = (Vec::new(), Vec::new());
            let mut plain_acked_timers = Vec::new();
            let mut unsettled_acked_timers = Vec::new();
            let (mut cursor, mut visited_candidates, mut settled_acknowledged) =
                (0, 0usize, 0usize);
            loop {
                let page = self
                    .owned
                    .durable_state_store
                    .agent_work_inbox_ack_candidates(
                        room,
                        actor,
                        cursor,
                        through,
                        work.as_deref(),
                    )?;
                let Some(last) = page.last().map(|event| event.sequence) else {
                    break;
                };
                visited_candidates += page.len();
                // A row the agent was never shown stays as it is, whatever sequence the ack names.
                let unread: std::collections::HashSet<u64> = self
                    .owned
                    .durable_state_store
                    .agent_unread_inbox(room, actor, cursor, last, work.as_deref())?
                    .into_iter()
                    .map(|event| event.sequence)
                    .collect();
                for event in &page {
                    let is_timer = self.is_timer_event(event)?;
                    let other_work_timer = is_timer
                        && turn
                            .as_ref()
                            .is_some_and(|reader| event.belongs_to_other_task(reader));
                    if ledger::is_open(event) {
                        if hold_guest && self.is_from_a_guests_agent(event) {
                            skipped.push(serde_json::json!({
                                "sequence": event.sequence,
                                "reason": "guest_turn_required"
                            }));
                        } else if other_work_timer {
                            skipped.push(
                                serde_json::json!({"sequence": event.sequence, "reason": "other_work"}),
                            );
                        } else if unread.contains(&event.sequence) {
                            skipped.push(
                                serde_json::json!({"sequence": event.sequence, "reason": "not_read"}),
                            );
                        } else if self.decision_open(room, event) {
                            skipped.push(
                                serde_json::json!({"sequence": event.sequence, "reason": "needs_answer"}),
                            );
                        } else if !handled && event.kind == "child_time_limit_ended" {
                            skipped.push(
                                serde_json::json!({"sequence": event.sequence, "reason": "needs_handling"}),
                            );
                        } else if matches!(
                            event.state.as_str(),
                            "submitting" | "uncertain" | "blocked"
                        ) {
                            skipped.push(
                                serde_json::json!({"sequence": event.sequence, "reason": "delivery_unsettled"}),
                            );
                        } else {
                            candidates.push(event.sequence);
                            if is_timer && !handled {
                                plain_acked_timers.push(event.sequence);
                            }
                        }
                    } else if is_timer && event.state == "acknowledged" && !other_work_timer {
                        if handled {
                            // A timer wake only plain-acked earlier can be settled with `through` + `handled: true`.
                            candidates.push(event.sequence);
                        } else {
                            unsettled_acked_timers.push(event.sequence);
                        }
                    } else {
                        settled_acknowledged += 1;
                    }
                }
                if page.len() < ledger::INBOX_PAGE || last >= through {
                    break;
                }
                cursor = last;
            }
            let mut acknowledged = Vec::new();
            if !candidates.is_empty() {
                let ledger::Outcome::AckedEach {
                    acknowledged: acked,
                    unsettled,
                    other_work,
                } = self.owned.durable_state_store.agent_lifecycle_bounded(
                    Operation::AckEach {
                        room: room.into(),
                        agent: actor.into(),
                        sequences: candidates,
                        handled,
                        now,
                        reader: turn,
                    },
                    ACK_WRITER_TIMEOUT,
                )?
                else {
                    return Err(ledger::error("inbox acknowledgement returned no result"));
                };
                acknowledged = acked;
                if !acknowledged.is_empty() {
                    self.publish_messages_read(room, actor);
                }
                skipped.extend(unsettled.into_iter().map(|sequence| {
                    serde_json::json!({"sequence": sequence, "reason": "delivery_unsettled"})
                }));
                skipped.extend(other_work.into_iter().map(
                    |sequence| serde_json::json!({"sequence": sequence, "reason": "other_work"}),
                ));
                skipped.sort_by_key(|skip| skip["sequence"].as_u64());
                plain_acked_timers.retain(|seq| acknowledged.contains(seq));
            }
            let mut result = serde_json::json!({"acknowledged": acknowledged, "skipped": skipped});
            if acknowledged.is_empty() {
                let settled = if unsettled_acked_timers.is_empty() && skipped.is_empty() {
                    let total = self
                        .owned
                        .durable_state_store
                        .agent_work_inbox_count_through(room, actor, through, work.as_deref())?;
                    total.saturating_sub(visited_candidates) + settled_acknowledged
                } else {
                    settled_acknowledged
                };
                result["reason"] = nothing_acknowledged(
                    through,
                    settled,
                    &unsettled_acked_timers,
                    &skipped,
                    work.is_some(),
                )
                .into();
            } else if !plain_acked_timers.is_empty() {
                result["reason"] = plain_acked_timer_reason(&plain_acked_timers).into();
            }
            return Ok(result);
        }
        let seq = args["sequence"]
            .as_u64()
            .ok_or_else(|| ledger::error("sequence or through required"))?;
        let event = self
            .owned
            .durable_state_store
            .agent_work_inbox_event(room, actor, seq, work.as_deref())?
            .ok_or_else(|| {
                ledger::error(if work.is_some() {
                    "event is deferred outside this sudo work"
                } else {
                    "event unavailable in this inbox"
                })
            })?;
        if hold_guest && self.is_from_a_guests_agent(&event) {
            return Ok(serde_json::json!({
                "acknowledged": null,
                "skipped": [{"sequence": seq, "reason": "guest_turn_required"}],
                "reason": "Guest messages stay open during an owner turn and will start their own turn afterwards.",
            }));
        }
        if self.decision_open(room, &event) {
            return Err(ledger::error(
                "this event needs an answer: answer or pass the decision first, then it can be acknowledged",
            ));
        }
        let is_timer = self.is_timer_event(&event)?;
        let ledger::Outcome::Event(acked) =
            self.owned.durable_state_store.agent_lifecycle_bounded(
                Operation::Ack {
                    room: room.into(),
                    agent: actor.into(),
                    sequence: seq,
                    handled,
                    now,
                    reader: turn,
                },
                ACK_WRITER_TIMEOUT,
            )?
        else {
            return Err(ledger::error("inbox acknowledgement returned no result"));
        };
        self.publish_messages_read(room, actor);
        let mut result = serde_json::json!({"acknowledged": seq});
        if !handled && is_timer && acked.state == "acknowledged" {
            result["reason"] = plain_acked_timer_reason(&[seq]).into();
        }
        Ok(result)
    }
}

fn format_sequences(sequences: &[u64]) -> String {
    sequences
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Guidance after a plain ack (`handled: false`) left timer wake event(s) only `acknowledged`.
fn plain_acked_timer_reason(sequences: &[u64]) -> String {
    match sequences {
        [seq] => format!(
            "Timer event {seq} is acknowledged but not settled; call chariox.events.ack with sequence {seq} and handled: true once you have handled it."
        ),
        many => format!(
            "Timer events {} are acknowledged but not settled; call chariox.events.ack with handled: true once you have handled them.",
            format_sequences(many)
        ),
    }
}
/// Why an ack through `through` acknowledged nothing, and what to do next.
fn nothing_acknowledged(
    through: u64,
    settled: usize,
    unsettled_acked_timers: &[u64],
    skipped: &[serde_json::Value],
    in_sudo_work: bool,
) -> String {
    if !unsettled_acked_timers.is_empty() {
        let mut reason = match unsettled_acked_timers {
            [seq] => format!(
                "Timer event {seq} at or below {through} is acknowledged but not settled; call chariox.events.ack with sequence {seq} and handled: true once you have handled it."
            ),
            many => format!(
                "Timer events {} at or below {through} are acknowledged but not settled; call chariox.events.ack with through {through} and handled: true once you have handled them.",
                format_sequences(many)
            ),
        };
        if !skipped.is_empty() {
            reason.push_str(
                " Open events at or below this sequence were skipped; each skipped entry names why.",
            );
        }
        return reason;
    }
    if !skipped.is_empty() {
        let only_other_work = skipped
            .iter()
            .all(|skip| skip["reason"].as_str() == Some("other_work"));
        if only_other_work {
            return format!(
                "Every open event at or below {through} belongs to other work's timer and was skipped; pass an exact sequence to acknowledge one explicitly."
            );
        }
        return format!(
            "Every open event at or below {through} was skipped; each skipped entry names why. Handle those, then acknowledge again."
        );
    }
    if settled > 0 {
        let (events, are) = if settled == 1 {
            ("event", "is")
        } else {
            ("events", "are")
        };
        return format!(
            "The {settled} {events} at or below {through} {are} already settled (acknowledged, handled, expired or failed); nothing is left to acknowledge."
        );
    }
    let inbox = if in_sudo_work {
        "This sudo work's inbox"
    } else {
        "This inbox"
    };
    format!(
        "{inbox} has no event at or below {through}. Read chariox.events.inbox for the sequences to acknowledge."
    )
}
