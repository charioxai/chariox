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
        parent: None,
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
        parent: None,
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
        parent: None,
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
        parent: None,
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

#[test]
fn a_followed_turn_can_end_before_its_work_does() {
    let f = Fixture::new();
    watch_child(&f, "reader");
    f.apply(Operation::Begin {
        room: "room".into(),
        agent: "child".into(),
        owner: "owner".into(),
        prompt: "pick".into(),
        run: Some("basket".into()),
        now: 1,
    });
    let outcome = |occurrence: &str, success| Operation::PeerTurnEnded {
        parent: None,
        room: "room".into(),
        agent: "child".into(),
        occurrence: occurrence.into(),
        success,
        public_answer: Some(
            serde_json::json!({"agent_id":"child","prompt_id":"pick","excerpt":"Same words"}),
        ),
        now: 10,
    };
    f.apply(outcome("task-terminal-turn-pick", true));
    assert!(f
        .store
        .agent_delivery_front("other-room", "reader")
        .unwrap()
        .is_none());
    f.apply(outcome("task-terminal-pick", false));
    let failure = f
        .store
        .agent_delivery_front("other-room", "reader")
        .unwrap()
        .unwrap();
    assert_eq!(failure.payload["success"], false);
    let events = f.store.agent_inbox("other-room", "reader", 0).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].payload["public_answer"]["excerpt"], "Same words");
}

#[test]
fn the_followed_turn_keeps_its_notice_through_the_peer_outbox_and_a_retry() {
    let source = Fixture::new();
    source.apply(Operation::FollowPeer {
        kernel: "south".into(),
        owner: "owner".into(),
        subscription: "sub".into(),
        room: "north-room".into(),
        agent: "child".into(),
        generation: 1,
        creator: false,
    });
    source.apply(Operation::Begin {
        owner: "owner".into(),
        room: "north-room".into(),
        agent: "child".into(),
        prompt: "collect".into(),
        run: None,
        now: 1,
    });
    source.apply(Operation::PeerTurnEnded {
        parent: None,
        room: "north-room".into(),
        agent: "child".into(),
        occurrence: "task-terminal-turn-collect".into(),
        success: true,
        public_answer: Some(serde_json::json!({"excerpt":"Work report"})),
        now: 2,
    });
    let mut due = source.store.peer_agent_outbox_due(10).unwrap();
    assert_eq!(due.len(), 1);
    let row = due.pop().unwrap();
    assert!(row.notice.as_ref().unwrap().continuing);
    let sink = Fixture::new();
    sink.begin("plan");
    let peer = "north/north-room/child";
    sink.apply(Operation::Subscribe {
        task: "plan".into(),
        prompt: "plan".into(),
        registration: Registration {
            id: "sub".into(),
            task_id: "plan".into(),
            source_id: peer.into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });
    let event = Operation::PeerReported {
        room: "room".into(),
        source: peer.into(),
        occurrence: row.occurrence_id,
        success: true,
        public_answer: row.public_answer,
        notice: row.notice,
        now: 3,
    };
    sink.apply(event.clone());
    sink.apply(event);
    let agent = sink.task().agent_id;
    let inbox = sink.store.agent_inbox("room", &agent, 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].payload["public_answer"]["excerpt"], "Work report");
    assert!(sink
        .store
        .agent_delivery_front("room", &agent)
        .unwrap()
        .is_none());
}
