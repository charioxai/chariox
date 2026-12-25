//! An agent may always end its turn: open timers it does not wait on never refuse a yield or a
//! turn end, and they outlive the turn like a watched process: arming a timer means "wake me".
//! Row 525: a timer dropped with the turn left its agent idle with nothing armed.
use super::*;

fn settle(f: &Fixture) -> AgentTaskExecution {
    let Outcome::Settled { task, correction } = f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 30,
    }) else {
        panic!("the turn did not settle")
    };
    assert!(!correction, "ending the turn is never corrected");
    task
}

#[test]
fn a_yield_that_leaves_a_timer_out_waits_on_the_named_one_and_keeps_the_other_open() {
    let f = Fixture::new();
    f.create("waited", "timer", Some(1_000), None);
    f.create("left", "timer", Some(2_000), None);
    f.wait_on(&["waited"]);
    assert_eq!(
        f.task().wait.unwrap().registration_ids,
        ["completion-waited"]
    );
    assert_eq!(f.wake("left").state, "scheduled");
    assert_eq!(f.wake("waited").state, "scheduled");
}

fn open_after_turn_events(f: &Fixture) -> usize {
    f.inbox()
        .iter()
        .filter(|e| {
            crate::durable_state::agent_lifecycle::is_open(e) && e.payload["after_turn"] == true
        })
        .count()
}

#[test]
fn a_turn_that_ends_without_a_wait_keeps_its_timer_and_the_timer_wakes_the_agent() {
    let f = Fixture::new();
    f.create("once", "timer", Some(1_000), None);
    assert_eq!(settle(&f).state, ExecutionState::Done);
    assert_eq!(
        f.wake("once").state,
        "scheduled",
        "the timer outlives the turn"
    );
    assert_eq!(open_after_turn_events(&f), 0);
    f.apply(Operation::FireWakes { now: 2_000 });
    assert_eq!(f.wake("once").state, "fired");
    assert_eq!(open_after_turn_events(&f), 1, "{:?}", f.inbox());
}

fn handle(f: &Fixture, sequence: u64, now: u64) {
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence,
        handled: true,
        reader: None,
        now,
    });
}

/// Row 619 (a): an agent that arms "every N" made a schedule on itself. It keeps firing after the
/// turn ends, each fire a wake of the agent, until the agent or the person cancels it.
#[test]
fn a_recurring_timer_left_by_a_turn_keeps_waking_the_agent_until_cancelled() {
    let f = Fixture::new();
    f.create("heartbeat", "timer", Some(2_000), Some(60_000));
    assert_eq!(settle(&f).state, ExecutionState::Done);
    for (fire, now) in [(1, 2_000), (2, 62_000), (3, 122_000)] {
        f.apply(Operation::FireWakes { now });
        let wake = f.wake("heartbeat");
        assert_eq!(
            (wake.state.as_str(), wake.fire_count, wake.next_due_ms),
            ("scheduled", fire, Some(now + 60_000)),
            "fire {fire}: {wake:?}"
        );
        assert_eq!(open_after_turn_events(&f), 1, "fire {fire} wakes the agent");
        let woke = f.inbox().last().unwrap().sequence;
        handle(&f, woke, now + 1_000);
    }
    // Row 619 (b): the person cancels it from the agent's pane.
    f.apply(Operation::CancelOwnerWake {
        id: "heartbeat".into(),
        room: "room".into(),
        owner: "owner".into(),
    });
    assert_eq!(f.wake("heartbeat").state, "cancelled");
    f.apply(Operation::FireWakes { now: 500_000 });
    assert_eq!(
        f.wake("heartbeat").fire_count,
        3,
        "a cancelled schedule never fires"
    );
    let fires = f.inbox().iter().filter(|e| e.kind == "timer_fired").count();
    assert_eq!(fires, 3, "{:?}", f.inbox());
}

/// Row 619 (c), and the overdue timer of 11-30 02:51Z: a fire due while the earlier one still waits
/// for the agent (queued behind its turn) is not held past due and does not fire late on its own.
/// It counts on the queued fire, the one delivery at turn end, and the next fire stays an interval
/// ahead: no burst when the agent reads the queued one.
#[test]
fn a_fire_due_while_the_earlier_one_is_queued_counts_on_it_and_the_next_stays_ahead() {
    let f = Fixture::new();
    f.create("heartbeat", "timer", Some(60_000), Some(60_000));
    assert_eq!(settle(&f).state, ExecutionState::Done);
    f.apply(Operation::FireWakes { now: 60_000 });
    let queued = f.inbox().last().unwrap().sequence;
    for now in [120_500, 180_500] {
        f.apply(Operation::FireWakes { now });
    }
    let wake = f.wake("heartbeat");
    assert_eq!(
        (
            wake.state.as_str(),
            wake.fire_count,
            wake.next_due_ms,
            wake.missed_fires
        ),
        ("scheduled", 1, Some(240_000), 2),
        "the timer is held past due: {wake:?}"
    );
    let inbox = f.inbox();
    assert_eq!(inbox.len(), 1, "one delivery: {inbox:?}");
    assert_eq!(inbox[0].payload["missed_fires"], 2, "{inbox:?}");
    handle(&f, queued, 200_000);
    f.apply(Operation::FireWakes { now: 200_001 });
    assert_eq!(
        f.inbox().len(),
        1,
        "reading the queued fire fires nothing late"
    );
    f.apply(Operation::FireWakes { now: 240_000 });
    let wake = f.wake("heartbeat");
    assert_eq!((wake.fire_count, wake.next_due_ms), (2, Some(300_000)));
    assert_eq!(f.inbox().last().unwrap().payload["missed_fires"], 0);
}

/// Row 619 (d): the agent's end (Stop ends every task's open work, a done turn's too) removes it.
#[test]
fn the_agents_end_removes_a_recurring_timer_left_by_a_turn() {
    let f = Fixture::new();
    f.create("heartbeat", "timer", Some(2_000), Some(60_000));
    assert_eq!(settle(&f).state, ExecutionState::Done);
    f.apply(Operation::FireWakes { now: 2_000 });
    // Stop asks for the end of the work the done turn retains, then cancels each of its wakes.
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    f.apply(Operation::CancelWake {
        id: "heartbeat".into(),
        task: "p".into(),
        prompt: None,
        pending: false,
    });
    assert_eq!(f.wake("heartbeat").state, "cancelled");
    f.apply(Operation::FireWakes { now: 500_000 });
    assert_eq!(f.wake("heartbeat").fire_count, 1);
}

#[test]
fn a_timer_left_by_a_turn_still_wakes_the_agent_after_a_kernel_restart() {
    let mut f = Fixture::new();
    f.create("once", "timer", Some(1_000), None);
    assert_eq!(settle(&f).state, ExecutionState::Done);
    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
    assert_eq!(f.wake("once").state, "scheduled");
    f.apply(Operation::FireWakes { now: 2_000 });
    assert_eq!(f.wake("once").state, "fired");
    assert_eq!(open_after_turn_events(&f), 1);
}

#[test]
fn cancel_wake_still_cancels_a_timer_left_by_a_turn() {
    let f = Fixture::new();
    f.create("once", "timer", Some(1_000), None);
    assert_eq!(settle(&f).state, ExecutionState::Done);
    // A later turn of the agent cancels it, as `chariox.events.cancel_wake` does.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: Some("run".into()),
        now: 40,
    });
    f.apply(Operation::CancelWake {
        id: "once".into(),
        task: "later".into(),
        prompt: Some("later".into()),
        pending: false,
    });
    assert_eq!(f.wake("once").state, "cancelled");
    f.apply(Operation::FireWakes { now: 2_000 });
    assert_eq!(f.wake("once").state, "cancelled");
    assert_eq!(open_after_turn_events(&f), 0);
}

#[test]
fn a_yielded_timer_still_wakes_its_waiting_task() {
    let f = Fixture::new();
    f.create("waited", "timer", Some(1_000), None);
    f.wait_on(&["waited"]);
    f.apply(Operation::FireWakes { now: 2_000 });
    assert_eq!(f.wake("waited").state, "fired");
    assert_eq!(
        open_after_turn_events(&f),
        0,
        "the task is waiting, not done"
    );
    assert!(
        f.inbox()
            .iter()
            .any(crate::durable_state::agent_lifecycle::is_open),
        "{:?}",
        f.inbox()
    );
}
