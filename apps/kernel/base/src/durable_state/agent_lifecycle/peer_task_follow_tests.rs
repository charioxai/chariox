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
    let outbox = f.store.peer_agent_outbox_due(100, 10).unwrap();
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
    assert!(f.store.peer_agent_outbox_due(100, 11).unwrap().is_empty());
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
