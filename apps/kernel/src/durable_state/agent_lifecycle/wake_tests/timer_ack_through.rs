//! Row 897: `AckEach` (`through`) must never acknowledge another task's timer events.
use super::*;

#[test]
fn ack_each_skips_another_tasks_recurring_and_oneshot_timer_events() {
    let f = Fixture::new();
    // Task `p` arms a recurring heartbeat timer and a one-shot timer, then waits on both.
    f.create("p-heartbeat", "timer", Some(1_000), Some(60_000));
    f.create("p-once", "timer", Some(1_000), None);
    f.wait_on(&["p-heartbeat", "p-once"]);
    f.wakes(Operation::FireWakes { now: 2_000 });

    let events = f.inbox();
    let heartbeat = events
        .iter()
        .find(|e| e.source_id == "p-heartbeat")
        .expect("recurring timer_fired event")
        .clone();
    let once = events
        .iter()
        .find(|e| e.source_id == "p-once")
        .expect("one-shot timer source_completed event")
        .clone();
    assert_eq!(heartbeat.kind, "timer_fired");
    assert_eq!(once.kind, "source_completed");
    assert_eq!(heartbeat.state, "pending");
    assert_eq!(once.state, "pending");

    // A separate turn `other` runs and receives an ordinary message after both timers.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "other".into(),
        run: Some("run".into()),
        now: 3_000,
    });
    let Outcome::Event(msg) = f.apply(Operation::Occur(occurrence(
        "room",
        "agent",
        "peer",
        "msg-after-timers",
        "message",
        serde_json::json!({"message": "hello"}),
    ))) else {
        panic!("message event")
    };

    // `other` runs a range ack covering all three sequences with `handled: true`.
    let Outcome::AckedEach {
        acknowledged,
        unsettled,
        other_work,
    } = f.apply(Operation::AckEach {
        room: "room".into(),
        agent: "agent".into(),
        sequences: vec![heartbeat.sequence, once.sequence, msg.sequence],
        handled: true,
        now: 3_100,
        reader: Some(InboxReader {
            task: "other".into(),
            prompt: "other".into(),
        }),
    })
    else {
        panic!("expected AckedEach outcome")
    };
    assert_eq!(
        acknowledged,
        vec![msg.sequence],
        "other task's range ack must skip p's timer events"
    );
    assert!(unsettled.is_empty());
    assert_eq!(other_work, vec![heartbeat.sequence, once.sequence]);

    let after = f.inbox();
    assert_eq!(
        after
            .iter()
            .find(|e| e.sequence == heartbeat.sequence)
            .unwrap()
            .state,
        "pending",
        "other task must not acknowledge p's recurring timer_fired"
    );
    assert_eq!(
        after
            .iter()
            .find(|e| e.sequence == once.sequence)
            .unwrap()
            .state,
        "pending",
        "other task must not acknowledge p's one-shot timer completion"
    );
    assert_eq!(
        after
            .iter()
            .find(|e| e.sequence == msg.sequence)
            .unwrap()
            .state,
        "handled"
    );
    let task_p = f
        .store
        .agent_task("p")
        .unwrap()
        .expect("task p still exists");
    assert_eq!(task_p.state, ExecutionState::Waiting);
    assert!(
        task_p
            .obligations
            .iter()
            .any(|o| o.id == "p-once" && o.status == "settling"),
        "p's one-shot timer obligation must stay settling: {:?}",
        task_p.obligations
    );

    // Task `p` itself CAN range-ack its own timer events.
    let Outcome::AckedEach { acknowledged, .. } = f.apply(Operation::AckEach {
        room: "room".into(),
        agent: "agent".into(),
        sequences: vec![heartbeat.sequence, once.sequence],
        handled: true,
        now: 3_200,
        reader: Some(InboxReader {
            task: "p".into(),
            prompt: "p".into(),
        }),
    }) else {
        panic!("expected AckedEach outcome")
    };
    assert_eq!(acknowledged, vec![heartbeat.sequence, once.sequence]);
    let after = f.inbox();
    assert!(after.iter().all(|e| e.state == "handled"), "{after:?}");
}
