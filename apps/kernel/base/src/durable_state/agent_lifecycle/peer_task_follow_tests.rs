// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A coordinator follows one task of an agent in another room of the owner: the follow ends with
//! that task, so the coordinator's wait on it finishes once the outcome is handled.
use super::*;
use tests::Fixture;

const TASK: &str = "lane-task";

/// The lane's task in the other room.
fn lane_task(f: &Fixture) {
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "peer-room".into(),
        agent: "lane".into(),
        prompt: TASK.into(),
        run: Some("lane-run".into()),
        now: 1,
    });
}

fn lane_task_ends(f: &Fixture) {
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: TASK.into(),
        occurrence: format!("task-terminal-{TASK}"),
        success: true,
        public_answer: None,
        now: 4,
    });
}

fn follow_task(f: &Fixture) {
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "follow-task".into(),
            task_id: "p".into(),
            source_id: TASK.into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });
}

fn follow(f: &Fixture) -> Registration {
    f.store
        .agent_registration("follow-task")
        .unwrap()
        .expect("the follow is kept")
}

fn peer_events(f: &Fixture) -> Vec<InboxEvent> {
    f.store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "peer_event")
        .collect()
}

#[test]
fn a_followed_task_in_another_room_ends_the_follow_and_the_handled_wait() {
    let f = Fixture::new();
    lane_task(&f);
    f.begin("p");
    follow_task(&f);
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["follow-task".into()],
        cursor: 0,
        deadline: Some(60_000),
        reason: "lane result".into(),
        now: 2,
    });
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);

    lane_task_ends(&f);
    let events = peer_events(&f);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["event"], "turn_ended");
    assert!(
        !follow(&f).live,
        "a task ends once: its follow ends with it"
    );

    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "parent".into(),
        sequence: events[0].sequence,
        handled: true,
        now: 5,
        reader: None,
    });
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done, "{task:?}");
    assert_eq!(task.reason, RESOLVED_WAIT_REASON);
}

#[test]
fn a_task_that_ended_before_the_follow_is_reported_at_once() {
    let f = Fixture::new();
    lane_task(&f);
    lane_task_ends(&f);
    f.begin("p");
    follow_task(&f);
    assert_eq!(
        peer_events(&f).len(),
        1,
        "the outcome is in the lane's room"
    );
    assert!(!follow(&f).live);
}

fn watch_child(f: &Fixture, watcher: &str) {
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "other-room".into(),
        agent: watcher.into(),
        prompt: watcher.into(),
        run: None,
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: watcher.into(),
        prompt: watcher.into(),
        registration: Registration {
            id: format!("follow-{watcher}"),
            task_id: watcher.into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: f.store.agent_source_cursor().unwrap(),
            live: true,
            peer: true,
        },
    });
}

fn child_turn() -> Operation {
    Operation::PeerTurnEnded {
        room: "room".into(),
        agent: "child".into(),
        occurrence: "task-terminal-t1".into(),
        success: false,
        public_answer: None,
        now: 10,
    }
}

fn child_completion() -> Operation {
    Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "task-terminal-t1".into(),
        success: false,
        public_answer: Some(serde_json::json!({"agent_id":"child", "prompt_id":"t1"})),
        now: 11,
    }
}

#[test]
fn a_turn_reaches_followers_once_and_only_task_completion_settles_the_delegate() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    watch_child(&f, "early");
    f.apply(Operation::FollowPeer {
        kernel: "remote".into(),
        owner: "owner".into(),
        subscription: "remote-follow".into(),
        room: "room".into(),
        agent: "child".into(),
        generation: 1,
        creator: false,
    });

    f.apply(child_turn());
    let inbox = |watcher| f.store.agent_inbox("other-room", watcher, 0).unwrap();
    assert_eq!(f.task().obligations[0].status, "open");
    assert_eq!(inbox("early")[0].payload["event"], "turn_failed");
    assert!(
        f.store
            .agent_registration("follow-early")
            .unwrap()
            .unwrap()
            .live
    );
    let outbox = f.store.peer_agent_outbox_due(100).unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].occurrence_id, "task-terminal-t1");
    f.apply(Operation::PeerOutboxDelivered {
        delivery: outbox[0].delivery_id.clone(),
    });

    // Neither a retry nor a later publication with an answer is another turn.
    watch_child(&f, "late");
    f.apply(child_turn());
    f.apply(child_completion());
    f.apply(child_completion());
    assert_eq!(f.task().obligations[0].status, "failed");
    assert_eq!(inbox("early").len(), 1);
    assert!(inbox("late").is_empty());
    assert!(f.store.peer_agent_outbox_due(100).unwrap().is_empty());
}

#[test]
fn a_waiter_recovers_only_the_task_result() {
    let f = Fixture::new();
    f.begin("p");
    let subscribe = |id: &str| {
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: id.into(),
                task_id: "p".into(),
                source_id: "child".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
        f.store.agent_registration(id).unwrap().unwrap().live
    };
    f.apply(child_turn());
    assert!(subscribe("before"));
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
    f.apply(child_completion());
    assert!(!subscribe("after"));
    let events = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["public_answer"]["prompt_id"], "t1");
}

#[test]
fn peer_turn_ended_notifies_peer_followers_without_closing_delegate_obligations() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    // Peer follower in another room following `child` as an agent.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "other-room".into(),
        agent: "watcher".into(),
        prompt: "w".into(),
        run: None,
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: "w".into(),
        prompt: "w".into(),
        registration: Registration {
            id: "follow-child".into(),
            task_id: "w".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });
    // Cross-kernel follower of `child`.
    f.apply(Operation::FollowPeer {
        kernel: "remote-k".into(),
        owner: "owner".into(),
        subscription: "sub-remote".into(),
        room: "room".into(),
        agent: "child".into(),
        generation: 1,
        creator: false,
    });

    f.apply(Operation::PeerTurnEnded {
        room: "room".into(),
        agent: "child".into(),
        occurrence: "task-terminal-turn-2".into(),
        success: true,
        public_answer: None,
        now: 10,
    });

    // Parent's non-peer delegate obligation stays open while child still has unfinished work.
    assert_eq!(f.task().obligations[0].status, "open");
    // Same-kernel peer follower receives turn_ended and keeps its follow live.
    let watcher_events: Vec<_> = f
        .store
        .agent_inbox("other-room", "watcher", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "peer_event")
        .collect();
    assert_eq!(watcher_events.len(), 1, "{watcher_events:?}");
    assert_eq!(watcher_events[0].payload["event"], "turn_ended");
    assert!(
        f.store
            .agent_registration("follow-child")
            .unwrap()
            .unwrap()
            .live
    );
    // Cross-kernel follower gets one outbox row.
    let outbox = f.store.peer_agent_outbox_due(100).unwrap();
    assert_eq!(outbox.len(), 1, "{outbox:?}");
    assert_eq!(outbox[0].occurrence_id, "task-terminal-turn-2");

    // Delivering the cross-kernel row and later recording SourceOutcome for the same occurrence
    // must not queue a duplicate cross-kernel outbox row or duplicate watcher inbox event.
    f.apply(Operation::PeerOutboxDelivered {
        delivery: outbox[0].delivery_id.clone(),
    });
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "task-terminal-turn-2".into(),
        success: true,
        public_answer: None,
        now: 11,
    });
    assert!(f.store.peer_agent_outbox_due(100).unwrap().is_empty());
    let watcher_events_after: Vec<_> = f
        .store
        .agent_inbox("other-room", "watcher", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "peer_event")
        .collect();
    assert_eq!(watcher_events_after.len(), 1, "{watcher_events_after:?}");
    // SourceOutcome still settled the parent's delegate obligation normally.
    assert_eq!(f.task().obligations[0].status, "settling");
}

#[test]
fn peer_turn_ended_does_not_settle_or_fail_non_peer_recover_source() {
    let f = Fixture::new();
    f.begin("p");
    // Record a failed PeerTurnEnded before a non-peer same-room subscription or unbound delegate.
    f.apply(Operation::PeerTurnEnded {
        room: "room".into(),
        agent: "child".into(),
        occurrence: "task-terminal-turn-failed-1".into(),
        success: false,
        public_answer: None,
        now: 10,
    });
    // Non-peer subscribe on "child" must NOT recover the peer_only row.
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "non-peer-sub".into(),
            task_id: "p".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    assert!(
        f.store
            .agent_registration("non-peer-sub")
            .unwrap()
            .unwrap()
            .live,
        "non-peer subscription must ignore peer_only occurrences"
    );
    let non_peer_events: Vec<_> = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == "child")
        .collect();
    assert!(
        non_peer_events.is_empty(),
        "non-peer subscription must not receive peer_only turn_ended: {non_peer_events:?}"
    );

    // A later real SourceOutcome for the same occurrence promotes peer_only=0 and fills public_answer,
    // so non-peer recovery sees it without duplicating cross-kernel peer delivery.
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "task-terminal-turn-failed-1".into(),
        success: false,
        public_answer: Some(serde_json::json!("cancelled")),
        now: 11,
    });
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "non-peer-sub-after".into(),
            task_id: "p".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    assert!(
        !f.store
            .agent_registration("non-peer-sub-after")
            .unwrap()
            .unwrap()
            .live,
        "promoted SourceOutcome must be visible to non-peer recovery"
    );
    let promoted_events: Vec<_> = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == "child" && e.occurrence_id == "task-terminal-turn-failed-1")
        .collect();
    assert_eq!(promoted_events.len(), 1, "{promoted_events:?}");
    assert_eq!(promoted_events[0].payload["public_answer"], "cancelled");
}

#[test]
fn promoting_peer_only_with_answer_does_not_conflict_or_notify_late_same_kernel_peer() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    // Existing same-kernel peer follower subscribed before PeerTurnEnded.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "other-room".into(),
        agent: "watcher".into(),
        prompt: "w".into(),
        run: None,
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: "w".into(),
        prompt: "w".into(),
        registration: Registration {
            id: "follow-child-early".into(),
            task_id: "w".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });
    // PeerTurnEnded fires with public_answer = None first.
    f.apply(Operation::PeerTurnEnded {
        room: "room".into(),
        agent: "child".into(),
        occurrence: "task-terminal-t1".into(),
        success: false,
        public_answer: None,
        now: 10,
    });
    // Late same-kernel peer subscribes AFTER PeerTurnEnded (expecting only future turns).
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "late-room".into(),
        agent: "late-watcher".into(),
        prompt: "lw".into(),
        run: None,
        now: 11,
    });
    f.apply(Operation::Subscribe {
        task: "lw".into(),
        prompt: "lw".into(),
        registration: Registration {
            id: "follow-child-late".into(),
            task_id: "lw".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 100,
            live: true,
            peer: true,
        },
    });
    // Later SourceOutcome promotes peer_only=0 with a populated answer carrying agent_id/prompt_id.
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "task-terminal-t1".into(),
        success: false,
        public_answer: Some(serde_json::json!({
            "agent_id": "child",
            "prompt_id": "t1",
            "outcome": "failed",
        })),
        now: 12,
    });
    // Non-peer delegate obligation settled normally, early peer still has 1 event, late peer has 0.
    assert_eq!(f.task().obligations[0].status, "failed");
    let early: Vec<_> = f
        .store
        .agent_inbox("other-room", "watcher", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "peer_event")
        .collect();
    assert_eq!(early.len(), 1, "{early:?}");
    let late: Vec<_> = f
        .store
        .agent_inbox("late-room", "late-watcher", 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "peer_event")
        .collect();
    assert!(
        late.is_empty(),
        "late peer must not get prior promoted turn: {late:?}"
    );
}

#[derive(Clone, Copy, Debug)]
enum End {
    Done,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, Debug)]
enum Order {
    Waiting,
    Subscribing,
    Ended,
}

fn cross_room_wait(end: End, order: Order, restart: bool) {
    let mut f = Fixture::new();
    lane_task(&f);
    f.begin("p");
    let success = matches!(end, End::Done);
    let finish = |f: &Fixture| {
        f.apply(Operation::Settle {
            room: "peer-room".into(),
            agent: "lane".into(),
            prompt: TASK.into(),
            run: "lane-run".into(),
            has_answer: success,
            cancelled: matches!(end, End::Stopped),
            now: 3,
        });
        f.apply(Operation::SourceOutcome {
            room: "peer-room".into(),
            source: "lane".into(),
            occurrence: format!("task-terminal-{TASK}"),
            success,
            now: 3,
            public_answer: Some(serde_json::json!({"agent_id":"lane","prompt_id":TASK})),
        });
    };
    let reopen = |f: &mut Fixture| {
        if restart {
            let temporary =
                DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
            drop(std::mem::replace(&mut f.store, temporary));
            f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
        }
    };
    let subscribe = |f: &Fixture| {
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "reg".into(),
                task_id: "p".into(),
                source_id: "lane".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        });
    };
    if matches!(order, Order::Ended) {
        finish(&f);
        reopen(&mut f);
    }
    subscribe(&f);
    if matches!(order, Order::Subscribing) {
        // The turn ends between registering interest and yielding the caller's turn.
        finish(&f);
        reopen(&mut f);
    }
    f.yield_now();
    f.settle("p", true);
    if matches!(order, Order::Waiting) {
        reopen(&mut f);
        finish(&f);
    }
    let events = peer_events(&f);
    assert_eq!(events.len(), 1, "{end:?} {order:?} restart={restart}");
    assert_eq!(events[0].payload["turn"]["turn_ref"], TASK);
    assert_eq!(
        events[0].payload["event"],
        if success { "turn_ended" } else { "turn_failed" }
    );
    assert!(f
        .store
        .agent_pending_inbox_recipients()
        .unwrap()
        .contains(&("room".into(), "parent".into())));
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "lane".into(),
        occurrence: format!("task-terminal-{TASK}"),
        success,
        now: 4,
        public_answer: Some(serde_json::json!({"agent_id":"lane","prompt_id":TASK})),
    });
    assert_eq!(peer_events(&f).len(), 1);
}

fn check_end(end: End) {
    for order in [Order::Waiting, Order::Subscribing, Order::Ended] {
        for restart in [false, true] {
            cross_room_wait(end, order, restart);
        }
    }
}

#[test]
fn cross_room_agent_done() {
    check_end(End::Done);
}

#[test]
fn cross_room_agent_failed() {
    check_end(End::Failed);
}

#[test]
fn cross_room_agent_stopped() {
    check_end(End::Stopped);
}

#[test]
fn an_outcome_in_another_room_requires_a_peer_follow_and_a_newer_sequence() {
    let f = Fixture::new();
    f.begin("p");
    lane_task(&f);
    lane_task_ends(&f);
    let cursor = f.store.agent_source_cursor().unwrap();
    for (peer, source_cursor) in [(false, 0), (true, cursor)] {
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: format!("watch-{peer}"),
                task_id: "p".into(),
                source_id: TASK.into(),
                obligation_id: None,
                source_cursor,
                live: true,
                peer,
            },
        });
        assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
    }
}
