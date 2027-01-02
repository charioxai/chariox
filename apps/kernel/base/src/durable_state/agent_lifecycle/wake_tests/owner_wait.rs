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

#[test]
fn v014_last_wait_stop_single_timer_closes_wait_quietly_and_repeated_cancel_is_noop() {
    let f = Fixture::new();
    let timer = f.create("t1", "timer", Some(5_000_000), None);
    f.wait_on(&["t1"]);

    let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
        id: timer.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert_eq!(wakes.len(), 1);
    assert_eq!(wakes[0].state, "cancelled");
    assert!(notice, "sole timer stop closes wait with notice=true");
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert_eq!(task.reason, CANCELLED_WAIT_REASON);
    assert_eq!(live_registrations(&f), 0);
    assert!(
        f.inbox()
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "no pending source_lost may remain to wake the agent: {:?}",
        f.inbox()
    );

    let before_inbox = f.inbox();
    let rev_before = task.revision;
    let Outcome::OwnerCancelled {
        notice: repeat_notice,
        ..
    } = f.apply(Operation::CancelOwnerWake {
        id: timer.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerCancelled on repeat");
    };
    assert!(repeat_notice);
    assert_eq!(f.task().revision, rev_before);
    assert_eq!(f.inbox(), before_inbox);
}

#[test]
fn v014_last_wait_stop_two_stops_expire_earlier_cancel_notice_and_end_quietly() {
    let f = Fixture::new();
    let t1 = f.create("t1", "timer", Some(5_000_000), None);
    let t2 = f.create("t2", "timer", Some(6_000_000), None);
    f.wait_on(&["t1", "t2"]);

    // First Stop leaves t2 running: task stays Waiting with no pending source_lost (row 3029).
    let Outcome::OwnerCancelled {
        notice: first_notice,
        ..
    } = f.apply(Operation::CancelOwnerWake {
        id: t1.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerCancelled");
    };
    assert!(first_notice);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(
        f.inbox()
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "row 3029: stopping one of two timers must not leave a pending source_lost: {:?}",
        f.inbox()
    );
    assert!(
        !f.store.agent_has_unread_work("room", "agent").unwrap(),
        "row 3029: stopping one of two timers must not start a turn"
    );

    // Second Stop ends the last timer: earlier pending source_lost MUST expire too so no turn starts.
    let Outcome::OwnerCancelled {
        notice: second_notice,
        ..
    } = f.apply(Operation::CancelOwnerWake {
        id: t2.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerCancelled");
    };
    assert!(second_notice);
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert_eq!(task.reason, CANCELLED_WAIT_REASON);
    assert!(
        f.inbox()
            .iter()
            .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
        "both pending source_lost receipts must be expired: {:?}",
        f.inbox()
    );
    assert!(
        !f.store.agent_has_unread_work("room", "agent").unwrap(),
        "two stops in sequence must leave zero deliverable work"
    );
}

#[test]
fn v014_last_wait_stop_timer_with_card_keeps_wait_open_and_card_untouched() {
    let f = Fixture::new();
    let timer = f.create("t1", "timer", Some(5_000_000), None);
    let mut card = timer.clone();
    card.id = "card-1".into();
    card.registration_id = "completion-card-1".into();
    card.kind = "interaction".into();
    card.label = "Approve deploy".into();
    card.state = "starting".into();
    f.apply(Operation::ArmWake {
        task: "p".into(),
        prompt: "p".into(),
        wake: Box::new(card.clone()),
    });
    f.wait_on(&["t1", "card-1"]);

    let Outcome::OwnerCancelled { notice, .. } = f.apply(Operation::CancelOwnerWake {
        id: timer.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert_eq!(f.wake("t1").state, "cancelled");
    assert_eq!(f.wake(&card.id).state, "starting");
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(live_registrations(&f), 1);
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
}

#[test]
fn v014_last_wait_stop_timer_with_sub_agent_yielded_and_unyielded_keeps_sub_agent_untouched() {
    for yielded_sub_agent in [true, false] {
        let f = Fixture::new();
        let timer = f.create("t1", "timer", Some(5_000_000), None);
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "sub-1".into(),
            kind: "delegate".into(),
            resource: Some("child-agent".into()),
            now: 12,
        });
        f.apply(Operation::DispatchReceipt {
            id: "sub-1".into(),
            accepted: true,
            resource: Some("child-agent".into()),
        });
        if yielded_sub_agent {
            f.wait_on(&["t1", "sub-1"]);
        } else {
            f.wait_on(&["t1"]);
        }

        let Outcome::OwnerCancelled { notice, .. } = f.apply(Operation::CancelOwnerWake {
            id: timer.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert!(notice, "yielded_sub_agent={yielded_sub_agent}");
        assert_eq!(f.wake("t1").state, "cancelled");
        assert!(
            !f.store.agent_has_unread_work("room", "agent").unwrap(),
            "yielded_sub_agent={yielded_sub_agent}: stopping timer must not start a turn"
        );
        let task = f.task();
        assert_eq!(
            task.state,
            ExecutionState::Waiting,
            "yielded_sub_agent={yielded_sub_agent}: task must stay Waiting"
        );
        assert!(
            task.obligations
                .iter()
                .any(|o| o.id == "sub-1" && o.status == "open"),
            "yielded_sub_agent={yielded_sub_agent}: sub-agent obligation must stay open: {:?}",
            task.obligations
        );
        if yielded_sub_agent {
            assert_eq!(live_registrations(&f), 1);
        }
    }
}

#[test]
fn v014_last_wait_stop_timer_folded_between_draw_and_click_keeps_folded_timer_alive() {
    let f = Fixture::new();
    // Older task p waits on folded-t with deadline 100.
    let folded = f.create("folded-t", "timer", Some(5_000_000), None);
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec![folded.registration_id.clone()],
        cursor: 0,
        deadline: Some(100),
        reason: "older wait".into(),
        now: 20,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 25,
    });

    // Newer task p2 waits on drawn-t (drawn alone in the UI).
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p2".into(),
        run: Some("run2".into()),
        now: 30,
    });
    let drawn: AgentWake = serde_json::from_value(serde_json::json!({
        "id": "drawn-t", "task_id": "p2", "room_id": "room", "agent_id": "agent",
        "registration_id": "completion-drawn-t", "kind": "timer", "label": "drawn-t",
        "state": "scheduled", "created_at_ms": 30, "verified_at_ms": 30,
        "next_due_ms": 5_000_000, "interval_ms": null, "command": [],
        "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
    f.apply(Operation::CreateWake {
        task: "p2".into(),
        prompt: "p2".into(),
        wake: drawn.clone(),
    });
    f.apply(Operation::Yield {
        task: "p2".into(),
        prompt: "p2".into(),
        registrations: vec![drawn.registration_id.clone()],
        cursor: 0,
        deadline: Some(9_000_000),
        reason: "newer wait".into(),
        now: 40,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p2".into(),
        run: "run2".into(),
        has_answer: true,
        cancelled: false,
        now: 45,
    });

    // Sweep at t=200 folds older task p's timer into p2 without changing p2.wait.started_at_ms.
    f.apply(Operation::Sweep {
        now: 200,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let p2_before = f.store.agent_task("p2").unwrap().unwrap();
    assert_eq!(p2_before.wait.as_ref().unwrap().registration_ids.len(), 2);

    // Person clicks X on drawn-t: only drawn-t stops; folded-t stays live and p2 stays Waiting.
    let Outcome::OwnerCancelled { notice, .. } = f.apply(Operation::CancelOwnerWake {
        id: drawn.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert_eq!(f.wake("drawn-t").state, "cancelled");
    assert_eq!(f.wake("folded-t").state, "scheduled");
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    let p2_after = f.store.agent_task("p2").unwrap().unwrap();
    assert_eq!(p2_after.state, ExecutionState::Waiting);
    assert!(f
        .store
        .agent_registrations("p2")
        .unwrap()
        .iter()
        .any(|r| r.source_id == "folded-t" && r.live));
}

#[test]
fn v014_last_wait_stop_goal_wait_stays_waiting() {
    let f = Fixture::new();
    let due = 55 * 60_000 + 10;
    goal_waits::start(&f, due);
    goal_waits::yield_on(&f, "p", 20, due);
    goal_waits::settle(&f, "p", 30, true);
    goal_waits::assess_waiting(&f, 31, 600_031);
    assert_eq!(f.task().state, ExecutionState::Waiting);

    let Outcome::OwnerCancelled { notice, .. } = f.apply(Operation::CancelOwnerWake {
        id: "timer".into(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert_eq!(f.wake("timer").state, "cancelled");
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(f.task().goal.is_some());
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
}

#[test]
fn v014_last_wait_stop_watched_process_ends_quietly_on_exit_and_tells_agent_if_lost() {
    // 1) Watched process stopped by owner -> supervisor confirms exit -> wait ends quietly, no turn,
    //    passive work_cancelled notice kept for next turn.
    {
        let f = Fixture::new();
        let proc = f.create("proc", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4242,
            now: 15,
        });
        f.wait_on(&["proc"]);

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert_eq!(wakes[0].state, "cancelling");
        assert!(
            !notice,
            "process wait settles when supervisor confirms exit"
        );
        assert_eq!(f.task().state, ExecutionState::Waiting);

        f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: Some(143),
            tail: String::new(),
            now: 40,
        });
        assert_eq!(f.wake("proc").state, "cancelled");
        let task = f.task();
        assert_eq!(task.state, ExecutionState::Done);
        assert!(task.wait.is_none());
        assert_eq!(task.reason, CANCELLED_WAIT_REASON);
        assert!(
            f.inbox()
                .iter()
                .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
            "confirmed process cancel must not leave pending source_lost: {:?}",
            f.inbox()
        );
        assert!(
            !f.store.agent_has_unread_work("room", "agent").unwrap(),
            "confirmed process cancel must not start a turn"
        );
        assert_eq!(
            f.inbox()
                .iter()
                .filter(|e| e.kind == "work_cancelled" && e.source_id == "proc")
                .count(),
            1,
            "next turn must learn of the cancelled process wait once: {:?}",
            f.inbox()
        );
    }

    // 2) Watched process that cannot be stopped (exit_code = None / lost) -> still told to the agent.
    {
        let f = Fixture::new();
        let proc = f.create("proc-stuck", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4243,
            now: 15,
        });
        f.wait_on(&["proc-stuck"]);

        f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        assert_eq!(f.wake("proc-stuck").state, "cancelling");

        f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: None,
            tail: "process_lost: could not be stopped".into(),
            now: 40,
        });
        assert_eq!(f.wake("proc-stuck").state, "lost");
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert!(
            f.inbox().iter().any(|e| {
                e.source_id == "proc-stuck"
                    && e.kind == "source_lost"
                    && e.state == "pending"
                    && e.payload["public_answer"]["process_lost"] == true
            }),
            "unstoppable process must still tell the agent: {:?}",
            f.inbox()
        );
    }
}

#[test]
fn v014_last_wait_stop_cross_task_peer_follow_does_not_expire_other_tasks_receipt() {
    let f = Fixture::new();
    // Task A ("p") waits on two peer follows: peer-1 and peer-2.
    for (id, source) in [("reg-a1", "peer-1"), ("reg-a2", "peer-2")] {
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: id.into(),
                task_id: "p".into(),
                source_id: source.into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        });
    }
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg-a1".into(), "reg-a2".into()],
        cursor: 0,
        deadline: Some(5_000_000),
        reason: "task A waits on peer-1 and peer-2".into(),
        now: 20,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 25,
    });

    // Agent unsubscribes reg-a1 on Task A from a later turn: reg-a2 stays live so Task A keeps a
    // pending source_lost receipt on peer-1.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p-unsub".into(),
        run: Some("run-unsub".into()),
        now: 26,
    });
    f.apply(Operation::Unsubscribe {
        task: "p-unsub".into(),
        prompt: "p-unsub".into(),
        registration: "reg-a1".into(),
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p-unsub".into(),
        run: "run-unsub".into(),
        has_answer: true,
        cancelled: false,
        now: 27,
    });
    let task_a_receipt_seq = f
        .inbox()
        .into_iter()
        .find(|e| {
            e.kind == "source_lost"
                && e.state == "pending"
                && e.payload["task_id"] == "p"
                && e.payload["registration_id"] == "reg-a1"
        })
        .expect("Task A must keep its pending source_lost receipt")
        .sequence;

    // Task B ("p2") on the same agent waits solely on peer-1 (same source_id as reg-a1!).
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p2".into(),
        run: Some("run2".into()),
        now: 30,
    });
    f.apply(Operation::Subscribe {
        task: "p2".into(),
        prompt: "p2".into(),
        registration: Registration {
            id: "reg-b1".into(),
            task_id: "p2".into(),
            source_id: "peer-1".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });
    f.apply(Operation::Yield {
        task: "p2".into(),
        prompt: "p2".into(),
        registrations: vec!["reg-b1".into()],
        cursor: 0,
        deadline: Some(5_000_000),
        reason: "task B waits solely on peer-1".into(),
        now: 35,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p2".into(),
        run: "run2".into(),
        has_answer: true,
        cancelled: false,
        now: 40,
    });

    // Owner stops Task B's sole follow on peer-1: Task B must close quietly WITHOUT expiring
    // Task A's pending source_lost receipt on peer-1.
    let Outcome::OwnerFollowEnded {
        task: task_b,
        ended: b_ended,
        closed: b_closed,
    } = f.apply(Operation::EndOwnerFollow {
        registration: "reg-b1".into(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerFollowEnded");
    };
    assert!(b_ended, "Task B sole follow must report ended=true");
    assert!(b_closed, "Task B sole follow must close quietly");
    assert_eq!(task_b.state, ExecutionState::Done);
    assert_eq!(task_b.reason, CANCELLED_WAIT_REASON);
    let task_a_after = f
        .inbox()
        .into_iter()
        .find(|e| e.sequence == task_a_receipt_seq)
        .expect("Task A receipt row must still exist");
    assert_eq!(
        task_a_after.state, "pending",
        "stopping Task B's follow on peer-1 must not expire Task A's pending receipt: {task_a_after:?}"
    );
    assert_eq!(f.task().state, ExecutionState::Waiting);
}

#[test]
fn v014_last_wait_stop_placed_job_and_restart_while_cancelling() {
    let binding = LeasedProcessBinding {
        worker_kernel_id: "worker-k".into(),
        worker_machine_id: "worker-m".into(),
        execution_lease_id: "lease-1".into(),
        leased_agent_id: "leased-agent".into(),
        home_prompt_id: "p".into(),
        worker_provider_run_id: "worker-run".into(),
    };

    // 1) Placed job (`kind = "job"` + leased binding): CancelOwnerWake marks `cancelling` with
    //    CANCEL_ASKED_BY_OWNER; WakeOccurred(Succeeded) closes quietly with owner_wait_closed=true;
    //    WakeOccurred(Lost) leaves Waiting and reports lost.
    for (end, expect_closed) in [(WakeEnd::Succeeded, true), (WakeEnd::Lost, false)] {
        let f = Fixture::new();
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "job-1", "task_id": "p", "room_id": "room", "agent_id": "agent",
            "registration_id": "completion-job-1", "kind": "job", "label": "placed build",
            "state": "running", "created_at_ms": 10, "verified_at_ms": 10,
            "next_due_ms": null, "interval_ms": null, "command": ["cargo", "test"],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        f.apply(Operation::CreateLeasedWake {
            task: "p".into(),
            prompt: "p".into(),
            wake,
            binding: binding.clone(),
        });
        f.wait_on(&["job-1"]);

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: "job-1".into(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert_eq!(wakes[0].state, "cancelling");
        assert!(!notice);

        let Outcome::Wakes(settled) = f.apply(Operation::WakeOccurred {
            id: "job-1".into(),
            occurrence: "job-1-end".into(),
            kind: "job_finished".into(),
            payload: serde_json::json!({"exit_code": if expect_closed { 0 } else { 1 }}),
            summary: Some("job ended".into()),
            end: Some(end),
            now: 50,
        }) else {
            panic!("expected Wakes");
        };
        assert_eq!(settled.len(), 1);
        assert_eq!(owner_wait_closed(&settled[0]), expect_closed);
        if expect_closed {
            assert_eq!(f.task().state, ExecutionState::Done);
            assert_eq!(f.task().reason, CANCELLED_WAIT_REASON);
            assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
            assert_eq!(
                f.inbox()
                    .iter()
                    .filter(|e| e.kind == "work_cancelled" && e.source_id == "job-1")
                    .count(),
                1
            );
        } else {
            assert_eq!(f.wake("job-1").state, "lost");
            assert_eq!(f.task().state, ExecutionState::Waiting);
            assert!(f.inbox().iter().any(|e| e.source_id == "job-1"
                && e.kind == "source_lost"
                && e.state == "pending"));
        }
    }

    // 2) Restart while `cancelling`: durable detail survives reload so hot-reload exit closes
    //    quietly, whereas cold-restart loss (`exit_code: None`) still tells the agent.
    for (exit_code, expect_closed) in [(Some(143), true), (None, false)] {
        let f = Fixture::new();
        let proc = f.create("proc-restart", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 5555,
            now: 15,
        });
        f.wait_on(&["proc-restart"]);
        f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        // Reload from SQLite (simulating hot-reload / restart recovery) and verify persisted mark.
        let reloaded = f.store.agent_wake(&proc.id).unwrap().unwrap();
        assert_eq!(reloaded.state, "cancelling");
        assert_eq!(reloaded.detail["cancel_asked_by_owner"], true);

        let Outcome::Wakes(settled) = f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code,
            tail: if exit_code.is_none() {
                "process_lost: kernel restarted".into()
            } else {
                String::new()
            },
            now: 60,
        }) else {
            panic!("expected Wakes");
        };
        assert_eq!(owner_wait_closed(&settled[0]), expect_closed);
        if expect_closed {
            assert_eq!(f.task().state, ExecutionState::Done);
            assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        } else {
            assert_eq!(f.wake(&proc.id).state, "lost");
            assert_eq!(f.task().state, ExecutionState::Waiting);
            assert!(f.inbox().iter().any(|e| {
                e.source_id == proc.id
                    && e.kind == "source_lost"
                    && e.state == "pending"
                    && e.payload["public_answer"]["process_lost"] == true
            }));
        }
    }
}

#[test]
fn row_3029_partial_stop_watched_process_with_timer_starts_no_turn_and_keeps_timer_live() {
    // A) Process exits first while sibling timer stays live: no turn, one work_cancelled notice,
    //    wait stays open; stopping the timer afterwards closes the wait quietly.
    {
        let f = Fixture::new();
        let proc = f.create("proc", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4244,
            now: 15,
        });
        let t1 = f.create("t1", "timer", Some(5_000_000), None);
        f.wait_on(&["proc", "t1"]);

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert_eq!(wakes[0].state, "cancelling");
        assert!(!notice);

        let Outcome::Wakes(settled) = f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: Some(143),
            tail: String::new(),
            now: 40,
        }) else {
            panic!("expected Wakes");
        };
        assert!(!owner_wait_closed(&settled[0]));
        assert_eq!(f.wake("proc").state, "cancelled");
        assert_eq!(f.wake("t1").state, "scheduled");
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert!(
            f.inbox()
                .iter()
                .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
            "row 3029: partial process cancel must leave no pending source_lost: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.inbox()
                .iter()
                .filter(|e| e.kind == "work_cancelled" && e.source_id == "proc")
                .count(),
            1
        );

        let Outcome::OwnerCancelled {
            wakes: last_wakes,
            notice: last_notice,
        } = f.apply(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        })
        else {
            panic!("expected OwnerCancelled");
        };
        assert!(last_notice);
        assert!(owner_wait_closed(&last_wakes[0]));
        assert_eq!(f.task().state, ExecutionState::Done);
        assert_eq!(f.task().reason, CANCELLED_WAIT_REASON);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    }

    // B) Timer stopped while process is still cancelling, then process exits: closes quietly.
    {
        let f = Fixture::new();
        let proc = f.create("proc", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4245,
            now: 15,
        });
        let t1 = f.create("t1", "timer", Some(5_000_000), None);
        f.wait_on(&["proc", "t1"]);

        f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        let Outcome::OwnerCancelled {
            wakes: t_wakes,
            notice: t_notice,
        } = f.apply(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        })
        else {
            panic!("expected OwnerCancelled");
        };
        assert!(t_notice);
        assert!(!owner_wait_closed(&t_wakes[0]));
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());

        let Outcome::Wakes(settled) = f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: Some(143),
            tail: String::new(),
            now: 50,
        }) else {
            panic!("expected Wakes");
        };
        assert!(owner_wait_closed(&settled[0]));
        assert_eq!(f.task().state, ExecutionState::Done);
        assert_eq!(f.task().reason, CANCELLED_WAIT_REASON);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.inbox()
                .iter()
                .filter(|e| e.kind == "work_cancelled" && e.source_id == "proc")
                .count(),
            1
        );
    }

    // C) Process cannot be stopped (exit_code = None) while sibling timer stays live: still wakes.
    {
        let f = Fixture::new();
        let proc = f.create("proc-stuck", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4246,
            now: 15,
        });
        f.create("t1", "timer", Some(5_000_000), None);
        f.wait_on(&["proc-stuck", "t1"]);

        f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: None,
            tail: "process_lost: could not be stopped".into(),
            now: 40,
        });
        assert_eq!(f.wake("proc-stuck").state, "lost");
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert!(f.inbox().iter().any(|e| {
            e.source_id == "proc-stuck"
                && e.kind == "source_lost"
                && e.state == "pending"
                && e.payload["public_answer"]["process_lost"] == true
        }));
    }
}

#[test]
fn row_3029_partial_stop_placed_job_with_timer_starts_no_turn_and_keeps_timer_live() {
    let binding = LeasedProcessBinding {
        worker_kernel_id: "worker-k".into(),
        worker_machine_id: "worker-m".into(),
        execution_lease_id: "lease-3029".into(),
        leased_agent_id: "leased-agent".into(),
        home_prompt_id: "p".into(),
        worker_provider_run_id: "worker-run".into(),
    };
    for (end, expect_quiet) in [(WakeEnd::Failed, true), (WakeEnd::Lost, false)] {
        let f = Fixture::new();
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "job-3029", "task_id": "p", "room_id": "room", "agent_id": "agent",
            "registration_id": "completion-job-3029", "kind": "job", "label": "placed build",
            "state": "running", "created_at_ms": 10, "verified_at_ms": 10,
            "next_due_ms": null, "interval_ms": null, "command": ["cargo", "test"],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        f.apply(Operation::CreateLeasedWake {
            task: "p".into(),
            prompt: "p".into(),
            wake,
            binding: binding.clone(),
        });
        f.create("t1", "timer", Some(5_000_000), None);
        f.wait_on(&["job-3029", "t1"]);

        f.apply(Operation::CancelOwnerWake {
            id: "job-3029".into(),
            room: "room".into(),
            owner: "owner".into(),
        });
        assert_eq!(f.wake("job-3029").state, "cancelling");

        let Outcome::Wakes(settled) = f.apply(Operation::WakeOccurred {
            id: "job-3029".into(),
            occurrence: "job-3029-end".into(),
            kind: "job_finished".into(),
            payload: serde_json::json!({"exit_code": 1}),
            summary: Some("job ended".into()),
            end: Some(end),
            now: 50,
        }) else {
            panic!("expected Wakes");
        };
        assert!(!owner_wait_closed(&settled[0]));
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert_eq!(f.wake("t1").state, "scheduled");
        if expect_quiet {
            assert_eq!(f.wake("job-3029").state, "cancelled");
            assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
            assert_eq!(
                f.inbox()
                    .iter()
                    .filter(|e| e.kind == "work_cancelled" && e.source_id == "job-3029")
                    .count(),
                1
            );
        } else {
            assert_eq!(f.wake("job-3029").state, "lost");
            assert!(f.inbox().iter().any(|e| {
                e.source_id == "job-3029" && e.kind == "source_lost" && e.state == "pending"
            }));
        }
    }
}

#[test]
fn row_3029_partial_stop_peer_follows_starts_no_turn_and_subsequent_stop_closes_quietly() {
    let f = Fixture::new();
    for (id, source) in [("reg-1", "peer-1"), ("reg-2", "peer-2")] {
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: id.into(),
                task_id: "p".into(),
                source_id: source.into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        });
    }
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg-1".into(), "reg-2".into()],
        cursor: 0,
        deadline: Some(5_000_000),
        reason: "wait on two peers".into(),
        now: 20,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 25,
    });

    let Outcome::OwnerFollowEnded { ended, closed, .. } = f.apply(Operation::EndOwnerFollow {
        registration: "reg-1".into(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerFollowEnded");
    };
    assert!(ended);
    assert!(!closed);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(!f.store.agent_registration("reg-1").unwrap().unwrap().live);
    assert!(f.store.agent_registration("reg-2").unwrap().unwrap().live);
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    assert_eq!(
        f.inbox()
            .iter()
            .filter(|e| e.kind == "work_cancelled" && e.source_id == "reg-1")
            .count(),
        1
    );

    // Repeat is a no-op.
    let inbox_after_first = f.inbox();
    let Outcome::OwnerFollowEnded {
        ended: repeat_ended,
        closed: repeat_closed,
        ..
    } = f.apply(Operation::EndOwnerFollow {
        registration: "reg-1".into(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerFollowEnded");
    };
    assert!(!repeat_ended);
    assert!(!repeat_closed);
    assert_eq!(f.inbox(), inbox_after_first);

    // Stopping the second follow closes the wait quietly with zero turns.
    let Outcome::OwnerFollowEnded {
        task,
        ended: second_ended,
        closed: second_closed,
    } = f.apply(Operation::EndOwnerFollow {
        registration: "reg-2".into(),
        room: "room".into(),
        owner: "owner".into(),
    })
    else {
        panic!("expected OwnerFollowEnded");
    };
    assert!(second_ended);
    assert!(second_closed);
    assert_eq!(task.state, ExecutionState::Done);
    assert_eq!(task.reason, CANCELLED_WAIT_REASON);
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    assert_eq!(
        f.inbox()
            .iter()
            .filter(|e| e.kind == "work_cancelled" && e.source_id == "reg-2")
            .count(),
        1
    );
}

#[test]
fn row_3029_partial_stop_timer_then_sibling_fires_and_settles_cleanly() {
    let f = Fixture::new();
    let t1 = f.create("t1", "timer", Some(5_000_000), None);
    f.create("t2", "timer", Some(6_000_000), None);
    f.wait_on(&["t1", "t2"]);

    let Outcome::OwnerCancelled { notice, .. } = f.apply(Operation::CancelOwnerWake {
        id: t1.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());

    // Remaining timer fires and wakes the agent.
    f.apply(Operation::FireWakes { now: 6_000_001 });
    assert!(f.store.agent_has_unread_work("room", "agent").unwrap());
    let fire = f
        .inbox()
        .into_iter()
        .find(|e| e.source_id == "t2" && e.state == "pending")
        .expect("t2 fire must be pending");
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run2".into()),
        work: None,
        now: 6_000_002,
        through: fire.sequence,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        state: "accepted".into(),
        now: 6_000_003,
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "wake-turn".into(),
        run: Some("run2".into()),
        now: 6_000_003,
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        handled: true,
        now: 6_000_004,
        reader: None,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "wake-turn".into(),
        run: "run2".into(),
        has_answer: true,
        cancelled: false,
        now: 6_000_005,
    });
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.wait.is_none());
    assert!(
        task.reason.is_empty() || task.reason == RESOLVED_WAIT_REASON,
        "unexpected settled reason: {:?}",
        task.reason
    );
}

#[test]
fn row3046_cancel_owner_wait_and_wake_return_typed_codes_without_sentence_matching() {
    // 1) Timer fires right before owner cancel: CancelOwnerWait and CancelOwnerWake return
    //    typed `wait_already_ended`, while the remaining timers on the task still cancel cleanly.
    let f = Fixture::new();
    let t1 = f.create("t-fast", "timer", Some(1_000), None);
    let t2 = f.create("t-slow-b", "timer", Some(5_000_000), None);
    let t3 = f.create("t-slow-c", "timer", Some(5_000_000), None);
    f.wait_on(&[&t1.id, &t2.id, &t3.id]);
    let started_at_ms = f.task().wait.unwrap().started_at_ms;

    f.apply(Operation::FireWakes { now: 1_500 });
    assert_eq!(f.wake(&t1.id).state, "fired");
    let fire = f.inbox().remove(0);
    // Simulate the fired timer waking the task back to Working before the owner's click lands.
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run".into()),
        now: 1_600,
        work: Some("p".into()),
        through: fire.sequence,
    });
    assert_eq!(f.task().state, ExecutionState::Working);

    let wait_err = f
        .store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: "p".into(),
            room: "room".into(),
            owner: "owner".into(),
            started_at_ms,
        })
        .unwrap_err();
    assert!(
        matches!(&wait_err, crate::error::DaemonError::MachineRequest { code, .. } if code == "wait_already_ended"),
        "expected typed wait_already_ended from CancelOwnerWait, got: {wait_err:?}"
    );
    let wake_err = f
        .store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        })
        .unwrap_err();
    assert!(
        matches!(&wake_err, crate::error::DaemonError::MachineRequest { code, .. } if code == "wait_already_ended"),
        "expected typed wait_already_ended from CancelOwnerWake on fired wake, got: {wake_err:?}"
    );
    for id in [&t2.id, &t3.id] {
        f.apply(Operation::CancelOwnerWake {
            id: id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        assert_eq!(f.wake(id).state, "cancelled");
    }

    // 2) Task with other open work: CancelOwnerWait returns typed `wait_has_other_open_work`.
    let f2 = Fixture::new();
    f2.create("t1", "timer", Some(5_000_000), None);
    f2.apply(Operation::RegisterObligation {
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
    f2.wait_on(&["t1"]);
    let other_err = cancel(&f2, "owner").unwrap_err();
    assert!(
        matches!(&other_err, crate::error::DaemonError::MachineRequest { code, .. } if code == "wait_has_other_open_work"),
        "expected typed wait_has_other_open_work, got: {other_err:?}"
    );
}

fn sweep_owner_wait(f: &Fixture, now: u64) {
    f.apply(Operation::Sweep {
        now,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
}

fn record_timer_cancel_notice(f: &Fixture, wake: &AgentWake) {
    f.apply(Operation::Occur(occurrence(
        &wake.room_id,
        &wake.agent_id,
        &wake.id,
        "owner-cancelled",
        "work_cancelled",
        serde_json::json!({
            "wait_work_id": wake.task_id,
            "wait": wake.label,
            "message": format!("The person cancelled your wait on `{}`", wake.label),
        }),
    )));
}

#[test]
fn row_3029_partial_stop_one_of_two_and_three_survives_sweep_without_recheck() {
    // A) Stop 1 of 2 timers: periodic sweeps must never emit `wait_recheck`; stopping the 2nd
    //    closes the wait quietly.
    {
        let f = Fixture::new();
        let t1 = f.create("t1", "timer", Some(600_000), None);
        let t2 = f.create("t2", "timer", Some(600_000), None);
        f.wait_on(&["t1", "t2"]);

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert!(notice);
        assert!(!owner_wait_closed(&wakes[0]));
        record_timer_cancel_notice(&f, &wakes[0]);

        for now in [5_000, 15_000, 60_000] {
            sweep_owner_wait(&f, now);
            assert!(
                !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
                "partial stop of 1 of 2 must not emit wait_recheck at {now}: {:?}",
                f.inbox()
            );
            assert!(
                !f.store.agent_has_unread_work("room", "agent").unwrap(),
                "partial stop of 1 of 2 must not wake the agent at {now}"
            );
        }
        assert_eq!(f.task().state, ExecutionState::Waiting);
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["completion-t2".to_string()]
        );
        assert_eq!(f.wake("t2").state, "scheduled");

        // Stopping the remaining timer still closes quietly.
        let Outcome::OwnerCancelled {
            wakes: last_wakes,
            notice: last_notice,
        } = f.apply(Operation::CancelOwnerWake {
            id: t2.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        })
        else {
            panic!("expected OwnerCancelled");
        };
        assert!(last_notice);
        assert!(owner_wait_closed(&last_wakes[0]));
        assert_eq!(f.task().state, ExecutionState::Done);
        assert_eq!(f.task().reason, CANCELLED_WAIT_REASON);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    }

    // B) Stop 1 of 3 timers, sweep, stop 2nd of 3 timers, sweep: never wakes while a timer stays.
    {
        let f = Fixture::new();
        let t1 = f.create("t1", "timer", Some(600_000), None);
        let t2 = f.create("t2", "timer", Some(600_000), None);
        f.create("t3", "timer", Some(600_000), None);
        f.wait_on(&["t1", "t2", "t3"]);

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert!(notice);
        assert!(!owner_wait_closed(&wakes[0]));
        record_timer_cancel_notice(&f, &wakes[0]);

        sweep_owner_wait(&f, 5_000);
        sweep_owner_wait(&f, 15_000);
        assert!(
            !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
            "partial stop of 1 of 3 must not emit wait_recheck: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["completion-t2".to_string(), "completion-t3".to_string()]
        );

        let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
            id: t2.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        }) else {
            panic!("expected OwnerCancelled");
        };
        assert!(notice);
        assert!(!owner_wait_closed(&wakes[0]));
        record_timer_cancel_notice(&f, &wakes[0]);

        sweep_owner_wait(&f, 25_000);
        assert!(
            !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
            "partial stop of 2 of 3 must not emit wait_recheck: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["completion-t3".to_string()]
        );
        assert_eq!(f.wake("t3").state, "scheduled");
    }

    // C) Stop 1 of 3 timers, then "Stop all waits" on the remaining 2: closes quietly.
    {
        let f = Fixture::new();
        let t1 = f.create("t1", "timer", Some(600_000), None);
        f.create("t2", "timer", Some(600_000), None);
        f.create("t3", "timer", Some(600_000), None);
        f.wait_on(&["t1", "t2", "t3"]);

        f.apply(Operation::CancelOwnerWake {
            id: t1.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        sweep_owner_wait(&f, 5_000);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());

        let stopped = cancel(&f, "owner").unwrap();
        assert_eq!(stopped.len(), 2);
        assert_eq!(f.task().state, ExecutionState::Done);
        assert_eq!(f.task().reason, CANCELLED_WAIT_REASON);
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    }
}

#[test]
fn row_3029_partial_stop_real_end_of_other_wait_hands_over_notice_across_restart() {
    let mut f = Fixture::new();
    let t1 = f.create("t1", "timer", Some(600_000), None);
    let t2 = f.create("t2", "timer", Some(650_000), None);
    f.create("t3", "timer", Some(700_000), None);
    f.wait_on(&["t1", "t2", "t3"]);

    let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
        id: t1.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert!(!owner_wait_closed(&wakes[0]));
    record_timer_cancel_notice(&f, &wakes[0]);
    sweep_owner_wait(&f, 5_000);
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());

    // Restart: reopen the durable store and sweep again.
    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary-1.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();

    sweep_owner_wait(&f, 15_000);
    sweep_owner_wait(&f, 30_000);
    assert!(
        !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
        "restart after partial stop must not emit wait_recheck: {:?}",
        f.inbox()
    );
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(
        f.task().wait.unwrap().registration_ids,
        vec!["completion-t2".to_string(), "completion-t3".to_string()]
    );

    // Stop a second timer after restart, restart once more, and sweep again.
    let Outcome::OwnerCancelled { wakes, notice } = f.apply(Operation::CancelOwnerWake {
        id: t2.id.clone(),
        room: "room".into(),
        owner: "owner".into(),
    }) else {
        panic!("expected OwnerCancelled");
    };
    assert!(notice);
    assert!(!owner_wait_closed(&wakes[0]));
    record_timer_cancel_notice(&f, &wakes[0]);

    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary-2.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();

    sweep_owner_wait(&f, 45_000);
    assert!(
        !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
        "second restart after partial stop must not emit wait_recheck: {:?}",
        f.inbox()
    );
    assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
    assert_eq!(
        f.task().wait.unwrap().registration_ids,
        vec!["completion-t3".to_string()]
    );

    // Real end of the remaining timer wakes the agent AND hands over both stored notices.
    f.apply(Operation::FireWakes { now: 700_001 });
    assert!(f.store.agent_has_unread_work("room", "agent").unwrap());
    let notices = f
        .store
        .agent_task_cancellation_notices("room", "agent")
        .unwrap();
    let notice_sources: Vec<&str> = notices.iter().map(|e| e.source_id.as_str()).collect();
    assert_eq!(
        notice_sources,
        vec!["t1", "t2"],
        "next real turn after restart must receive both stored cancel notices: {notices:?}"
    );

    let fire = f
        .inbox()
        .into_iter()
        .find(|e| e.source_id == "t3" && e.kind == "source_completed" && e.state == "pending")
        .expect("t3 fire must be pending");
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run2".into()),
        work: None,
        now: 700_002,
        through: fire.sequence,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        state: "accepted".into(),
        now: 700_003,
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "wake-turn".into(),
        run: Some("run2".into()),
        now: 700_003,
    });
    for seq in notices
        .iter()
        .map(|n| n.sequence)
        .chain(std::iter::once(fire.sequence))
    {
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: seq,
            handled: true,
            now: 700_004,
            reader: None,
        });
    }
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "wake-turn".into(),
        run: "run2".into(),
        has_answer: true,
        cancelled: false,
        now: 700_005,
    });
    assert_eq!(f.task().state, ExecutionState::Done);
    assert!(f.task().wait.is_none());
    assert!(f
        .store
        .agent_task_cancellation_notices("room", "agent")
        .unwrap()
        .is_empty());
}

#[test]
fn row_3029_partial_stop_process_job_and_follow_survive_sweep_without_recheck() {
    // A) Watched process + timer: process exits after owner stop -> sweep emits no wait_recheck.
    {
        let f = Fixture::new();
        let proc = f.create("proc", "process", None, None);
        f.apply(Operation::ProcessStarted {
            id: proc.id.clone(),
            pid: 4247,
            now: 15,
        });
        f.create("t1", "timer", Some(600_000), None);
        f.wait_on(&["proc", "t1"]);

        f.apply(Operation::CancelOwnerWake {
            id: proc.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        f.apply(Operation::ProcessExited {
            id: proc.id.clone(),
            exit_code: Some(143),
            tail: String::new(),
            now: 50,
        });
        sweep_owner_wait(&f, 15_000);
        assert!(
            !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
            "partial process stop must not emit wait_recheck: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["completion-t1".to_string()]
        );
    }

    // B) Placed job + timer: job exits after owner stop -> sweep emits no wait_recheck.
    {
        let f = Fixture::new();
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "job-sweep", "task_id": "p", "room_id": "room", "agent_id": "agent",
            "registration_id": "completion-job-sweep", "kind": "job", "label": "placed build",
            "state": "running", "created_at_ms": 10, "verified_at_ms": 10,
            "next_due_ms": null, "interval_ms": null, "command": ["cargo", "test"],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        f.apply(Operation::CreateLeasedWake {
            task: "p".into(),
            prompt: "p".into(),
            wake,
            binding: LeasedProcessBinding {
                worker_kernel_id: "worker-k".into(),
                worker_machine_id: "worker-m".into(),
                execution_lease_id: "lease-sweep".into(),
                leased_agent_id: "leased-agent".into(),
                home_prompt_id: "p".into(),
                worker_provider_run_id: "worker-run".into(),
            },
        });
        f.create("t1", "timer", Some(600_000), None);
        f.wait_on(&["job-sweep", "t1"]);

        f.apply(Operation::CancelOwnerWake {
            id: "job-sweep".into(),
            room: "room".into(),
            owner: "owner".into(),
        });
        f.apply(Operation::WakeOccurred {
            id: "job-sweep".into(),
            occurrence: "job-sweep-end".into(),
            kind: "job_finished".into(),
            payload: serde_json::json!({"exit_code": 1}),
            summary: Some("job ended".into()),
            end: Some(WakeEnd::Failed),
            now: 50,
        });
        sweep_owner_wait(&f, 15_000);
        assert!(
            !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
            "partial placed-job stop must not emit wait_recheck: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["completion-t1".to_string()]
        );
    }

    // C) Peer follows: ending 1 of 2 peer follows -> sweep emits no wait_recheck.
    {
        let f = Fixture::new();
        for (id, source) in [("reg-1", "peer-1"), ("reg-2", "peer-2")] {
            f.apply(Operation::Subscribe {
                task: "p".into(),
                prompt: "p".into(),
                registration: Registration {
                    id: id.into(),
                    task_id: "p".into(),
                    source_id: source.into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: true,
                },
            });
        }
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["reg-1".into(), "reg-2".into()],
            cursor: 0,
            deadline: Some(5_000_000),
            reason: "wait on two peers".into(),
            now: 20,
        });
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: 25,
        });

        f.apply(Operation::EndOwnerFollow {
            registration: "reg-1".into(),
            room: "room".into(),
            owner: "owner".into(),
        });
        sweep_owner_wait(&f, 15_000);
        assert!(
            !f.inbox().iter().any(|e| e.kind == "wait_recheck"),
            "partial peer-follow stop must not emit wait_recheck: {:?}",
            f.inbox()
        );
        assert!(!f.store.agent_has_unread_work("room", "agent").unwrap());
        assert_eq!(
            f.task().wait.unwrap().registration_ids,
            vec!["reg-2".to_string()]
        );
    }
}
