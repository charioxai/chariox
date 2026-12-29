// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The owner ends a wait from the agent's pane: the sources stop, nobody is woken, and the task
//! is no longer registered for the wait.
use super::*;

fn cancel(f: &Fixture, owner: &str) -> Result<Vec<AgentWake>, DaemonError> {
    let started_at_ms = f.task().wait.expect("the task waits").started_at_ms;
    f.store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: "p".into(),
            room: "room".into(),
            owner: owner.into(),
            started_at_ms,
        })
        .map(|outcome| match outcome {
            Outcome::OwnerCancelled { wakes, .. } => wakes,
            other => panic!("unexpected {other:?}"),
        })
}

fn live_registrations(f: &Fixture) -> usize {
    f.store
        .agent_registrations("p")
        .unwrap()
        .iter()
        .filter(|registration| registration.live)
        .count()
}

#[test]
fn cancelling_a_timer_wait_stops_the_timer_without_waking_the_agent() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(5_000_000), None);
    f.wait_on(&["t1"]);
    let wakes = cancel(&f, "owner").unwrap();
    assert_eq!(wakes.len(), 1);
    assert_eq!(f.wake("t1").state, "cancelled");
    assert_eq!(
        live_registrations(&f),
        0,
        "the agent is no longer registered"
    );
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert!(
        task.obligations.iter().all(|o| !o.requires_resolution()),
        "{:?}",
        task.obligations
    );
    assert!(
        f.inbox().is_empty(),
        "cancelling is not a wake: {:?}",
        f.inbox()
    );
    f.apply(Operation::FireWakes { now: 9_000_000 });
    assert!(f.inbox().is_empty(), "the stopped timer never fires");
}

#[test]
fn cancelling_a_process_wait_waits_for_the_exit_and_still_wakes_nobody() {
    let f = Fixture::new();
    f.create("proc", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "proc".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["proc"]);
    let wakes = cancel(&f, "owner").unwrap();
    assert_eq!(
        wakes[0].state, "cancelling",
        "the supervisor still has to stop the process"
    );
    assert_eq!(f.task().state, ExecutionState::Done);
    f.apply(Operation::ProcessExited {
        id: "proc".into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 50,
    });
    assert!(
        f.inbox().is_empty(),
        "the exit of a cancelled wait wakes nobody: {:?}",
        f.inbox()
    );
}

#[test]
fn only_the_task_owner_cancels_a_wait_that_is_going_on() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(5_000_000), None);
    f.wait_on(&["t1"]);
    assert!(cancel(&f, "intruder").is_err());
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(f.wake("t1").state, "scheduled");
    let started_at_ms = f.task().wait.unwrap().started_at_ms;
    cancel(&f, "owner").unwrap();
    let again = f.store.agent_lifecycle(Operation::CancelOwnerWait {
        task: "p".into(),
        room: "room".into(),
        owner: "owner".into(),
        started_at_ms,
    });
    assert!(
        again.is_err(),
        "a task that no longer waits has nothing to cancel"
    );
}

#[test]
fn row_2274_cancel_wait_closes_wait_when_watch_ended_and_was_purged() {
    let f = Fixture::new();
    f.create("old-watch", "timer", Some(1_000), None);
    f.wait_on(&["old-watch"]);
    f.apply(Operation::FireWakes { now: 2_000 });
    let receipt = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: receipt,
        handled: false,
        now: 2_500,
        reader: None,
    });
    // Simulate finished-wake retention dropping the old watch from `agent_wakes`.
    f.store
        .agent_ledger_sql_for_test("DELETE FROM agent_wakes WHERE id='old-watch'");
    assert!(f.store.agent_wake("old-watch").unwrap().is_none());
    assert_eq!(f.task().state, ExecutionState::Waiting);

    let wakes = cancel(&f, "owner").expect("cancel_wait must close a wait whose watch is gone");
    assert!(wakes.is_empty());
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert!(task.wait.is_none());
    assert!(!task.reason.is_empty());
    assert!(
        task.obligations.iter().all(|o| !o.requires_resolution()),
        "{:?}",
        task.obligations
    );
}

#[test]
fn row_2274_cancel_wait_still_refuses_when_other_live_open_work_exists() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(5_000_000), None);
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: Some("run".into()),
        id: "live-delegate".into(),
        kind: "delegate".into(),
        resource: Some("child-agent".into()),
        now: 15,
    });
    f.wait_on(&["t1"]);
    let err = cancel(&f, "owner").unwrap_err();
    assert!(
        err.to_string().contains("the agent has other open work"),
        "{err}"
    );
    assert_eq!(f.task().state, ExecutionState::Waiting);
}

#[test]
fn row_2274_sweep_closes_expired_wait_whose_watch_is_gone_and_outcome_already_delivered() {
    let f = Fixture::new();
    f.create("old-watch", "timer", Some(1_000), None);
    f.wait_on(&["old-watch"]);
    let deadline = f.task().wait.unwrap().deadline_ms.unwrap();
    f.apply(Operation::FireWakes { now: 2_000 });
    let receipt = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: receipt,
        handled: false,
        now: 2_500,
        reader: None,
    });
    f.store
        .agent_ledger_sql_for_test("DELETE FROM agent_wakes WHERE id='old-watch'");

    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: deadline + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!("expected Swept");
    };
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert!(task.wait.is_none());
    assert!(!task.reason.is_empty());
    assert!(changed.iter().any(|t| t.task_id == "p"));
}

#[test]
fn row_2274_sweep_closes_wait_after_deadline_wake_settled_without_re_yield() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(50_000_000), None);
    f.wait_on(&["t1"]);
    let deadline = f.task().wait.unwrap().deadline_ms.unwrap();

    // First sweep at deadline emits `deadline_reached`.
    f.apply(Operation::Sweep {
        now: deadline + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let timeout_event = f
        .inbox()
        .into_iter()
        .find(|e| e.kind == "deadline_reached")
        .expect("first sweep at deadline must emit deadline_reached");
    assert_eq!(f.task().state, ExecutionState::Waiting);

    // Another turn acknowledges the timeout event without resuming or re-yielding `p`.
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: timeout_event.sequence,
        handled: false,
        now: deadline + 2,
        reader: None,
    });

    // Next sweep must close the expired wait instead of leaving it open forever.
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: deadline + 3,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!("expected Swept");
    };
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert!(task.wait.is_none());
    assert!(!task.reason.is_empty());
    assert!(changed.iter().any(|t| t.task_id == "p"));
}

#[test]
fn row_2274_sweep_closes_wait_when_watch_disappeared_and_recheck_settled() {
    let f = Fixture::new();
    f.create("gone-watch", "timer", Some(50_000_000), None);
    f.wait_on(&["gone-watch"]);
    let deadline = f.task().wait.unwrap().deadline_ms.unwrap();
    // Watch row vanishes from `agent_wakes` while the registration still claims `live: true`.
    f.store
        .agent_ledger_sql_for_test("DELETE FROM agent_wakes WHERE id='gone-watch'");

    // Sweep before deadline retires the dead registration and emits `wait_recheck`.
    f.apply(Operation::Sweep {
        now: deadline / 2,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert_eq!(
        live_registrations(&f),
        0,
        "gone watch registration must be retired"
    );
    let recheck = f
        .inbox()
        .into_iter()
        .find(|e| e.kind == "wait_recheck")
        .expect("sweep must emit wait_recheck for gone watch");

    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: recheck.sequence,
        handled: false,
        now: deadline / 2 + 1,
        reader: None,
    });

    // Next sweep closes the wait whose watch is gone and whose recheck already settled.
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: deadline / 2 + 2,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!("expected Swept");
    };
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert!(task.wait.is_none());
    assert!(!task.reason.is_empty());
    assert!(changed.iter().any(|t| t.task_id == "p"));
}

#[test]
fn row_2725_cancel_owner_wait_stops_detached_wakes_on_working_and_blocked_tasks() {
    let f = Fixture::new();
    assert_eq!(f.task().state, ExecutionState::Working);
    let t1 = f.create("t1", "timer", Some(5_000_000), None);
    let t2 = f.create("t2", "timer", Some(6_000_000), None);
    assert_eq!(t2.created_at_ms, t1.created_at_ms);
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: Some("run".into()),
        id: "live-delegate".into(),
        kind: "delegate".into(),
        resource: Some("child-agent".into()),
        now: 15,
    });

    let Outcome::OwnerCancelled { wakes, notice } = f
        .store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: "p".into(),
            room: "room".into(),
            owner: "owner".into(),
            started_at_ms: t1.created_at_ms,
        })
        .expect("CancelOwnerWait must cancel detached timers on a Working task")
    else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    let cancelled_ids: Vec<&str> = wakes.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(cancelled_ids, vec!["t1", "t2"]);
    assert_eq!(f.wake("t1").state, "cancelled");
    assert_eq!(f.wake("t2").state, "cancelled");
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Working);
    assert!(
        task.obligations
            .iter()
            .any(|o| o.id == "live-delegate" && o.requires_resolution()),
        "live delegate obligation must stay untouched"
    );
    assert!(
        f.store.agent_armed_timers().unwrap().is_empty(),
        "cancelled detached timers must not stay armed"
    );

    // Also verify a Blocked (failed/interrupted) task's detached timer cancels cleanly.
    let t3 = f.create("t3", "timer", Some(7_000_000), None);
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "turn failed".into(),
    });
    assert_eq!(f.task().state, ExecutionState::Blocked);
    let Outcome::OwnerCancelled { wakes, notice } = f
        .store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: "p".into(),
            room: "room".into(),
            owner: "owner".into(),
            started_at_ms: t3.created_at_ms,
        })
        .expect("CancelOwnerWait must cancel detached timer on a Blocked task")
    else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert_eq!(wakes.len(), 1);
    assert_eq!(wakes[0].id, "t3");
    assert_eq!(f.wake("t3").state, "cancelled");
    assert_eq!(f.task().state, ExecutionState::Blocked);
    assert!(
        f.store.agent_armed_timers().unwrap().is_empty(),
        "cancelled detached timer on Blocked task must not stay armed"
    );
    let again = f.store.agent_lifecycle(Operation::CancelOwnerWait {
        task: "p".into(),
        room: "room".into(),
        owner: "owner".into(),
        started_at_ms: t3.created_at_ms,
    });
    assert!(
        again.is_err(),
        "repeating CancelOwnerWait once detached timers are cancelled must report stale wait"
    );
}

#[test]
fn row_2725_a_stopped_timer_cannot_strand_a_turn_either_side_of_yield() {
    for all in [false, true] {
        for already_yielded in [false, true] {
            let f = Fixture::new();
            let timer = f.create("t", "timer", Some(5_000_000), None);
            let request = || Operation::Yield {
                task: "p".into(),
                prompt: "p".into(),
                registrations: vec![timer.registration_id.clone()],
                cursor: 0,
                deadline: Some(10_000_000),
                reason: "timer".into(),
                now: 20,
            };
            if already_yielded {
                f.apply(request());
            }
            f.apply(if all {
                Operation::CancelOwnerWait {
                    task: "p".into(),
                    room: "room".into(),
                    owner: "owner".into(),
                    started_at_ms: timer.created_at_ms,
                }
            } else {
                Operation::CancelOwnerWake {
                    id: timer.id.clone(),
                    room: "room".into(),
                    owner: "owner".into(),
                }
            });
            assert_eq!(live_registrations(&f), 0);
            if !already_yielded {
                let error = f.store.agent_lifecycle(request()).unwrap_err();
                assert!(error.to_string().contains("nothing to wait on"), "{error}");
            }
            f.apply(Operation::Settle {
                room: "room".into(),
                agent: "agent".into(),
                prompt: "p".into(),
                run: "run".into(),
                has_answer: true,
                cancelled: false,
                now: 30,
            });
            assert_eq!(f.task().state, ExecutionState::Done);
            assert!(f.task().wait.is_none());
            assert!(f.inbox().iter().all(|e| e.state == "handled"));
        }
    }
}

#[test]
fn row_2725_a_turn_yielding_during_a_process_stop_gets_its_exit() {
    let f = Fixture::new();
    let proc = f.create("proc", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: proc.id.clone(),
        pid: 42,
        now: 15,
    });
    f.apply(Operation::CancelOwnerWait {
        task: "p".into(),
        room: "room".into(),
        owner: "owner".into(),
        started_at_ms: proc.created_at_ms,
    });
    assert_eq!(f.wake("proc").state, "cancelling");
    f.wait_on(&["proc"]);
    f.apply(Operation::ProcessExited {
        id: proc.id.clone(),
        exit_code: Some(143),
        tail: String::new(),
        now: 40,
    });
    assert_eq!(live_registrations(&f), 0);
    assert!(f
        .inbox()
        .iter()
        .any(|e| e.source_id == proc.id && e.state == "pending"));
}
