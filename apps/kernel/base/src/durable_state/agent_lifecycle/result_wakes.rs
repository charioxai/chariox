// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Count starts at the durable queue front, independently of what remains readable.
use super::*;
use serde_json::{json, Value};

const ROOM: &str = "garden";
const LEAD: &str = "lead";

fn record(store: &DurableKernelStateStore, event: InboxEvent) -> InboxEvent {
    let Outcome::Event(row) = store.agent_lifecycle(Operation::Occur(event)).unwrap() else {
        panic!("missing inbox event")
    };
    row
}

fn end(agent: &str, task: &str, extra: Value) -> InboxEvent {
    let mut payload = json!({
        "child_agent_id": agent, "child_alias": agent, "child_task_id": task,
        "success": true, "assigned_by": LEAD, "public_answer": {"excerpt":"The same words."}
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    occurrence(
        ROOM,
        LEAD,
        agent,
        &format!("child-finished-{task}"),
        "child_finished",
        payload,
    )
}

fn front(store: &DurableKernelStateStore) -> Option<InboxEvent> {
    store.agent_delivery_front(ROOM, LEAD).unwrap()
}

fn handled(store: &DurableKernelStateStore, event: &InboxEvent) {
    store
        .agent_lifecycle(Operation::Ack {
            room: ROOM.into(),
            agent: LEAD.into(),
            sequence: event.sequence,
            handled: true,
            now: 50,
            reader: None,
        })
        .unwrap();
}

#[test]
fn fifteen_finishes_from_two_agents_need_four_wakes_even_after_restart() {
    let dir = crate::test_temp_dir::TestTempDir::new("result-wakes");
    let path = dir.path().join("state.sqlite");
    let mut wakes = Vec::new();
    for orders in [1..=8, 9..=15] {
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        for n in orders {
            let from = if n % 2 == 0 { "ash" } else { "elm" };
            let details = match n {
                4 | 15 => json!({}),
                7 => json!({"success": false}),
                11 => json!({"deadline_reached": true, "success": false}),
                2 | 9 => json!({"continues_in_task":"next"}),
                5 | 12 => json!({"assigned_by":"other"}),
                _ => json!({"background_work_still_running":["count apples"]}),
            };
            let row = record(&store, end(from, &n.to_string(), details));
            if let Some(first) = front(&store) {
                assert_eq!(first.sequence, row.sequence);
                wakes.push(n);
                handled(&store, &first);
            }
        }
    }
    let store = DurableKernelStateStore::open_owned(path).unwrap();
    let inbox = store.agent_inbox(ROOM, LEAD, 0).unwrap();
    assert_eq!(inbox.len(), 15);
    assert_eq!(wakes, [4, 7, 11, 15]);
    assert_eq!(inbox.iter().filter(|row| is_open(row)).count(), 11);
    assert!(front(&store).is_none());
    assert!(store.agent_pending_inbox_recipients().unwrap().is_empty());
}

#[test]
fn unrelated_inbox_work_is_not_the_parents_assignment() {
    let f = tests::Fixture::new();
    for (id, sender) in [
        ("note", json!("other")),
        ("timer", Value::Null),
        ("receipt", Value::Null),
    ] {
        record(&f.store, end("elm", id, json!({"assigned_by":sender})));
    }
    assert!(front(&f.store).is_none());
    let own = record(
        &f.store,
        end("elm", "own", json!({"other_tasks_unfinished":true})),
    );
    assert_eq!(front(&f.store), Some(own));
}

#[test]
fn a_message_to_the_leader_and_the_same_turns_end_wake_only_once() {
    let f = tests::Fixture::new();
    f.apply(Operation::Begin {
        room: "orchard".into(),
        agent: "elm".into(),
        owner: "owner".into(),
        prompt: "pick".into(),
        run: Some("run".into()),
        now: 1,
    });
    let mut message = occurrence(
        ROOM,
        LEAD,
        "elm",
        "apples",
        "message",
        json!({"message":"Ready", "sender_room_id":"orchard", "sender_agent_id":"elm"}),
    );
    message.urgent = true;
    f.apply(Operation::Send {
        task: "pick".into(),
        prompt: "pick".into(),
        event: message,
    });
    let first = front(&f.store).unwrap();
    assert_eq!(first.kind, "message");
    handled(&f.store, &first);
    record(&f.store, end("elm", "pick", json!({})));
    assert!(front(&f.store).is_none());
    assert_eq!(f.store.agent_inbox(ROOM, LEAD, 0).unwrap().len(), 2);
    let next = record(&f.store, end("elm", "later", json!({})));
    assert_eq!(front(&f.store), Some(next));
}

#[test]
fn receipt_and_replaced_wait_never_wake_but_delivery_failure_does() {
    let f = tests::Fixture::new();
    record(
        &f.store,
        occurrence(
            ROOM,
            LEAD,
            "ash",
            "receipt",
            MESSAGE_DELIVERED,
            json!({"delivery":"started_next_turn"}),
        ),
    );
    record(
        &f.store,
        end(
            "ash",
            "old",
            json!({"continues_in_task":"new","notify":"every_turn"}),
        ),
    );
    let failed = record(
        &f.store,
        occurrence(ROOM, LEAD, "ash", "lost", "message_turn_failed", json!({})),
    );
    assert_eq!(front(&f.store), Some(failed));
}

#[test]
fn an_open_assignment_without_work_or_a_question_needs_one_plain_notice() {
    let f = tests::Fixture::new();
    let stopped = occurrence(
        ROOM,
        LEAD,
        "ash",
        "child-blocked-pick-1",
        "child_blocked",
        json!({"child_alias":"ash","child_task_id":"pick","needs_answer":false,"notify":"inbox_only"}),
    );
    record(&f.store, stopped.clone());
    record(&f.store, stopped);
    let first = front(&f.store).unwrap();
    assert_eq!(
        first.payload["wake_summary"],
        "ash: task still open, nothing running or scheduled"
    );
    handled(&f.store, &first);
    assert!(front(&f.store).is_none());
}

#[test]
fn worked_since_is_quiet_except_for_an_unseen_failure() {
    let f = tests::Fixture::new();
    record(&f.store, end("ash", "old", json!({"worked_since":true})));
    let failed = record(
        &f.store,
        end(
            "ash",
            "cut",
            json!({"worked_since":true,"success":false,"notify":"inbox_only"}),
        ),
    );
    assert_eq!(front(&f.store), Some(failed.clone()));
    handled(&f.store, &failed);
    record(
        &f.store,
        end(
            "ash",
            "cut",
            json!({"worked_since":true,"success":false,"notify":"inbox_only"}),
        ),
    );
    assert!(front(&f.store).is_none());
}
