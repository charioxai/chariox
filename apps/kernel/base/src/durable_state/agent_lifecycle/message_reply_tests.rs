//! A message read inside another task receives an outcome without borrowing that task's answer.
use super::*;
use tests::Fixture;

fn message(from: &str, to: &str, key: &str, text: &str, reply_requested: bool) -> InboxEvent {
    let mut event = occurrence(
        "room",
        to,
        from,
        key,
        "message",
        serde_json::json!({"message": text, "sender_room_id": "room"}),
    );
    event.reply_requested = reply_requested;
    event
}

/// The parent asks peer; peer is busy in its own task `pt`.
fn ask(f: &Fixture) -> InboxEvent {
    f.begin("p");
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: None,
        now: 1,
    });
    let Outcome::Event(question) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: message("parent", "peer", "q", "Are you covering PCD-04?", true),
    }) else {
        panic!("question admitted")
    };
    question
}

fn send_update(f: &Fixture) -> InboxEvent {
    let Outcome::Event(reply) = f.apply(Operation::Send {
        task: "pt".into(),
        prompt: "pt".into(),
        event: message(
            "peer",
            "parent",
            "a",
            "Yes, both, with geometry samples.",
            false,
        ),
    }) else {
        panic!("answer admitted")
    };
    reply
}

fn reply_obligation(f: &Fixture) -> AgentObligation {
    f.task()
        .obligations
        .into_iter()
        .find(|o| o.kind == "reply")
        .expect("the question holds a reply obligation")
}

/// A separate message cannot establish a reply while the exact delivery is unresolved.
#[test]
fn a_separate_message_does_not_settle_an_in_flight_request() {
    for state in ["submitting", "uncertain"] {
        let f = Fixture::new();
        let question = ask(&f);
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "peer".into(),
            sequence: question.sequence,
            prompt: "pt".into(),
            target: Some("pt".into()),
            run: None,
            now: 2,
            work: None,
            through: 0,
        });
        if state == "uncertain" {
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "peer".into(),
                sequence: question.sequence,
                state: "uncertain".into(),
                now: 3,
            });
        }
        send_update(&f);
        assert_eq!(
            reply_obligation(&f).status,
            "open",
            "delivery {state}: {:?}",
            reply_obligation(&f)
        );
    }
}

#[test]
fn a_message_before_the_question_was_read_is_not_its_reply() {
    let f = Fixture::new();
    ask(&f);
    send_update(&f);
    assert_eq!(reply_obligation(&f).status, "open");
}

fn read(f: &Fixture, question: &InboxEvent) {
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "peer".into(),
        sequences: vec![question.sequence],
        reader: None,
    });
}

fn ack_question(f: &Fixture, question: &InboxEvent, handled: bool) {
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "peer".into(),
        sequence: question.sequence,
        handled,
        now: 5,
        reader: None,
    });
}

/// The peer's task `pt` ends the way the runtime records it, on the task's own source.
fn peer_task_ends(f: &Fixture, success: bool, answer: Option<serde_json::Value>) {
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "pt".into(),
        occurrence: "task-terminal-pt".into(),
        success,
        public_answer: answer,
        now: 9,
    });
}

#[test]
fn a_separate_message_does_not_settle_an_acknowledged_request() {
    for handled in [false, true] {
        let f = Fixture::new();
        let question = ask(&f);
        read(&f, &question);
        ack_question(&f, &question, handled);
        send_update(&f);
        assert_eq!(
            reply_obligation(&f).status,
            "open",
            "acked with handled={handled}: {:?}",
            reply_obligation(&f)
        );
    }
}

#[test]
fn an_asker_waiting_on_the_reply_and_another_source_resumes_when_both_end() {
    let f = Fixture::new();
    let question = ask(&f);
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p".into(),
        run: Some("run".into()),
        id: "build".into(),
        kind: "delegate".into(),
        resource: Some("build".into()),
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "build-reg".into(),
            task_id: "p".into(),
            source_id: "build".into(),
            obligation_id: Some("build".into()),
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    let reply_registration = format!("completion-reply-{}", question.sequence);
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec![reply_registration.clone(), "build-reg".into()],
        cursor: 0,
        deadline: Some(60_000),
        reason: "the answer and the build".into(),
        now: 2,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 3,
    });
    assert_eq!(f.task().state, ExecutionState::Waiting);
    read(&f, &question);
    ack_question(&f, &question, true);
    peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "unrelated"})));
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "build".into(),
        occurrence: "exit".into(),
        success: true,
        public_answer: Some(serde_json::json!({"exit_code": 0})),
        now: 4,
    });
    let task = f.task();
    assert!(
        task.obligations.iter().all(|o| o.status != "open"),
        "{:?}",
        task.obligations
    );
    let events = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert!(
        events.iter().any(|e| e.kind == "source_lost"
            && e.source_id == format!("agent-event-peer-{}", question.sequence)),
        "the asker hears the reply: {events:?}"
    );
    assert!(
        events.iter().any(|e| e.source_id == "build"),
        "the asker hears the build: {events:?}"
    );
}

#[test]
fn a_recipient_task_cancelled_after_reading_the_question_ends_the_askers_reply() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    ack_question(&f, &question, false);
    peer_task_ends(&f, false, None);
    assert_eq!(
        reply_obligation(&f).status,
        "failed",
        "{:?}",
        reply_obligation(&f)
    );
    let told = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "source_lost")
        .expect("the asker hears that its recipient is gone");
    assert_eq!(
        told.payload["public_answer"],
        DelegateGoneReason::SourceLost.answer("peer")
    );
}

#[test]
fn a_recipient_finishing_other_work_returns_no_answer_to_the_request() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    ack_question(&f, &question, true);
    peer_task_ends(
        &f,
        true,
        Some(serde_json::json!({"excerpt": "done, covered"})),
    );
    assert_ne!(
        reply_obligation(&f).status,
        "open",
        "{:?}",
        reply_obligation(&f)
    );
    let told = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "source_lost")
        .expect("the asker hears why the request has no answer");
    assert_eq!(
        told.payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
}

#[test]
fn requests_read_during_the_same_turn_settle_once_each_after_reopening() {
    let mut f = Fixture::new();
    let first = ask(&f);
    let Outcome::Event(second) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: message("parent", "peer", "q2", "Where is the report?", true),
    }) else {
        panic!("second question admitted")
    };
    for request in [&first, &second] {
        read(&f, request);
        ack_question(&f, request, true);
    }
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());

    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
    for _ in 0..2 {
        peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "unrelated"})));
    }
    let results = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(results.len(), 2, "{results:?}");
    for request in [first, second] {
        let source = format!("agent-event-peer-{}", request.sequence);
        let result = results
            .iter()
            .find(|event| event.source_id == source)
            .unwrap();
        assert_eq!(result.kind, "source_lost");
        assert_eq!(
            result.payload["public_answer"],
            ReplyOutcome::no_answer("peer")
        );
    }
}

#[test]
fn a_recipient_deleted_after_reading_the_question_ends_the_askers_reply() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    ack_question(&f, &question, true);
    f.apply(Operation::DelegateUnavailable {
        room: "room".into(),
        agent: "peer".into(),
        reason: DelegateGoneReason::Deleted,
        now: 9,
    });
    assert_eq!(
        reply_obligation(&f).status,
        "failed",
        "{:?}",
        reply_obligation(&f)
    );
}

/// The asker's results for `question`, which must settle exactly once.
fn reply_results(f: &Fixture, question: &InboxEvent) -> Vec<InboxEvent> {
    let source = format!("agent-event-peer-{}", question.sequence);
    f.store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.source_id == source)
        .collect()
}

#[test]
fn a_question_read_but_not_acknowledged_settles_with_no_answer_when_its_turn_ends() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "unrelated"})));
    peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "unrelated"})));
    assert_ne!(reply_obligation(&f).status, "open");
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].kind, "source_lost");
    assert_eq!(
        results[0].payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
    let (request, _) = f
        .store
        .agent_inbox_event(question.sequence)
        .unwrap()
        .unwrap();
    assert_eq!(
        request.state, "expired",
        "the request is not delivered again"
    );
}

#[test]
fn a_message_the_reading_turn_sent_the_asker_is_the_requests_answer() {
    for ack in [None, Some(false), Some(true)] {
        let f = Fixture::new();
        let question = ask(&f);
        read(&f, &question);
        if let Some(handled) = ack {
            ack_question(&f, &question, handled);
        }
        send_update(&f);
        assert_eq!(reply_obligation(&f).status, "open", "ack {ack:?}");
        peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "private"})));
        peer_task_ends(&f, true, Some(serde_json::json!({"excerpt": "private"})));
        assert_ne!(reply_obligation(&f).status, "open", "ack {ack:?}");
        let results = reply_results(&f, &question);
        assert_eq!(results.len(), 1, "ack {ack:?}: {results:?}");
        assert_eq!(results[0].kind, "source_completed", "ack {ack:?}");
        assert_eq!(
            results[0].payload["public_answer"],
            serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."}),
            "ack {ack:?}"
        );
    }
}

#[test]
fn row2044_the_last_message_to_the_asker_answers_whole() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    send_update(&f);
    let long = "x".repeat(20_000);
    f.apply(Operation::Send {
        task: "pt".into(),
        prompt: "pt".into(),
        event: message("peer", "parent", "long", &long, false),
    });
    peer_task_ends(&f, true, None);
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].payload["public_answer"]["excerpt"], long);
}

/// Row 2044: the sender chose the length of its reply. As long as a message can be, it arrives
/// whole; a longer one is refused with the reason, never cut.
#[test]
fn row2044_a_named_reply_arrives_whole_up_to_the_longest_message() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    ack_question(&f, &question, true);
    let prefix = format!("Reply to message {}: ", question.sequence);
    let sent = |text: &str| message("peer", "parent", "answer", text, false);
    let envelope = serde_json::to_string(&sent("").payload).unwrap().len();
    let longest = "z".repeat(MESSAGE_LIMIT - envelope - prefix.len());
    let refused = f
        .store
        .agent_lifecycle(Operation::Send {
            task: "pt".into(),
            prompt: "pt".into(),
            event: sent(&format!("{prefix}{longest}z")),
        })
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("event payload limit") && refused.contains("shorter text"),
        "{refused}"
    );
    assert_eq!(reply_obligation(&f).status, "open");
    f.apply(Operation::Send {
        task: "pt".into(),
        prompt: "pt".into(),
        event: sent(&format!("{prefix}{longest}")),
    });
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    let completion = inbox
        .iter()
        .find(|event| event.kind == "source_completed")
        .expect("the request is settled");
    assert_eq!(completion.payload["public_answer"]["excerpt"], longest);
}

#[test]
fn a_message_naming_the_request_delivers_its_answer_to_the_waiting_sender() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    ack_question(&f, &question, true);
    let response = format!("Reply to message {}: Yes, both.", question.sequence);

    f.apply(Operation::Send {
        task: "pt".into(),
        prompt: "pt".into(),
        event: message("peer", "parent", "answer", &response, false),
    });

    assert_ne!(reply_obligation(&f).status, "open");
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    let completion = inbox
        .iter()
        .find(|event| event.kind == "source_completed")
        .expect("the sender task receives the requested result");
    assert_eq!(completion.payload["public_answer"]["excerpt"], "Yes, both.");
    assert!(inbox
        .iter()
        .any(|event| event.payload["message"] == response));
}

#[test]
fn only_the_sender_can_withdraw_a_reply_request_and_retries_leave_it_settled() {
    let f = Fixture::new();
    let question = ask(&f);
    let withdraw = |agent: &str| Operation::WithdrawReply {
        room: "room".into(),
        agent: agent.into(),
        sequence: question.sequence,
        now: 10,
    };
    assert!(f.store.agent_lifecycle(withdraw("peer")).is_err());
    assert_eq!(reply_obligation(&f).status, "open");
    f.apply(withdraw("parent"));
    f.apply(withdraw("parent"));

    assert_ne!(reply_obligation(&f).status, "open");
    assert_eq!(
        f.store
            .agent_inbox_event(question.sequence)
            .unwrap()
            .unwrap()
            .0
            .state,
        "expired"
    );
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.payload["public_answer"]["kind"] == "reply_withdrawn")
            .count(),
        1
    );
}

/// The peer's turn `pt` parks on a running worker: the provider ends the turn and the task waits.
fn peer_turn_parks(f: &Fixture) {
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: None,
        id: "peer-worker".into(),
        kind: "delegate".into(),
        resource: Some("worker".into()),
        now: 2,
    });
    f.apply(Operation::Subscribe {
        task: "pt".into(),
        prompt: "pt".into(),
        registration: Registration {
            id: "peer-worker-reg".into(),
            task_id: "pt".into(),
            source_id: "worker".into(),
            obligation_id: Some("peer-worker".into()),
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    f.apply(Operation::Yield {
        task: "pt".into(),
        prompt: "pt".into(),
        registrations: vec!["peer-worker-reg".into()],
        cursor: 0,
        deadline: Some(60_000),
        reason: "worker result".into(),
        now: 3,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: "peer-run".into(),
        has_answer: true,
        cancelled: false,
        now: 4,
    });
    let peer = f
        .store
        .agent_tasks(Some("room"), Some("peer"))
        .unwrap()
        .remove(0);
    assert_eq!(peer.state, ExecutionState::Waiting, "{peer:?}");
}

/// A turn that read the request and then parked its task has ended: the asker gets the message
/// that turn sent it, or no answer, while the recipient's task still waits.
#[test]
fn a_request_read_in_a_turn_that_parks_settles_when_that_turn_ends() {
    for answered in [true, false] {
        let f = Fixture::new();
        let question = ask(&f);
        read(&f, &question);
        if answered {
            send_update(&f);
        }
        peer_turn_parks(&f);
        assert_ne!(reply_obligation(&f).status, "open", "answered {answered}");
        let results = reply_results(&f, &question);
        assert_eq!(results.len(), 1, "answered {answered}: {results:?}");
        let expected = if answered {
            serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."})
        } else {
            ReplyOutcome::no_answer("peer")
        };
        assert_eq!(
            results[0].payload["public_answer"], expected,
            "answered {answered}"
        );
    }
}

/// A request steered into the running turn is shown and answered there while its delivery is still
/// unresolved; the turn parks. The accepted receipt then settles the request with that turn's
/// answer, once, and the recipient's task keeps waiting.
#[test]
fn an_accepted_late_steer_settles_with_the_parked_turns_answer() {
    for state in ["submitting", "uncertain"] {
        let f = Fixture::new();
        let question = ask(&f);
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "peer".into(),
            sequence: question.sequence,
            prompt: "pt".into(),
            target: Some("pt".into()),
            run: None,
            now: 2,
            work: None,
            through: 0,
        });
        if state == "uncertain" {
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "peer".into(),
                sequence: question.sequence,
                state: "uncertain".into(),
                now: 2,
            });
        }
        read(&f, &question);
        send_update(&f);
        peer_turn_parks(&f);
        assert!(reply_results(&f, &question).is_empty(), "delivery {state}");
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "peer".into(),
            sequence: question.sequence,
            state: "accepted".into(),
            now: 5,
        });
        let results = reply_results(&f, &question);
        assert_eq!(results.len(), 1, "delivery {state}: {results:?}");
        assert_eq!(
            results[0].payload["public_answer"],
            serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."}),
            "delivery {state}"
        );
        assert_ne!(reply_obligation(&f).status, "open", "delivery {state}");
        let peer = f
            .store
            .agent_tasks(Some("room"), Some("peer"))
            .unwrap()
            .remove(0);
        assert_eq!(peer.state, ExecutionState::Waiting, "delivery {state}");
    }
}

fn prepare_peer_catalog(f: &Fixture) {
    f.apply(Operation::PrepareCatalogContinuation {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: "peer-run".into(),
        next_prompt: "task-catalog:pt".into(),
        now: 4,
    });
}

/// A turn that hands its task to an MCP catalog continuation has ended: the runtime settles no
/// turn there, so the continuation's preparation settles what that turn read.
#[test]
fn a_request_read_in_a_turn_that_continues_after_a_catalog_change_settles_at_that_turn() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    send_update(&f);
    prepare_peer_catalog(&f);
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."})
    );
}

/// Only a message the reading turn itself sent answers the request, not one an earlier turn of
/// the same task sent after the request arrived.
#[test]
fn a_message_an_earlier_turn_of_the_task_sent_does_not_answer_a_later_read() {
    let f = Fixture::new();
    let question = ask(&f);
    send_update(&f);
    prepare_peer_catalog(&f);
    f.apply(Operation::BeginContinuation {
        task: "pt".into(),
        room: "room".into(),
        agent: "peer".into(),
        prompt: "task-catalog:pt".into(),
        run: None,
        now: 5,
    });
    read(&f, &question);
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "task-catalog:pt".into(),
        run: "peer-run".into(),
        has_answer: true,
        cancelled: false,
        now: 6,
    });
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
}

/// A turn that blocked its task and then failed has ended: the asker hears the turn was lost and
/// the task keeps its block for the owner.
#[test]
fn a_request_read_in_a_turn_that_fails_after_blocking_its_task_settles() {
    let f = Fixture::new();
    let question = ask(&f);
    read(&f, &question);
    send_update(&f);
    f.apply(Operation::Block {
        task: "pt".into(),
        prompt: "pt".into(),
        reason: "Needs the owner's sign-off".into(),
    });
    let peer = f
        .store
        .agent_tasks(Some("room"), Some("peer"))
        .unwrap()
        .remove(0);
    assert_eq!(
        end_failed_turn(&f.store, &peer, "Provider run failed".into()).unwrap(),
        None
    );
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        DelegateGoneReason::SourceLost.answer("peer")
    );
    let peer = f
        .store
        .agent_tasks(Some("room"), Some("peer"))
        .unwrap()
        .remove(0);
    assert_eq!(peer.state, ExecutionState::Blocked);
}

fn end_held_turn(f: &Fixture) {
    f.apply(Operation::EndHeldTurn {
        task: "pt".into(),
        prompt: "pt".into(),
    });
}

fn delivery_receipt(f: &Fixture, question: &InboxEvent, state: &str) {
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "peer".into(),
        sequence: question.sequence,
        state: state.into(),
        now: 5,
    });
}

/// A request steered into a turn that ends in a catalog handoff or a background hold, accepted
/// before or after that end and never shown, was not read there: it goes back to pending, and a
/// message that turn sent the asker is not its answer.
#[test]
#[allow(clippy::type_complexity)]
fn an_unread_steered_request_returns_to_pending_when_its_turn_hands_over_or_holds() {
    let ends: [(&str, fn(&Fixture)); 2] =
        [("catalog", prepare_peer_catalog), ("held", end_held_turn)];
    for (end_name, end) in ends {
        for accepted_before_end in [true, false] {
            let case = format!("{end_name}, accepted before end: {accepted_before_end}");
            let f = Fixture::new();
            let question = ask(&f);
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "peer".into(),
                sequence: question.sequence,
                prompt: "pt".into(),
                target: Some("pt".into()),
                run: None,
                now: 2,
                work: None,
                through: 0,
            });
            if accepted_before_end {
                delivery_receipt(&f, &question, "accepted");
            }
            send_update(&f);
            end(&f);
            if !accepted_before_end {
                delivery_receipt(&f, &question, "accepted");
            }
            assert!(reply_results(&f, &question).is_empty(), "{case}");
            let row = f
                .store
                .agent_inbox("room", "peer", 0)
                .unwrap()
                .into_iter()
                .find(|event| event.sequence == question.sequence)
                .unwrap();
            assert_eq!(row.state, "pending", "{case}");
        }
    }
}

/// The notification turn of a background call reuses the prompt of the turn that launched the
/// call: a message that launching turn sent the asker does not answer a request the notification
/// turn reads first.
#[test]
fn a_message_the_launching_turn_sent_does_not_answer_a_request_read_in_the_notification_turn() {
    let f = Fixture::new();
    let question = ask(&f);
    send_update(&f);
    end_held_turn(&f);
    read(&f, &question);
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: "peer-run".into(),
        has_answer: true,
        cancelled: false,
        now: 6,
    });
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
}

/// A steer still in flight when its held turn ends is read by the notification turn: that turn's
/// end settles it, with the message it sent the asker or no answer, never with the outcome the
/// held turn left, whether the accepted receipt comes before or after the notification turn ends.
#[test]
fn an_in_flight_steer_read_in_the_notification_turn_settles_with_that_turns_outcome() {
    for replies in [true, false] {
        for accepted_before_end in [true, false] {
            let case = format!("replies: {replies}, accepted before end: {accepted_before_end}");
            let f = Fixture::new();
            let question = ask(&f);
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "peer".into(),
                sequence: question.sequence,
                prompt: "pt".into(),
                target: Some("pt".into()),
                run: None,
                now: 2,
                work: None,
                through: 0,
            });
            end_held_turn(&f);
            read(&f, &question);
            if replies {
                send_update(&f);
            }
            if accepted_before_end {
                delivery_receipt(&f, &question, "accepted");
                assert!(reply_results(&f, &question).is_empty(), "{case}");
            }
            f.apply(Operation::Settle {
                room: "room".into(),
                agent: "peer".into(),
                prompt: "pt".into(),
                run: "peer-run".into(),
                has_answer: true,
                cancelled: false,
                now: 6,
            });
            if !accepted_before_end {
                delivery_receipt(&f, &question, "accepted");
            }
            let results = reply_results(&f, &question);
            assert_eq!(results.len(), 1, "{case}: {results:?}");
            let expected = if replies {
                serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."})
            } else {
                ReplyOutcome::no_answer("peer")
            };
            assert_eq!(results[0].payload["public_answer"], expected, "{case}");
        }
    }
}

/// Review 1856-1: the launching turn read an in-flight steer and answered the asker before its
/// hold. The notification turn reads the request again and sends nothing: the asker gets the
/// launching turn's answer, whether the accepted receipt comes before or after that turn ends.
#[test]
fn a_reread_without_a_reply_keeps_the_answer_the_held_turn_sent() {
    for accepted_before_end in [true, false] {
        let case = format!("accepted before end: {accepted_before_end}");
        let f = Fixture::new();
        let question = ask(&f);
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "peer".into(),
            sequence: question.sequence,
            prompt: "pt".into(),
            target: Some("pt".into()),
            run: None,
            now: 2,
            work: None,
            through: 0,
        });
        read(&f, &question);
        send_update(&f);
        end_held_turn(&f);
        read(&f, &question);
        if accepted_before_end {
            delivery_receipt(&f, &question, "accepted");
        }
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "peer".into(),
            prompt: "pt".into(),
            run: "peer-run".into(),
            has_answer: true,
            cancelled: false,
            now: 6,
        });
        if !accepted_before_end {
            delivery_receipt(&f, &question, "accepted");
        }
        let results = reply_results(&f, &question);
        assert_eq!(results.len(), 1, "{case}: {results:?}");
        assert_eq!(
            results[0].payload["public_answer"],
            serde_json::json!({"agent_id": "peer", "excerpt": "Yes, both, with geometry samples."}),
            "{case}"
        );
    }
}

/// Reviewer P1 (#1856): the peer's turn blocks its task, then reads a pending request through the
/// inbox tools while that prompt still runs. The read binds to the Blocked task, and the end of
/// the turn gives the asker exactly one outcome.
#[test]
fn a_request_read_after_the_turn_blocked_its_task_settles_once_at_the_turns_end() {
    let f = Fixture::new();
    let question = ask(&f);
    f.apply(Operation::Block {
        task: "pt".into(),
        prompt: "pt".into(),
        reason: "need the owner to choose".into(),
    });
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "peer".into(),
        sequences: vec![question.sequence],
        reader: Some(InboxReader {
            task: "pt".into(),
            prompt: "pt".into(),
        }),
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: "peer-run".into(),
        has_answer: true,
        cancelled: false,
        now: 6,
    });
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
}

/// Reviewer P1 (#1856): the peer's turn asks the owner a question, the owner answers it while the
/// turn still runs (the task waits again), and the turn then reads a pending request through the
/// inbox tools. The read binds to that task, and the turn's end gives the asker one outcome.
#[test]
fn a_request_read_after_the_owner_answered_the_turns_question_settles_once() {
    let f = Fixture::new();
    let question = ask(&f);
    f.apply(Operation::BlockForQuestion {
        task: "pt".into(),
        prompt: "pt".into(),
        reason: "which dataset?".into(),
        reply: None,
    });
    let revision = f.store.agent_task("pt").unwrap().unwrap().blocked_revision;
    f.apply(Operation::AnswerTaskQuestion {
        room: "room".into(),
        task: "pt".into(),
        revision,
        reply: Some("the second".into()),
        now: 4,
    });
    // Neither Working nor Blocked: the state the earlier reader binding left out.
    assert_eq!(
        f.store.agent_task("pt").unwrap().unwrap().state,
        ExecutionState::Waiting
    );
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "peer".into(),
        sequences: vec![question.sequence],
        reader: Some(InboxReader {
            task: "pt".into(),
            prompt: "pt".into(),
        }),
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "peer".into(),
        prompt: "pt".into(),
        run: "peer-run".into(),
        has_answer: true,
        cancelled: false,
        now: 6,
    });
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        ReplyOutcome::no_answer("peer")
    );
}

/// Reviewer P1 (#1856): after the owner answers the turn's question (the task waits again), the
/// turn reads a pending request and then its provider fails. The failed turn still ends: the asker
/// gets one source-lost outcome, and the task keeps waiting for the owner's continuation.
#[test]
fn a_request_read_after_the_owner_answered_settles_once_when_the_turn_fails() {
    let f = Fixture::new();
    let question = ask(&f);
    f.apply(Operation::BlockForQuestion {
        task: "pt".into(),
        prompt: "pt".into(),
        reason: "which dataset?".into(),
        reply: None,
    });
    let revision = f.store.agent_task("pt").unwrap().unwrap().blocked_revision;
    f.apply(Operation::AnswerTaskQuestion {
        room: "room".into(),
        task: "pt".into(),
        revision,
        reply: Some("the second".into()),
        now: 4,
    });
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "peer".into(),
        sequences: vec![question.sequence],
        reader: Some(InboxReader {
            task: "pt".into(),
            prompt: "pt".into(),
        }),
    });
    let answered = f.store.agent_task("pt").unwrap().unwrap();
    assert_eq!(answered.state, ExecutionState::Waiting);
    assert_eq!(
        end_failed_turn(&f.store, &answered, "Provider run failed".into()).unwrap(),
        None
    );
    let results = reply_results(&f, &question);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0].payload["public_answer"],
        DelegateGoneReason::SourceLost.answer("peer")
    );
    let after = f.store.agent_task("pt").unwrap().unwrap();
    assert_eq!(after.state, ExecutionState::Waiting);
    assert_eq!(after.pending_prompt_id, answered.pending_prompt_id);
    assert_eq!(after.revision, answered.revision);
}
