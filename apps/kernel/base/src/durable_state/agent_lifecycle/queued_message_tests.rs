//! A message that is not urgent waits for its recipient's next turn: it never starts a turn, never
//! stands in front of the wakes behind it, and the person cancels it or sends it now.
use super::*;
use tests::Fixture;

const ROOM: &str = "room";
const AGENT: &str = "child";

fn message(f: &Fixture, id: &str, urgent: bool, reply: bool) -> InboxEvent {
    let mut event = occurrence(
        ROOM,
        AGENT,
        "parent",
        id,
        "message",
        serde_json::json!({"message": id, "sender_agent_id": "parent", "sender_room_id": ROOM}),
    );
    event.urgent = urgent;
    event.reply_requested = reply;
    let Outcome::Event(event) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event,
    }) else {
        panic!("event")
    };
    event
}

fn wake(f: &Fixture, id: &str) -> InboxEvent {
    let Outcome::Event(event) = f.apply(Operation::Occur(occurrence(
        ROOM,
        AGENT,
        "timer",
        id,
        "timer_fired",
        serde_json::json!({"n": id}),
    ))) else {
        panic!("event")
    };
    event
}

fn front(f: &Fixture) -> Option<u64> {
    f.store
        .agent_work_delivery_front(ROOM, AGENT, None)
        .unwrap()
        .map(|event| event.sequence)
}

fn queued(f: &Fixture) -> Vec<u64> {
    f.store
        .agent_queued_messages(ROOM, None)
        .unwrap()
        .iter()
        .map(|event| event.sequence)
        .collect()
}

#[test]
fn a_queued_message_alone_starts_no_turn_and_the_wake_behind_it_is_the_front() {
    let f = Fixture::new();
    f.begin("p");
    let queued_message = message(&f, "hello", false, false);
    assert_eq!(
        front(&f),
        None,
        "a message that is not urgent starts nothing"
    );
    let timer = wake(&f, "t1");
    assert_eq!(
        front(&f),
        Some(timer.sequence),
        "it does not stand in front of a wake"
    );
    assert_eq!(queued(&f), vec![queued_message.sequence]);
}

#[test]
fn an_urgent_message_is_delivered_at_once() {
    let f = Fixture::new();
    f.begin("p");
    let urgent = message(&f, "now", true, false);
    assert_eq!(front(&f), Some(urgent.sequence));
    assert!(queued(&f).is_empty());
}

#[test]
fn the_next_wake_carries_the_queued_messages_after_its_lead() {
    let f = Fixture::new();
    f.begin("p");
    let timer = wake(&f, "t1");
    let first = message(&f, "a", false, false);
    let second = message(&f, "b", false, false);
    let lead = f
        .store
        .agent_work_delivery_front(ROOM, AGENT, None)
        .unwrap()
        .unwrap();
    assert_eq!(lead.sequence, timer.sequence);
    let batch = f.store.agent_delivery_batch(&lead, false, None).unwrap();
    assert_eq!(
        batch.iter().map(|event| event.sequence).collect::<Vec<_>>(),
        vec![first.sequence, second.sequence]
    );
}

#[test]
fn a_message_a_read_has_shown_is_no_longer_queued() {
    let f = Fixture::new();
    f.begin("p");
    let shown = message(&f, "a", false, false);
    let waiting = message(&f, "b", false, false);
    assert_eq!(queued(&f), vec![shown.sequence, waiting.sequence]);
    f.apply(Operation::MarkShown {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequences: vec![shown.sequence],
        reader: None,
    });
    assert_eq!(queued(&f), vec![waiting.sequence]);
    let released = f.store.agent_lifecycle(Operation::ReleaseQueuedMessage {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: shown.sequence,
    });
    assert!(
        released.is_err(),
        "a message that was read cannot be sent again"
    );
}

#[test]
fn sending_a_queued_message_now_makes_it_urgent_and_the_front() {
    let f = Fixture::new();
    f.begin("p");
    let first = message(&f, "a", false, false);
    let timer = wake(&f, "t1");
    assert_eq!(front(&f), Some(timer.sequence));
    f.apply(Operation::ReleaseQueuedMessage {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: first.sequence,
    });
    assert_eq!(
        front(&f),
        Some(first.sequence),
        "oldest first once it is urgent"
    );
    assert!(queued(&f).is_empty());
}

#[test]
fn cancelling_a_queued_message_expires_it_and_fails_the_reply_its_sender_waits_for() {
    let f = Fixture::new();
    f.begin("p");
    let plain = message(&f, "a", false, false);
    let asked = message(&f, "b", false, true);
    f.apply(Operation::CancelQueuedMessage {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: plain.sequence,
        now: 5,
    });
    f.apply(Operation::CancelQueuedMessage {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: asked.sequence,
        now: 6,
    });
    assert!(queued(&f).is_empty());
    assert_eq!(front(&f), None, "a cancelled message is never delivered");
    let rows = f.store.agent_inbox(ROOM, AGENT, 0).unwrap();
    assert!(rows.iter().all(|event| event.state == "expired"));
    assert!(f
        .task()
        .obligations
        .iter()
        .all(|obligation| obligation.status == "failed"));
}

#[test]
fn a_wake_is_admitted_past_the_queued_message_before_it_and_carries_the_ones_after() {
    let f = Fixture::new();
    f.begin("p");
    let before = message(&f, "a", false, false);
    let timer = wake(&f, "t1");
    let after = message(&f, "b", false, false);
    let lead = f
        .store
        .agent_work_delivery_front(ROOM, AGENT, None)
        .unwrap()
        .unwrap();
    assert_eq!(lead.sequence, timer.sequence);
    let batch = f.store.agent_delivery_batch(&lead, false, None).unwrap();
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: lead.sequence,
        prompt: format!("agent-event-{AGENT}-{}", lead.sequence),
        target: None,
        run: None,
        now: 10,
        work: None,
        through: batch.last().map_or(lead.sequence, |last| last.sequence),
    });
    let state = |sequence: u64| {
        f.store
            .agent_inbox_event(sequence)
            .unwrap()
            .map(|(event, _)| event.state)
            .unwrap()
    };
    assert_eq!(state(timer.sequence), "submitting", "the wake is delivered");
    assert_eq!(
        state(after.sequence),
        "submitting",
        "and carries the message behind it"
    );
    assert_eq!(
        state(before.sequence),
        "pending",
        "the one before it stays queued, to be read"
    );
    assert_eq!(queued(&f), vec![before.sequence]);
}

#[test]
fn explicitly_read_deferred_urgent_message_waits_only_for_acknowledgement() {
    for reply_requested in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        let event = message(&f, "deferred-read", true, reply_requested);
        f.apply(Operation::Defer {
            room: ROOM.into(),
            agent: AGENT.into(),
            sequence: event.sequence,
            now: 2,
        });
        assert_eq!(front(&f), Some(event.sequence));
        f.apply(Operation::MarkShown {
            room: ROOM.into(),
            agent: AGENT.into(),
            sequences: vec![event.sequence],
            reader: None,
        });
        assert_eq!(
            front(&f),
            Some(event.sequence),
            "staged text is not an explicit read"
        );
        f.apply(Operation::MarkRead {
            room: ROOM.into(),
            agent: AGENT.into(),
            sequences: vec![event.sequence],
            reader: None,
        });
        let (read, _) = f.store.agent_inbox_event(event.sequence).unwrap().unwrap();
        assert_eq!(read.state, "accepted");
        assert!(read.urgent);
        assert_eq!(read.reply_requested, reply_requested);
        assert!(read.prompt_id.is_none());
        assert!(f.store.agent_inbox_was_read(event.sequence).unwrap());
        assert_eq!(
            front(&f),
            None,
            "the read message must not start another turn"
        );
        assert!(f
            .store
            .agent_urgent_delivery_front(ROOM, AGENT)
            .unwrap()
            .is_none());
        let timer = wake(&f, "after-read");
        assert_eq!(front(&f), Some(timer.sequence));
        assert!(f
            .store
            .agent_delivery_batch(&timer, false, None)
            .unwrap()
            .is_empty());
        assert!(
            f.store
                .agent_lifecycle(Operation::Attempt {
                    room: ROOM.into(),
                    agent: AGENT.into(),
                    sequence: event.sequence,
                    prompt: "duplicate".into(),
                    target: None,
                    run: None,
                    now: 3,
                    work: None,
                    through: 0,
                })
                .is_err(),
            "a stale delivery selection must not admit the read message"
        );
    }
}

#[test]
fn row2987_delayed_urgent_message_notifies_sender_when_delivered_or_read() {
    // 1. Immediate urgent delivery (not marked delayed) must NOT emit a redundant notice.
    let f = Fixture::new();
    f.begin("p");
    let immediate = message(&f, "urgent-now", true, false);
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: immediate.sequence,
        prompt: "p-now".into(),
        target: None,
        run: Some("run-1".into()),
        now: 2,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: immediate.sequence,
        state: "accepted".into(),
        now: 3,
    });
    assert!(
        f.store
            .agent_inbox(ROOM, "parent", 0)
            .unwrap()
            .into_iter()
            .all(|event| event.kind != MESSAGE_DELIVERED),
        "immediate urgent delivery must not spam the sender with a delayed-arrival notice"
    );

    // 2. Deferred urgent message marked for arrival notice emits ONE message_delivered event
    //    on the sender when it is accepted for the recipient's next turn.
    let delayed = message(&f, "urgent-wait", true, false);
    f.apply(Operation::Defer {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        now: 4,
    });
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
    });
    assert!(
        f.store.agent_inbox(ROOM, "parent", 0).unwrap().is_empty(),
        "no arrival notice before the delayed message is accepted"
    );
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        prompt: "p-next".into(),
        target: None,
        run: Some("run-1".into()),
        now: 5,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        state: "accepted".into(),
        now: 6,
    });
    // Repeat MarkDeliveryNotice after acceptance is idempotent (no duplicate notice).
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
    });
    let delivered_notices: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == MESSAGE_DELIVERED)
        .collect();
    assert_eq!(delivered_notices.len(), 1, "{delivered_notices:?}");
    assert_eq!(delivered_notices[0].source_id, AGENT);
    assert_eq!(
        delivered_notices[0].payload["message_sequence"],
        delayed.sequence
    );
    assert_eq!(
        delivered_notices[0].payload["delivery"],
        "started_next_turn"
    );
    assert!(delivered_notices[0].payload["summary"]
        .as_str()
        .is_some_and(|s| s.contains(&delayed.sequence.to_string())));

    // 3. Deferred urgent message read directly via MarkRead also notifies the sender once.
    let read_delayed = message(&f, "urgent-read", true, false);
    f.apply(Operation::Defer {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: read_delayed.sequence,
        now: 7,
    });
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: read_delayed.sequence,
    });
    f.apply(Operation::MarkRead {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequences: vec![read_delayed.sequence],
        reader: None,
    });
    let read_notices: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED
                && event.payload["message_sequence"] == read_delayed.sequence
        })
        .collect();
    assert_eq!(read_notices.len(), 1, "{read_notices:?}");
    assert_eq!(read_notices[0].payload["delivery"], "read_in_inbox");

    // 4. An unread steer receipt must not emit message_delivered early (it can still revert to
    //    pending); the notice fires once MarkShown confirms the turn actually saw it.
    let unread_steer = message(&f, "urgent-unread-steer", true, false);
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: unread_steer.sequence,
    });
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: unread_steer.sequence,
        prompt: "p-steer".into(),
        target: Some("active-turn".into()),
        run: Some("run-1".into()),
        now: 8,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: unread_steer.sequence,
        state: "accepted".into(),
        now: 9,
    });
    assert!(
        f.store
            .agent_inbox(ROOM, "parent", 0)
            .unwrap()
            .into_iter()
            .all(|event| event.payload["message_sequence"] != unread_steer.sequence),
        "unread steer must not emit premature message_delivered before MarkShown"
    );
    f.apply(Operation::MarkShown {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequences: vec![unread_steer.sequence],
        reader: None,
    });
    let steer_notices: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED
                && event.payload["message_sequence"] == unread_steer.sequence
        })
        .collect();
    assert_eq!(steer_notices.len(), 1, "{steer_notices:?}");
    assert_eq!(steer_notices[0].payload["delivery"], "steered");

    // 5. MarkDeliveryNotice arriving after MarkRead already accepted the row reports read_in_inbox.
    let race_read = message(&f, "urgent-race-read", true, false);
    f.apply(Operation::MarkRead {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequences: vec![race_read.sequence],
        reader: None,
    });
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: race_read.sequence,
    });
    let race_notices: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED
                && event.payload["message_sequence"] == race_read.sequence
        })
        .collect();
    assert_eq!(race_notices.len(), 1, "{race_notices:?}");
    assert_eq!(race_notices[0].payload["delivery"], "read_in_inbox");
}

#[test]
fn delayed_message_delivered_notice_reports_utc_read_timestamp() {
    let f = Fixture::new();
    f.begin("p");
    let delayed = message(&f, "urgent-ts", true, false);
    f.apply(Operation::Defer {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        now: 1_798_814_400_000, // 2027-01-01T14:40:00Z
    });
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
    });
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        prompt: "p-next-ts".into(),
        target: None,
        run: Some("run-1".into()),
        now: 1_798_814_405_000,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        state: "accepted".into(),
        now: 1_798_814_410_000, // 2027-01-01T14:40:10Z
    });
    let notices: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED && event.payload["message_sequence"] == delayed.sequence
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0].payload["delivered_at"].as_str(),
        Some("14:40:10Z"),
        "delivery notice must include concrete UTC delivered_at: {:?}",
        notices[0].payload
    );
    assert_eq!(
        notices[0].payload["delivered_at_ms"].as_u64(),
        Some(1_798_814_410_000),
        "delivery notice must include delivered_at_ms: {:?}",
        notices[0].payload
    );
    assert!(
        notices[0].payload["summary"]
            .as_str()
            .is_some_and(|s| s.contains("14:40:10Z")),
        "delivery notice summary must tell the sender when it was read/delivered: {:?}",
        notices[0].payload
    );
}

#[test]
fn notify_message_waiting_is_idempotent_and_preserves_final_delivered_notice() {
    let f = Fixture::new();
    f.begin("p");
    let delayed = message(&f, "urgent-waiting-followup", true, false);
    f.apply(Operation::MarkDeliveryNotice {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
    });
    f.apply(Operation::NotifyMessageWaiting {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        reason: "peer's turn is open since 14:40:00Z".into(),
        now: 1_798_814_405_000,
    });
    // Repeat waiting notice stays idempotent.
    f.apply(Operation::NotifyMessageWaiting {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        reason: "peer's turn is open since 14:40:00Z".into(),
        now: 1_798_814_406_000,
    });
    let waiting: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED
                && event.payload["message_sequence"] == delayed.sequence
                && event.payload["delivery"] == "waiting"
        })
        .collect();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].payload["waiting_at"].as_str(), Some("14:40:05Z"));
    assert!(waiting[0].payload["summary"].as_str().is_some_and(|s| s
        .contains("still waiting at 14:40:05Z")
        && s.contains("open since 14:40:00Z")));

    // Later delivery still sends the final read/delivered notice with its UTC timestamp.
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        prompt: "p-later".into(),
        target: None,
        run: Some("run-1".into()),
        now: 1_798_814_420_000,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: delayed.sequence,
        state: "accepted".into(),
        now: 1_798_814_425_000,
    });
    let delivered: Vec<_> = f
        .store
        .agent_inbox(ROOM, "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == MESSAGE_DELIVERED
                && event.payload["message_sequence"] == delayed.sequence
                && event.payload["delivery"] == "started_next_turn"
        })
        .collect();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
    assert_eq!(
        delivered[0].payload["delivered_at"].as_str(),
        Some("14:40:25Z")
    );
}
