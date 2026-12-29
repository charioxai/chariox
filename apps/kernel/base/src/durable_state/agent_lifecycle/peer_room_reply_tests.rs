// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A message to an agent of another room of the same owner lives in the recipient's room; its
//! requested reply settles the sender's task in the sender's room.
use super::*;
use tests::Fixture;

fn send_to_peer_room(f: &Fixture, key: &str, sender_room: &str) -> Result<Outcome, DaemonError> {
    f.store.agent_lifecycle(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: InboxEvent {
            sequence: 0,
            room_id: "peer-room".into(),
            agent_id: "peer".into(),
            source_id: "parent".into(),
            occurrence_id: key.into(),
            kind: "message".into(),
            payload: serde_json::json!({"message":"compare notes","sender_room_id":sender_room}),
            urgent: false,
            reply_requested: true,
            state: "pending".into(),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        },
    })
}

#[test]
fn reply_from_another_room_settles_the_senders_task() {
    let f = Fixture::new();
    f.begin("p");
    let Outcome::Event(event) = send_to_peer_room(&f, "first", "room").unwrap() else {
        panic!("event")
    };
    assert_eq!(event.room_id, "peer-room");
    assert_eq!(
        f.store.agent_inbox("peer-room", "peer", 0).unwrap().len(),
        1
    );
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: format!("agent-event-peer-{}", event.sequence),
        occurrence: "done".into(),
        success: true,
        public_answer: Some(serde_json::json!({"text":"notes compared"})),
        now: 2,
    });
    let replies = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(replies.len(), 1, "the reply reaches the sender's own room");
    assert_eq!(replies[0].kind, "source_completed");
    assert_eq!(
        replies[0].payload["public_answer"]["text"],
        "notes compared"
    );
    assert!(f.task().obligations.iter().all(|o| o.status != "open"));
}

#[test]
fn lost_peer_in_another_room_settles_the_senders_requested_reply() {
    let f = Fixture::new();
    f.begin("p");
    send_to_peer_room(&f, "first", "room").unwrap();
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: "lost".into(),
        success: false,
        public_answer: None,
        now: 2,
    });
    let replies = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].kind, "source_lost");
    assert!(f.task().obligations.iter().all(|o| o.status == "failed"));
}

#[test]
fn a_message_cannot_claim_a_room_its_sender_is_not_in() {
    let f = Fixture::new();
    f.begin("p");
    assert!(send_to_peer_room(&f, "first", "peer-room").is_err());
    assert!(f
        .store
        .agent_inbox("peer-room", "peer", 0)
        .unwrap()
        .is_empty());
}

fn follow(f: &Fixture, id: &str, peer: bool) {
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: id.into(),
            task_id: "p".into(),
            source_id: "peer".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer,
        },
    });
}

#[test]
fn a_peer_followed_from_another_room_ends_as_one_peer_event() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: "turn-1".into(),
        success: true,
        public_answer: Some(serde_json::json!({"text":"private notes"})),
        now: 2,
    });
    let events = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "peer_event");
    assert_eq!(events[0].payload["event"], "turn_ended");
    assert!(events[0].payload.get("public_answer").is_none());
}

#[test]
fn a_follow_carries_the_public_excerpt_and_omits_other_details() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: "task-terminal-turn-1".into(),
        success: true,
        public_answer: Some(serde_json::json!({
            "agent_id":"peer","prompt_id":"turn-1","excerpt":"Tests passed",
            "missing_chars": 42,"evidence":["internal details"],
        })),
        now: 2,
    });
    let events = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["turn"]["turn_ref"], "turn-1");
    assert_eq!(
        events[0].payload["public_answer"],
        serde_json::json!({
            "agent_id":"peer","prompt_id":"turn-1","excerpt":"Tests passed","missing_chars":42,
        })
    );
}

fn peer_turn(f: &Fixture, turn: &str, success: bool) {
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: format!("task-terminal-{turn}"),
        success,
        public_answer: None,
        now: 2,
    });
}

fn peer_events(f: &Fixture) -> Vec<String> {
    f.store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "peer_event")
        .map(|e| e.payload["event"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_follow_reports_every_turn_end_and_failure_of_the_peer() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    peer_turn(&f, "t1", true);
    peer_turn(&f, "t2", false);
    peer_turn(&f, "t3", true);
    assert_eq!(
        peer_events(&f),
        ["turn_ended", "turn_failed", "turn_ended"],
        "a cancelled and an errored turn are both turn_failed"
    );
}

#[test]
fn a_follow_still_reports_after_the_followers_own_turn_ended() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    peer_turn(&f, "t1", true);
    let Outcome::Settled { task, .. } = f.settle("p", true) else {
        panic!("settled")
    };
    assert_eq!(task.state, ExecutionState::Done);
    peer_turn(&f, "t2", true);
    assert_eq!(peer_events(&f), ["turn_ended", "turn_ended"]);
}

#[test]
fn a_follow_ends_with_the_deletion_of_the_peer_and_not_before() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    peer_turn(&f, "t1", true);
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: "agent-gone-peer-9".into(),
        success: false,
        public_answer: None,
        now: 3,
    });
    peer_turn(&f, "t2", true);
    assert_eq!(peer_events(&f), ["turn_ended", "turn_failed"]);
}

#[test]
fn an_unfollowed_peer_reports_nothing_more() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    peer_turn(&f, "t1", true);
    f.apply(Operation::Unsubscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: "follow-peer".into(),
    });
    peer_turn(&f, "t2", true);
    assert_eq!(peer_events(&f), ["turn_ended"]);
}

fn begin_turn(f: &Fixture, agent: &str, prompt: &str) {
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: agent.into(),
        prompt: prompt.into(),
        run: Some("run".into()),
        now: 1,
    });
}

#[test]
fn a_later_turn_lists_and_ends_a_follow_its_earlier_turn_made() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    peer_turn(&f, "t1", true);
    f.settle("p", true);
    begin_turn(&f, "parent", "p2");
    let kept = f
        .store
        .agent_registrations_of_other_tasks("room", "parent", "p2")
        .unwrap();
    assert_eq!(
        kept.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["follow-peer"]
    );
    f.apply(Operation::Unsubscribe {
        task: "p2".into(),
        prompt: "p2".into(),
        registration: "follow-peer".into(),
    });
    assert!(f
        .store
        .agent_registrations_of_other_tasks("room", "parent", "p2")
        .unwrap()
        .is_empty());
    peer_turn(&f, "t2", true);
    assert_eq!(peer_events(&f), ["turn_ended"]);
}

#[test]
fn another_agents_turn_cannot_end_a_follow_it_did_not_make() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    f.settle("p", true);
    begin_turn(&f, "stranger", "s");
    let ended = f.store.agent_lifecycle(Operation::Unsubscribe {
        task: "s".into(),
        prompt: "s".into(),
        registration: "follow-peer".into(),
    });
    assert!(ended.is_err(), "{ended:?}");
    assert!(f
        .store
        .agent_registrations_of_other_tasks("room", "stranger", "s")
        .unwrap()
        .is_empty());
    peer_turn(&f, "t1", true);
    assert_eq!(peer_events(&f), ["turn_ended"]);
}

#[test]
fn a_same_room_registration_is_not_a_follow_a_later_turn_can_end() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "same-room-only", false);
    f.settle("p", true);
    begin_turn(&f, "parent", "p2");
    let ended = f.store.agent_lifecycle(Operation::Unsubscribe {
        task: "p2".into(),
        prompt: "p2".into(),
        registration: "same-room-only".into(),
    });
    assert!(ended.is_err(), "{ended:?}");
}

#[test]
fn a_turn_end_recorded_before_the_follow_is_bound_does_not_close_it() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "peer".into(),
        occurrence: "task-terminal-t1".into(),
        success: true,
        public_answer: None,
        now: 2,
    });
    follow(&f, "follow-peer", true);
    assert_eq!(
        peer_events(&f),
        ["turn_ended"],
        "the overtaken end is delivered"
    );
    peer_turn(&f, "t2", false);
    assert_eq!(peer_events(&f), ["turn_ended", "turn_failed"]);
    let held = f.store.agent_registrations("p").unwrap();
    assert!(held.iter().all(|r| r.live), "{held:?}");
}

#[test]
fn the_loss_of_the_peer_closes_a_follow_that_was_bound_late() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "peer".into(),
        occurrence: "agent-gone-peer-9".into(),
        success: false,
        public_answer: None,
        now: 2,
    });
    follow(&f, "follow-peer", true);
    assert_eq!(peer_events(&f), ["turn_failed"]);
    assert!(f
        .store
        .agent_registrations("p")
        .unwrap()
        .iter()
        .all(|r| !r.live));
}

#[test]
fn cancelling_the_followers_turn_does_not_end_its_follow() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    let task = f.task();
    f.apply(Operation::CancelTask {
        task: task.task_id,
        owner: "owner".into(),
        revision: task.revision,
    });
    peer_turn(&f, "t1", true);
    assert_eq!(peer_events(&f), ["turn_ended"]);
}

#[test]
fn an_agent_that_is_gone_follows_nobody() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    f.apply(Operation::ReleaseSpawn {
        room: "room".into(),
        source: "parent".into(),
    });
    peer_turn(&f, "t1", true);
    assert!(peer_events(&f).is_empty());
}

#[test]
fn a_follow_kept_after_the_followers_turn_does_not_hold_a_managed_machine_up() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "follow-peer", true);
    assert_eq!(f.store.agents_awaiting_wake().unwrap().len(), 1);
    f.settle("p", true);
    assert!(f.store.agents_awaiting_wake().unwrap().is_empty());
}

#[test]
fn only_a_peer_registration_reaches_across_rooms() {
    let f = Fixture::new();
    f.begin("p");
    follow(&f, "same-room-only", false);
    f.apply(Operation::SourceOutcome {
        room: "peer-room".into(),
        source: "peer".into(),
        occurrence: "turn-1".into(),
        success: true,
        public_answer: None,
        now: 2,
    });
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
}

#[test]
fn a_sender_still_working_in_another_room_does_not_hold_the_recipients_receipt() {
    let f = Fixture::new();
    f.begin("p");
    let Outcome::Event(event) = send_to_peer_room(&f, "first", "room").unwrap() else {
        panic!("event")
    };
    let prompt = format!("agent-event-peer-{}", event.sequence);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "peer-room".into(),
        agent: "peer".into(),
        prompt: prompt.clone(),
        run: Some("peer-run".into()),
        now: 2,
    });
    f.apply(Operation::Attempt {
        room: "peer-room".into(),
        agent: "peer".into(),
        sequence: event.sequence,
        prompt,
        target: None,
        run: None,
        now: 2,
        work: None,
        through: 0,
    });
    let receipt = f.store.agent_lifecycle(Operation::Receipt {
        room: "peer-room".into(),
        agent: "peer".into(),
        sequence: event.sequence,
        state: "accepted".into(),
        now: 3,
    });
    assert!(receipt.is_ok(), "{receipt:?}");
    assert_eq!(
        f.store.agent_inbox("peer-room", "peer", 0).unwrap()[0].state,
        "accepted"
    );
}

#[test]
fn a_later_turn_lists_every_live_registration_of_its_agents_other_tasks() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    follow(&f, "follow-peer", true);
    f.yield_now();
    f.settle("p", true);
    begin_turn(&f, "parent", "p2");
    let held = f
        .store
        .agent_registrations_of_other_tasks("room", "parent", "p2")
        .unwrap();
    let mut ids = held.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["follow-peer", "reg"],
        "the child's completion and the follow outlive the turn that made them"
    );
    assert!(
        f.store
            .agent_registrations_of_other_tasks("room", "parent", "p")
            .unwrap()
            .is_empty(),
        "the new task's own registrations are listed apart"
    );
    assert!(
        f.store
            .agent_registrations_of_other_tasks("room", "stranger", "p2")
            .unwrap()
            .is_empty(),
        "another agent's registrations are not listed"
    );
}

/// The parent asks a peer for each of `questions` and its turn ends with them open: the
/// correction turn runs. Returns what each answer does, and that turn.
fn corrected_after_asking(f: &Fixture, questions: &[&str]) -> (Vec<Operation>, String) {
    f.begin("p");
    let answers = questions
        .iter()
        .map(|question| {
            let Outcome::Event(asked) = send_to_peer_room(f, question, "room").unwrap() else {
                panic!("event")
            };
            Operation::SourceOutcome {
                room: "peer-room".into(),
                source: format!("agent-event-peer-{}", asked.sequence),
                occurrence: format!("done-{question}"),
                success: true,
                public_answer: Some(serde_json::json!({ "text": question })),
                now: 2,
            }
        })
        .collect();
    let Outcome::Settled { task, correction } = f.settle("p", true) else {
        panic!("settled")
    };
    assert!(correction, "the open question is corrected once");
    let corrects = task.pending_prompt_id.expect("the correction turn");
    f.begin(&corrects);
    (answers, corrects)
}

fn replies(f: &Fixture) -> Vec<InboxEvent> {
    f.store.agent_inbox("room", "parent", 0).unwrap()
}

/// The answers that wake the parent although its task ended or is blocked.
fn told_after_turn(f: &Fixture) -> Vec<String> {
    replies(f)
        .into_iter()
        .filter(|e| e.state == "pending" && e.payload["after_turn"] == true)
        .map(|e| e.payload["public_answer"]["text"].as_str().unwrap().into())
        .collect()
}

/// Row 2054: the reply comes in while the turn that corrects the first one is running. That turn
/// ends the task; a reply it did not read still wakes the agent, one it read does not.
#[test]
fn row2054_a_reply_the_last_turn_did_not_read_is_still_told() {
    for read in [false, true] {
        let f = Fixture::new();
        let (answers, corrects) = corrected_after_asking(&f, &["first"]);
        for answer in answers {
            f.apply(answer);
        }
        if read {
            f.apply(Operation::MarkRead {
                room: "room".into(),
                agent: "parent".into(),
                sequences: vec![replies(&f)[0].sequence],
                reader: None,
            });
        }
        f.settle(&corrects, true);
        assert_eq!(f.task().state, ExecutionState::Done, "read: {read}");
        assert_eq!(replies(&f).len(), 1);
        assert_eq!(told_after_turn(&f).len(), usize::from(!read));
    }
}

/// Row 2054: two replies come after both turns ended and the owner was asked. Each wakes the
/// agent, the first one too, while the second question is still open.
#[test]
fn row2054_every_reply_after_the_turn_end_block_is_told() {
    let f = Fixture::new();
    let (answers, corrects) = corrected_after_asking(&f, &["first", "second"]);
    f.settle(&corrects, true);
    assert_eq!(f.task().state, ExecutionState::Blocked);
    let mut states = Vec::new();
    for answer in answers {
        f.apply(answer);
        states.push((f.task().state, told_after_turn(&f)));
    }
    assert_eq!(
        states,
        [
            (ExecutionState::Blocked, vec!["first".to_owned()]),
            (
                ExecutionState::Done,
                vec!["first".to_owned(), "second".to_owned()]
            ),
        ]
    );
}

/// Row 2054: one reply comes in during the correction turn, unread, the other one after it. Both
/// wake the agent, and the second one ends the task.
#[test]
fn row2054_a_reply_during_and_one_after_the_last_turn_are_both_told() {
    let f = Fixture::new();
    let (answers, corrects) = corrected_after_asking(&f, &["first", "second"]);
    let mut answers = answers.into_iter();
    f.apply(answers.next().unwrap());
    f.settle(&corrects, true);
    assert_eq!(f.task().state, ExecutionState::Blocked);
    assert_eq!(told_after_turn(&f), ["first"]);
    f.apply(answers.next().unwrap());
    assert_eq!(f.task().state, ExecutionState::Done);
    assert_eq!(told_after_turn(&f), ["first", "second"]);
}
