//! MP-08 / MP-09 / MP-10 / MP-11: pull recipients in the shared durable inbox.
use super::*;
use crate::local::{EventSubscription, EventTarget, EventsBatch, OutsideEvent, OutsideEventValue};

mod followed;
pub use followed::Followed;
mod health;
mod retention;
mod validation;
pub use retention::bound;
pub use retention::expire_notifications;
use retention::prune_ended;
use validation::limit as inbox_limit;
pub use validation::now as outside_now_ms;

pub const PENDING_LIMIT: usize = 100_000;

// These refusal sentences are kernel constants, safe to return to an outside caller.
pub fn refused(message: &'static str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "events_refused".into(),
        message: message.into(),
    }
}
/// What a grant that follows nothing is told, by a wait or a list at once instead of after its timeout.
pub fn follows_nothing() -> DaemonError {
    refused(
        "this subscription follows nothing: follow an agent with chariox events subscribe --kernel K --session S [--agent A], or take over an earlier grant's targets with chariox events subscribe --like <grant id>",
    )
}
pub fn is_public_code(code: &str) -> bool {
    code == "events_refused"
}

mod model;
pub use model::{CountedInbox, Mutation, OpenDecision, Part, Recipient, RunState, SettledTurn};
mod producers;
use producers::identity;
pub use producers::{publish_deadline, publish_task};

pub fn initialize(db: &Connection) -> Result<(), DaemonError> {
    inbox_limit()?;
    outside_now_ms()?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_outside_interaction_history(
            sequence INTEGER PRIMARY KEY, subscription_id TEXT NOT NULL, payload TEXT NOT NULL
         );",
    )
    .map_err(sql)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_outside_subscriptions(id TEXT PRIMARY KEY,payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS agent_outside_identity(singleton INTEGER PRIMARY KEY CHECK(singleton=1),kernel TEXT NOT NULL,machine TEXT NOT NULL); CREATE INDEX IF NOT EXISTS agent_inbox_notification_deadline ON agent_inbox(json_extract(payload,'$.value.deadline_ms')) WHERE room_id='' AND json_extract(payload,'$.type')='notification';").map_err(sql)?;
    // Outside subscribers have no recipient Room. Match the event's source instead. A Room that
    // went without a person having deleted it (`words_kept`) takes nothing along; the triggers of
    // the first name, which did not ask, go.
    db.execute_batch(
        "DROP TRIGGER IF EXISTS outside_inbox_session_deleted;
         CREATE TRIGGER IF NOT EXISTS outside_inbox_session_deleted_by_person
         AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
              AND json_extract(NEW.payload_json, '$.words_kept') IS NULL
         BEGIN
            DELETE FROM agent_inbox
            WHERE room_id = ''
              AND source_id = (SELECT kernel FROM agent_outside_identity WHERE singleton = 1)
              AND json_extract(payload, '$.session_id') = NEW.subject_id;
         END;",
    )
    .map_err(sql)?;
    // An acknowledgement may already have removed the reference. Delete the
    // projected words themselves in the same transaction in either case.
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS outside_interaction_source
         ON agent_outside_interaction_history(json_extract(payload, '$.kernel'), json_extract(payload, '$.session_id'));
         CREATE TRIGGER IF NOT EXISTS outside_interaction_deleted
         AFTER DELETE ON agent_outside_interaction_history
         BEGIN
            DELETE FROM agent_inbox
            WHERE sequence = OLD.sequence AND room_id = '' AND agent_id = OLD.subscription_id;
         END;
         DROP TRIGGER IF EXISTS outside_interactions_session_deleted;
         CREATE TRIGGER IF NOT EXISTS outside_interactions_session_deleted_by_person
         AFTER INSERT ON durable_state_events WHEN NEW.kind = 'session.deleted'
              AND json_extract(NEW.payload_json, '$.words_kept') IS NULL
         BEGIN
            DELETE FROM agent_outside_interaction_history
            WHERE json_extract(payload, '$.kernel') = (SELECT kernel FROM agent_outside_identity WHERE singleton = 1)
              AND json_extract(payload, '$.session_id') = NEW.subject_id;
         END;",
    )
    .map_err(sql)
}
pub fn read(db: &Connection, id: &str) -> Result<Option<Part>, DaemonError> {
    db.query_row(
        "SELECT payload FROM agent_outside_subscriptions WHERE id=?1",
        [id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(sql)?
    .map(|s| decode(&s))
    .transpose()
}
pub fn put(tx: &Transaction<'_>, part: &Part) -> Result<(), DaemonError> {
    tx.execute("INSERT INTO agent_outside_subscriptions VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload", params![part.id, encode(part)?]).map_err(sql)?;
    Ok(())
}
fn parts(db: &Connection) -> Result<Vec<Part>, DaemonError> {
    let mut q = db
        .prepare("SELECT payload FROM agent_outside_subscriptions ORDER BY id")
        .map_err(sql)?;
    let rows = q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?
        .into_iter()
        .map(|s| decode(&s))
        .collect();
    rows
}
fn require(db: &Connection, id: &str) -> Result<Part, DaemonError> {
    read(db, id)?.ok_or_else(follows_nothing)
}
fn matches(part: &Part, event: &OutsideEvent) -> bool {
    part.targets.iter().any(|target| {
        target.kernel == event.kernel
            && target.session_id == event.session_id
            && (target.agent_id.is_none()
                || target.agent_id == event.agent_id
                || matches!(
                    event.value,
                    OutsideEventValue::Session {
                        state: crate::local::EventSessionState::Ended
                    }
                ))
    })
}
const INBOX_PAGE_BYTES: usize = 2 * 1024 * 1024;

// The stored cursor may grow to 19 digits on delivery. Reserve space for it
// and the event separator. Never present a shortened set of choices.
fn oversized_decision(event: &OutsideEvent, encoded_bytes: usize) -> Option<OutsideEvent> {
    if encoded_bytes + 20 <= INBOX_PAGE_BYTES {
        return None;
    }
    let OutsideEventValue::Interaction { state, .. } = event.value else {
        return None;
    };
    Some(OutsideEvent {
        value: OutsideEventValue::Interaction {
            state,
            question: None,
            resolution: None,
            pointer: None,
            shown_in: None,
        },
        summary: "This decision is too large for the inbox. Open the Room on the source machine."
            .into(),
        cursor: event.cursor,
        kernel: event.kernel.clone(),
        machine: event.machine.clone(),
        session_id: event.session_id.clone(),
        agent_id: event.agent_id.clone(),
        at_ms: event.at_ms,
        refs: event.refs.clone(),
    })
}

fn append(
    tx: &Transaction<'_>,
    part: &mut Part,
    occurrence: &str,
    event: &OutsideEvent,
) -> Result<(), DaemonError> {
    let recipient = Recipient::Outside {
        subscription_id: part.id.clone(),
    };
    let (room, agent) = recipient.address();
    // The inbox sequence is also the reference to a decision in history. An
    // acknowledgement retires only the reference. Never store unprojected text.
    let payload = stored_event(event)?;
    let decision = matches!(event.value, OutsideEventValue::Interaction { .. });
    // A previous kernel reads the inbox without joining the archive. Keep
    // the complete projected decision in history even if it cannot be sent.
    let notice = oversized_decision(event, payload.len())
        .as_ref()
        .map(stored_event)
        .transpose()?;
    let row = notice.as_deref().unwrap_or(&payload);
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload)
         VALUES(?1,?2,?3,?4,?5)",
            params![room, agent, event.kernel, occurrence, row],
        )
        .map_err(sql)?;
    if inserted > 0 {
        let sequence = tx.last_insert_rowid();
        part.latest = sequence
            .try_into()
            .map_err(|_| error("invalid inbox sequence"))?;
        if decision {
            tx.execute(
                "INSERT INTO agent_outside_interaction_history(sequence,subscription_id,payload)
                 VALUES(?1,?2,?3)",
                params![sequence, agent, payload],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}
/// An event as its inbox row keeps it. Rows written before local 1023 name the work `task_id`
/// and its state `task_state` (`done` once finished), and every row keeps that form, so an
/// unread event reads the same after a hot reload; a reader gets `work_id` and `work_state`.
pub fn stored_event(event: &OutsideEvent) -> Result<String, DaemonError> {
    let mut row =
        serde_json::to_value(event).map_err(|_| error("outside event encoding failed"))?;
    rename_event_keys(
        &mut row,
        ("work_id", "task_id"),
        ("work_state", "task_state"),
    );
    if let Some(state) = row.pointer_mut("/value/task_state") {
        if state == "completed" {
            *state = "done".into();
        }
    }
    encode(&row)
}
/// A stored event as a reader gets it. The stored `done` reads as finished work as it is.
pub fn read_event(payload: &str) -> Result<OutsideEvent, DaemonError> {
    let mut row: serde_json::Value = decode(payload)?;
    rename_event_keys(
        &mut row,
        ("task_id", "work_id"),
        ("task_state", "work_state"),
    );
    serde_json::from_value(row).map_err(|_| error("state corrupt; quarantine required"))
}
fn rename_event_keys(
    row: &mut serde_json::Value,
    (id_from, id_to): (&str, &str),
    (state_from, state_to): (&str, &str),
) {
    for (object, from, to) in [("refs", id_from, id_to), ("value", state_from, state_to)] {
        let fields = row
            .get_mut(object)
            .and_then(serde_json::Value::as_object_mut);
        if let Some(fields) = fields {
            if let Some(value) = fields.remove(from) {
                fields.insert(to.into(), value);
            }
        }
    }
}
fn end(tx: &Transaction<'_>, part: &mut Part, reason: &str) -> Result<(), DaemonError> {
    if part.ended.is_some() {
        return Ok(());
    }
    let (kernel, machine) = identity(tx)?.unwrap_or_else(|| ("local".into(), String::new()));
    let event = OutsideEvent {
        cursor: 0,
        kernel,
        machine,
        session_id: String::new(),
        agent_id: None,
        value: OutsideEventValue::SubscriptionEnded {
            reason: reason.into(),
        },
        summary: reason.into(),
        at_ms: outside_now_ms()?,
        refs: Default::default(),
    };
    append(tx, part, "subscription_ended", &event)?;
    bound(tx, part, inbox_limit()?)?;
    part.ended = Some(reason.into());
    part.ended_at_ms = Some(event.at_ms);
    if part.home {
        for target in &part.targets {
            if target.kernel != event.kernel && !part.cleanup_targets.contains(target) {
                part.cleanup_targets.push(target.clone());
            }
        }
    }
    part.targets.clear();
    part.run_states.clear();
    part.settled_prompts.clear();
    part.kernel_health.clear();
    prune_ended(tx, event.at_ms)
}

pub fn apply(tx: &Transaction<'_>, mutation: Mutation) -> Result<Outcome, DaemonError> {
    match mutation {
        Mutation::KernelGone { id, kernel } => {
            health::gone(tx, &id, &kernel)?;
        }
        Mutation::KernelHealth {
            id,
            kernel,
            online,
            reason,
        } => {
            health::record(tx, &id, &kernel, online, reason)?;
        }
        Mutation::RunStates { states } => {
            let Some((kernel, machine)) = identity(tx)? else {
                return Ok(Outcome::Saved);
            };
            // One decode and at most one write per part, however many states changed.
            let mut parts: Vec<_> = parts(tx)?
                .into_iter()
                .filter(|part| part.ended.is_none())
                .map(|part| (part, false))
                .collect();
            for state in states {
                let at_ms = outside_now_ms()?;
                let event = agent_event(&kernel, &machine, &state, state.state, at_ms);
                let key = run_state_key(&event)?;
                for (part, changed) in &mut parts {
                    if !matches(part, &event) {
                        continue;
                    }
                    let mut previous = part
                        .run_states
                        .get(&key)
                        .copied()
                        .unwrap_or(crate::local::EventRunState::Idle);
                    let unheard = state
                        .turn
                        .as_ref()
                        .filter(|turn| part.settled_prompts.get(&key) != Some(&turn.prompt_id));
                    if state.state == crate::local::EventRunState::Working {
                        // A turn that ended into a queued one leaves the agent working. It
                        // is heard on its own, ahead of the next turn's start.
                        if let Some(turn) = unheard {
                            previous = if turn.outcome.is_error() {
                                crate::local::EventRunState::Error
                            } else {
                                crate::local::EventRunState::Idle
                            };
                            let ended = agent_event(&kernel, &machine, &state, previous, at_ms);
                            append_run_state(tx, part, &key, previous, Some(turn), &ended)?;
                            *changed = true;
                        }
                        if previous != state.state {
                            append_run_state(tx, part, &key, state.state, None, &event)?;
                            *changed = true;
                        }
                    } else if previous != state.state || unheard.is_some() {
                        append_run_state(tx, part, &key, state.state, state.turn.as_ref(), &event)?;
                        *changed = true;
                    }
                }
            }
            for (mut part, _) in parts.into_iter().filter(|(_, changed)| *changed) {
                bound(tx, &mut part, inbox_limit()?)?;
                put(tx, &part)?;
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        Mutation::Bound { id, limit } => {
            let mut part = require(tx, &id)?;
            bound(tx, &mut part, limit)?;
            put(tx, &part)?;
        }
        Mutation::CleanupAck { id, targets } => {
            let mut part = require(tx, &id)?;
            part.cleanup_targets
                .retain(|target| !targets.contains(target));
            put(tx, &part)?;
        }
        Mutation::Identity { kernel, machine } => {
            tx.execute("INSERT INTO agent_outside_identity VALUES(1,?1,?2) ON CONFLICT(singleton) DO UPDATE SET kernel=excluded.kernel,machine=excluded.machine", params![kernel,machine]).map_err(sql)?;
        }
        Mutation::Subscribe {
            id,
            home,
            targets,
            baseline,
            open_decisions,
        } => {
            let existing = read(tx, &id)?;
            let mut changed = existing.is_none();
            let mut part = existing.unwrap_or_else(|| Part::new(id, home));
            if part.ended.is_some() {
                return Err(refused("subscription ended; request a new access grant"));
            }
            let mut added = Vec::new();
            for target in targets {
                let cleanup_before = part.cleanup_targets.len();
                part.cleanup_targets.retain(|removed| removed != &target);
                changed |= cleanup_before != part.cleanup_targets.len();
                if !part.targets.contains(&target) {
                    changed = true;
                    added.push(target.clone());
                    part.targets.push(target);
                }
            }
            replay_open_decisions(tx, &mut part, &added, open_decisions)?;
            if part.targets.len() > 1024 {
                return Err(refused(
                    "event target limit is 1024; follow whole sessions instead",
                ));
            }
            if !baseline.is_empty() {
                let (kernel, _) =
                    identity(tx)?.ok_or_else(|| error("outside source identity is missing"))?;
                for state in baseline {
                    let key =
                        serde_json::to_string(&(&kernel, &state.session_id, Some(&state.agent_id)))
                            .map_err(|_| error("event run-state key could not be encoded"))?;
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        part.run_states.entry(key.clone())
                    {
                        entry.insert(state.state);
                        if let Some(turn) = &state.turn {
                            part.settled_prompts.insert(key, turn.prompt_id.clone());
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                put(tx, &part)?;
            }
        }
        Mutation::Unsubscribe {
            id,
            targets,
            all,
            reason,
        } => {
            if let Some(mut part) = read(tx, &id)? {
                if all {
                    end(tx, &mut part, &reason)?;
                } else {
                    if part.home {
                        let local = identity(tx)?.map(|(kernel, _)| kernel);
                        for target in &part.targets {
                            if local.as_deref() != Some(target.kernel.as_str())
                                && targets.contains(target)
                                && !part.cleanup_targets.contains(target)
                            {
                                part.cleanup_targets.push(target.clone());
                            }
                        }
                    }
                    part.targets.retain(|t| !targets.contains(t));
                }
                prune_target_state(&mut part)?;
                put(tx, &part)?;
            }
        }
        Mutation::Publish { occurrence, event } => publish(tx, &occurrence, &event)?,
        Mutation::Import { id, kernel, events } => {
            let mut part = require(tx, &id)?;
            if part.ended.is_some() {
                return Ok(Outcome::Saved);
            }
            if events
                .windows(2)
                .any(|pair| pair[0].cursor >= pair[1].cursor)
                || events.iter().any(|event| event.kernel != kernel)
            {
                return Err(error(
                    "target event batch is unordered or names a different kernel",
                ));
            }
            for event in events {
                let previous = part.remote_cursors.get(&kernel).copied().unwrap_or(0);
                if event.cursor <= previous {
                    continue;
                }
                if matches!(event.value, OutsideEventValue::SubscriptionEnded { .. }) {
                    return Err(error(
                        "target event part ended unexpectedly; inspect the subscription",
                    ));
                }
                if let OutsideEventValue::AgentTree { root, .. } = &event.value {
                    supersede_agent_tree(tx, &mut part, &event.kernel, &event.session_id, root)?;
                }
                append(tx, &mut part, &format!("remote-{}", event.cursor), &event)?;
                part.remote_cursors.insert(kernel.clone(), event.cursor);
                remove_ended_target(tx, &mut part, &event)?;
            }
            bound(tx, &mut part, inbox_limit()?)?;
            put(tx, &part)?;
        }
        Mutation::RemoteAcked { id, kernel, cursor } => {
            let mut part = require(tx, &id)?;
            let acked = part.remote_acks.entry(kernel).or_insert(0);
            *acked = (*acked).max(cursor);
            put(tx, &part)?;
        }
        Mutation::Ack { id, cursor } => {
            let mut part = require(tx, &id)?;
            if cursor > part.latest {
                return Err(refused(
                    "ack cursor is ahead of the inbox; list events first",
                ));
            }
            part.ack = part.ack.max(cursor);
            part.floor = part.floor.max(part.ack);
            tx.execute(
                "DELETE FROM agent_inbox WHERE room_id='' AND agent_id=?1 AND sequence<=?2",
                params![id, sql_integer(part.ack)?],
            )
            .map_err(sql)?;
            put(tx, &part)?;
        }
        Mutation::Restart { keep } => {
            let local = identity(tx)?.map(|(kernel, _)| kernel);
            prune_ended(tx, outside_now_ms()?)?;
            for mut part in parts(tx)? {
                if part.home && !keep.contains(&part.id) {
                    end(tx, &mut part, "kernel_restarted")?;
                    // Older homes queued local targets even though no remote part
                    // exists for them. Keep only work a remote pump can finish.
                    part.cleanup_targets
                        .retain(|target| local.as_deref() != Some(target.kernel.as_str()));
                    put(tx, &part)?;
                }
            }
        }
    }
    Ok(Outcome::Saved)
}
/// Gives a new follower the `pending` event of each decision that opened before
/// it followed. Targets it already had saw them live.
fn replay_open_decisions(
    tx: &Transaction<'_>,
    part: &mut Part,
    added: &[EventTarget],
    decisions: Vec<OpenDecision>,
) -> Result<(), DaemonError> {
    let Some((kernel, machine)) = identity(tx)? else {
        return Ok(());
    };
    for decision in decisions {
        let in_scope = added.iter().any(|target| {
            target.kernel == kernel
                && target.session_id == decision.session_id
                && (target.agent_id.is_none() || target.agent_id == decision.agent_id)
        });
        if !in_scope {
            continue;
        }
        let event = project(OutsideEvent {
            cursor: 0,
            kernel: kernel.clone(),
            machine: machine.clone(),
            session_id: decision.session_id,
            agent_id: decision.agent_id,
            value: decision.value,
            summary: decision.summary,
            at_ms: outside_now_ms()?,
            refs: crate::local::EventRefs {
                interaction_id: Some(decision.interaction_id.clone()),
                ..Default::default()
            },
        })?;
        append(
            tx,
            part,
            &format!("open-decision-{}", decision.interaction_id),
            &event,
        )?;
    }
    bound(tx, part, inbox_limit()?)
}
fn remove_ended_target(
    tx: &Transaction<'_>,
    part: &mut Part,
    event: &OutsideEvent,
) -> Result<(), DaemonError> {
    if matches!(
        event.value,
        OutsideEventValue::Session {
            state: crate::local::EventSessionState::Ended
        }
    ) {
        if part.home {
            let local = identity(tx)?.map(|(kernel, _)| kernel);
            for target in &part.targets {
                if local.as_deref() != Some(target.kernel.as_str())
                    && target.kernel == event.kernel
                    && target.session_id == event.session_id
                    && !part.cleanup_targets.contains(target)
                {
                    part.cleanup_targets.push(target.clone());
                }
            }
        }
        part.targets
            .retain(|t| t.kernel != event.kernel || t.session_id != event.session_id);
    }
    if matches!(
        event.value,
        OutsideEventValue::Session {
            state: crate::local::EventSessionState::AgentRemoved
        }
    ) {
        part.run_states.remove(&run_state_key(event)?);
        // The event just recorded tells the holder; keeping a target that can
        // never match again would only make a later subscribe refuse it.
        part.targets.retain(|t| {
            t.agent_id.is_none()
                || t.kernel != event.kernel
                || t.session_id != event.session_id
                || t.agent_id != event.agent_id
        });
    }
    prune_target_state(part)
}
/// The agent event for `run_state`, carrying the settled turn unless the agent is working.
fn agent_event(
    kernel: &str,
    machine: &str,
    state: &RunState,
    run_state: crate::local::EventRunState,
    at_ms: u64,
) -> OutsideEvent {
    let turn = state
        .turn
        .as_ref()
        .filter(|_| run_state != crate::local::EventRunState::Working);
    OutsideEvent {
        cursor: 0,
        kernel: kernel.into(),
        machine: machine.into(),
        session_id: state.session_id.clone(),
        agent_id: Some(state.agent_id.clone()),
        value: OutsideEventValue::Agent {
            run_state: Some(run_state),
            task_state: None,
            reason: None,
            prompt_id: turn.map(|turn| turn.prompt_id.clone()),
            turn_id: turn.map(|turn| turn.turn_id.clone()),
            outcome: turn.map(|turn| turn.outcome.clone()),
        },
        summary: match (run_state, turn) {
            (crate::local::EventRunState::Working, _) => "working".into(),
            (crate::local::EventRunState::Idle, _) => "idle".into(),
            (crate::local::EventRunState::Error, None) => "error".into(),
            (crate::local::EventRunState::Error, Some(turn)) => {
                format!("error: {}", turn.outcome.summary())
            }
        },
        at_ms,
        refs: Default::default(),
    }
}
/// Hands `event` to the holder and remembers the state, and the turn it told of.
fn append_run_state(
    tx: &Transaction<'_>,
    part: &mut Part,
    key: &str,
    run_state: crate::local::EventRunState,
    turn: Option<&SettledTurn>,
    event: &OutsideEvent,
) -> Result<(), DaemonError> {
    part.run_states.insert(key.into(), run_state);
    if let Some(turn) = turn {
        part.settled_prompts
            .insert(key.into(), turn.prompt_id.clone());
    }
    append(
        tx,
        part,
        &format!("activity-{:032x}", rand::random::<u128>()),
        event,
    )
}
fn run_state_key(event: &OutsideEvent) -> Result<String, DaemonError> {
    serde_json::to_string(&(&event.kernel, &event.session_id, &event.agent_id))
        .map_err(|_| error("event run-state key could not be encoded"))
}
fn prune_target_state(part: &mut Part) -> Result<(), DaemonError> {
    part.kernel_health
        .retain(|kernel, _| part.targets.iter().any(|target| &target.kernel == kernel));
    let mut kept = std::collections::BTreeMap::new();
    for (key, state) in std::mem::take(&mut part.run_states) {
        let (kernel, session, agent): (String, String, Option<String>) =
            serde_json::from_str(&key).map_err(|_| error("event run-state key is invalid"))?;
        if part.targets.iter().any(|target| {
            target.kernel == kernel
                && target.session_id == session
                && (target.agent_id.is_none() || target.agent_id == agent)
        }) {
            kept.insert(key, state);
        }
    }
    part.run_states = kept;
    part.settled_prompts
        .retain(|key, _| part.run_states.contains_key(key));
    Ok(())
}
/// What an outside caller may see of an event: secrets redacted.
fn project(event: OutsideEvent) -> Result<OutsideEvent, DaemonError> {
    let mut projected =
        serde_json::to_value(event).map_err(|_| error("outside event encoding failed"))?;
    crate::secret_redaction::redact_json_secrets(&mut projected);
    serde_json::from_value(projected).map_err(|_| error("outside event projection failed"))
}
/// A grant follows into a live inbox only. Checked in the follow's own commit, so a follow
/// cannot land after the inbox ended: it could never deliver and would hold the grant's limits.
pub fn require_open_inbox(tx: &Transaction<'_>, grant: &str) -> Result<(), DaemonError> {
    if read(tx, grant)?.is_some_and(|part| part.ended.is_some()) {
        return Err(refused("subscription ended; request a new access grant"));
    }
    Ok(())
}
/// Appends one event to the part of a grant that follows a notification source, in the
/// caller's transaction. `occurrence` makes a repeated append a no-op. The part must live:
/// an ended one has told its holder it is over.
pub fn append_notification(
    tx: &Transaction<'_>,
    grant: &str,
    occurrence: &str,
    mut event: OutsideEvent,
) -> Result<u64, DaemonError> {
    if event.kernel.is_empty() {
        let (kernel, machine) =
            identity(tx)?.ok_or_else(|| error("outside source identity is missing"))?;
        event.kernel = kernel;
        event.machine = machine;
    }
    let mut part = require(tx, grant)?;
    if part.ended.is_some() {
        return Err(refused("subscription ended; request a new access grant"));
    }
    let event = project(event)?;
    append(tx, &mut part, occurrence, &event)?;
    bound(tx, &mut part, inbox_limit()?)?;
    put(tx, &part)?;
    Ok(part.latest)
}
/// An unread `agent_tree` notice only says "read this root again at its newest revision".
/// Dropping older unread rows for the same `(kernel, session, root)` keeps a slow watcher's
/// inbox from filling with superseded revisions while preserving cursor order.
fn supersede_agent_tree(
    tx: &Transaction<'_>,
    part: &mut Part,
    kernel: &str,
    session_id: &str,
    root: &str,
) -> Result<(), DaemonError> {
    let deleted = tx
        .execute(
            "DELETE FROM agent_inbox
             WHERE room_id='' AND agent_id=?1 AND source_id=?2
               AND json_extract(payload,'$.type')='agent_tree'
               AND json_extract(payload,'$.session_id')=?3
               AND json_extract(payload,'$.value.root')=?4",
            params![part.id, kernel, session_id, root],
        )
        .map_err(sql)?;
    if deleted > 0 {
        part.counted = None;
    }
    Ok(())
}

pub fn publish(
    tx: &Transaction<'_>,
    occurrence: &str,
    event: &OutsideEvent,
) -> Result<(), DaemonError> {
    let event = project(event.clone())?;
    for mut part in parts(tx)? {
        if part.ended.is_none() && matches(&part, &event) {
            if let OutsideEventValue::AgentTree { root, .. } = &event.value {
                supersede_agent_tree(tx, &mut part, &event.kernel, &event.session_id, root)?;
            }
            append(tx, &mut part, occurrence, &event)?;
            remove_ended_target(tx, &mut part, &event)?;
            bound(tx, &mut part, inbox_limit()?)?;
            put(tx, &part)?;
        }
    }
    Ok(())
}

pub struct TerminalCompletion {
    pub session: String,
    pub agent: Option<String>,
    pub terminal: String,
    pub command: Option<u64>,
    pub offset: u64,
    pub exit_code: Option<u32>,
}

impl DurableKernelStateStore {
    pub fn outside_mutate(&self, mutation: Mutation) -> Result<(), DaemonError> {
        self.agent_lifecycle(Operation::Outside(mutation))?;
        Ok(())
    }
    /// Run states are committed without a waiter, in queue order: once this empty
    /// publication commits, every publication queued before it has.
    #[cfg(any(test, feature = "test-support"))]
    pub fn outside_settled(&self) -> Result<Outcome, DaemonError> {
        self.agent_lifecycle(Operation::Outside(Mutation::RunStates { states: vec![] }))
    }
    pub fn outside_part(&self, id: &str) -> Result<Option<Part>, DaemonError> {
        read(&*self.lock_connection("outside.part")?, id)
    }
    pub fn outside_parts(&self) -> Result<Vec<Part>, DaemonError> {
        parts(&*self.lock_connection("outside.parts")?)
    }
    pub fn outside_list(
        &self,
        id: &str,
        since: Option<u64>,
        limit: usize,
    ) -> Result<Result<EventsBatch, u64>, DaemonError> {
        let db = self.lock_connection("outside.inbox")?;
        let snapshot = db.unchecked_transaction().map_err(sql)?;
        let part = require(&snapshot, id)?;
        let after = since.unwrap_or(part.ack);
        if after < part.floor {
            return Ok(Err(part.floor + 1));
        }
        if after > part.latest {
            return Err(refused(
                "cursor is ahead of the inbox; use the cursor returned by list",
            ));
        }
        let mut q = snapshot
            .prepare(
                "SELECT i.sequence,coalesce(h.payload,i.payload)
             FROM agent_inbox i LEFT JOIN agent_outside_interaction_history h
               ON h.sequence=i.sequence AND h.subscription_id=i.agent_id
               AND i.payload='{\"type\":\"interaction\"}'
             WHERE i.room_id='' AND i.agent_id=?1 AND i.sequence>?2
             ORDER BY i.sequence LIMIT ?3",
            )
            .map_err(sql)?;
        let rows = q
            .query_map(
                params![id, sql_integer(after)?, limit.clamp(1, 1000) as i64],
                |r| Ok((cursor_from_row(r)?, r.get::<_, String>(1)?)),
            )
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        let mut events = Vec::new();
        let mut bytes = 0;
        for (cursor, payload) in rows {
            let mut event = read_event(&payload)?;
            if let Some(notice) = oversized_decision(&event, payload.len()) {
                event = notice;
            }
            event.cursor = cursor;
            let length = serde_json::to_vec(&event)
                .map_err(|_| error("outside event encoding failed"))?
                .len()
                + 1;
            if length > INBOX_PAGE_BYTES {
                return Err(error(
                    "outside event exceeds the transport budget; inspect the source kernel",
                ));
            }
            if bytes + length > INBOX_PAGE_BYTES {
                break;
            }
            bytes += length;
            events.push(event);
        }
        let next_cursor = events.last().map_or(after, |e| e.cursor);
        Ok(Ok(EventsBatch {
            events,
            next_cursor,
            oldest_cursor: part.floor + 1,
            timed_out: false,
        }))
    }
}

fn cursor_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<u64> {
    let value: i64 = row.get(0)?;
    value
        .try_into()
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, value))
}
