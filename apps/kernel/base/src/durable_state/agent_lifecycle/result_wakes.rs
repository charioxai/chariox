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
        "success": true, "public_answer": {"excerpt":"The same words."}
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
                5 | 12 => json!({}),
                _ => json!({"notify":"results","background_work_still_running":["count apples"]}),
            };
            let task = if matches!(n, 4 | 15) {
                format!("spawn-prompt-{from}")
            } else {
                n.to_string()
            };
            let row = record(&store, end(from, &task, details));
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
    for id in ["note", "timer", "receipt"] {
        record(&f.store, end("elm", id, json!({})));
    }
    assert!(front(&f.store).is_none());
    let own = record(
        &f.store,
        end(
            "elm",
            "spawn-prompt-elm",
            json!({"other_tasks_unfinished":true}),
        ),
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
    record(&f.store, end("elm", "pick", json!({"notify":"results"})));
    assert!(front(&f.store).is_none());
    assert_eq!(f.store.agent_inbox(ROOM, LEAD, 0).unwrap().len(), 2);
    let next = record(&f.store, end("elm", "later", json!({"notify":"results"})));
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
    record(
        &f.store,
        end(
            "ash",
            "old",
            json!({"worked_since":true,"unrelated_turn":true}),
        ),
    );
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

#[test]
fn the_accepted_brief_in_another_room_decides_which_finish_may_wake() {
    let f = tests::Fixture::new();
    f.apply(Operation::Begin {
        room: ROOM.into(),
        agent: LEAD.into(),
        owner: "owner".into(),
        prompt: "plan".into(),
        run: Some("planning".into()),
        now: 1,
    });
    for (n, mode, running, wakes) in [
        ("delegate", None, false, true),
        ("brief", Some("inbox_only"), false, false),
        ("all", Some("every_turn"), true, true),
    ] {
        let mut message = occurrence(
            "orchard",
            "elm",
            LEAD,
            n,
            "message",
            json!({"message":"Pick apples","sender_room_id":ROOM,"sender_agent_id":LEAD,"cross_room_child":true,"notify":mode}),
        );
        message.urgent = true;
        let Outcome::Event(brief) = f.apply(Operation::Send {
            task: "plan".into(),
            prompt: "plan".into(),
            event: message,
        }) else {
            panic!("missing brief")
        };
        let id = brief.transport_prompt_id(false);
        f.apply(Operation::Attempt {
            room: "orchard".into(),
            agent: "elm".into(),
            sequence: brief.sequence,
            prompt: id.clone(),
            target: None,
            run: Some("picking".into()),
            now: 2,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "orchard".into(),
            agent: "elm".into(),
            sequence: brief.sequence,
            state: "accepted".into(),
            now: 3,
        });
        let finish = end(
            "elm",
            &id,
            json!({"child_room_id":"orchard","waiting":running}),
        );
        let row = record(&f.store, finish);
        assert_eq!(front(&f.store).is_some(), wakes, "{n}");
        if wakes {
            handled(&f.store, &row);
        }
    }
}

#[test]
fn the_quiet_outcome_cannot_lead_or_block_an_urgent_delivery() {
    let f = tests::Fixture::new();
    let mut progress = end("ash", "ongoing", json!({"notify":"results","waiting":true}));
    progress.urgent = true;
    record(&f.store, progress);
    assert!(f
        .store
        .agent_urgent_delivery_front(ROOM, LEAD)
        .unwrap()
        .is_none());
    let mut error = end(
        "elm",
        "refusal",
        json!({"notify":"inbox_only","success":false,"outcome":{"kind":"model_refused"}}),
    );
    error.urgent = true;
    let error = record(&f.store, error);
    assert_eq!(
        error.payload["wake_summary"],
        "elm: refused by its provider"
    );
    assert_eq!(
        f.store.agent_urgent_delivery_front(ROOM, LEAD).unwrap(),
        Some(error.clone())
    );
    assert_eq!(f.store.agent_read_cursor(&error, None).unwrap(), 0);
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: LEAD.into(),
        sequence: error.sequence,
        prompt: "follow".into(),
        target: None,
        run: Some("read".into()),
        now: 4,
        work: None,
        through: 0,
    });
}

#[test]
fn an_existing_spawn_brief_still_reports_its_result_by_default() {
    let f = tests::Fixture::new();
    let finish = end(
        "elm",
        "spawn-prompt-elm",
        json!({"child_room_id":"orchard"}),
    );
    let row = record(&f.store, finish);
    assert_eq!(front(&f.store), Some(row));
}

#[test]
fn first_assignment_keeps_its_choice_when_a_queued_turn_starts_after_restart() {
    use super::finish_notice::Notify;
    let dir = crate::test_temp_dir::TestTempDir::new("notice-restart");
    let path = dir.path().join("state.sqlite");
    let begin = |notify| Operation::BeginAssigned {
        owner: "owner".into(),
        room: ROOM.into(),
        agent: "elm".into(),
        prompt: "spawn-prompt-elm".into(),
        run: None,
        now: 10,
        notify,
    };
    {
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        store.agent_lifecycle(begin(Notify::InboxOnly)).unwrap();
    }
    let store = DurableKernelStateStore::open_owned(path).unwrap();
    let Outcome::Task(task) = store.agent_lifecycle(begin(Notify::EveryTurn)).unwrap() else {
        panic!("no task")
    };
    assert_eq!(task.notify, Some(Notify::InboxOnly));
    let mut old = serde_json::to_value(&task).unwrap();
    old.as_object_mut().unwrap().remove("notify");
    assert_eq!(
        serde_json::from_value::<AgentTaskExecution>(old)
            .unwrap()
            .notify,
        None
    );
}

#[test]
fn a_cross_kernel_peer_result_is_not_silenced_by_prior_urgent_message() {
    // The receiving kernel cannot observe whether a remote peer ran further tools or work after
    // sending an urgent message, so cross-kernel peer_event results must never be silenced here.
    let f = tests::Fixture::new();
    let mut message = occurrence(
        ROOM,
        LEAD,
        "peer:south:elm",
        "south:result",
        "message",
        json!({"message":"Ready","sender_kernel_id":"south","sender_room_id":"orchard","sender_agent_id":"elm","sender_prompt_id":"pick"}),
    );
    message.urgent = true;
    let sent = record(&f.store, message);
    handled(&f.store, &sent);
    let finish = |room: &str, prompt: &str, success| {
        occurrence(
            ROOM,
            LEAD,
            &format!("south/{room}/elm"),
            &format!("task-terminal-{prompt}"),
            "peer_event",
            json!({"success":success,"turn":{"agent_id":"elm","turn_ref":prompt}}),
        )
    };
    let same = record(&f.store, finish("orchard", "pick", true));
    assert_eq!(front(&f.store), Some(same.clone()));
    handled(&f.store, &same);
    let other = record(&f.store, finish("market", "pick", true));
    assert_eq!(front(&f.store), Some(other.clone()));
    handled(&f.store, &other);
    let later = record(&f.store, finish("orchard", "send", true));
    assert_eq!(front(&f.store), Some(later));
}

#[test]
fn waits_for_peer_ignores_corrupt_task_and_registration_json_rows() {
    let f = tests::Fixture::new();
    f.begin("p");
    // Plant corrupt JSON in both agent_tasks and agent_registrations for the same agent,
    // including a valid waiting task pointing at a corrupt registration so json_valid(r.payload)
    // is also exercised.
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "INSERT INTO agent_tasks(task_id, room_id, agent_id, prompt_id, payload)
         VALUES ('corrupt-task', ?1, ?2, 'corrupt-prompt', '{bad json')",
        rusqlite::params![ROOM, LEAD],
    )
    .unwrap();
    db.execute(
        "INSERT INTO agent_tasks(task_id, room_id, agent_id, prompt_id, payload)
         VALUES ('waiting-task', ?1, ?2, 'waiting-prompt',
                 '{\"state\":\"waiting\",\"wait\":{\"registration_ids\":[\"corrupt-reg\"]}}')",
        rusqlite::params![ROOM, LEAD],
    )
    .unwrap();
    db.execute(
        "INSERT INTO agent_registrations(id, task_id, payload)
         VALUES ('corrupt-reg', 'waiting-task', '{bad json')",
        [],
    )
    .unwrap();
    drop(db);

    let finish = occurrence(
        ROOM,
        LEAD,
        "south/orchard/elm",
        "task-terminal-corrupt-check",
        "peer_event",
        json!({"success":true,"turn":{"agent_id":"elm","turn_ref":"pick"}}),
    );
    // Must not fail with SQLite malformed JSON; healthy peer_event admission still succeeds.
    let row = record(&f.store, finish);
    assert_eq!(front(&f.store), Some(row));
}

#[test]
fn the_person_can_ask_for_one_result_without_following_the_next_prompt() {
    let f = tests::Fixture::new();
    let selected = end("ash", "pick", json!({"notify":"results"}));
    let result = record(&f.store, selected);
    assert_eq!(front(&f.store), Some(result.clone()));
    handled(&f.store, &result);
    let ordinary = end("ash", "rest", json!({}));
    let receipt = record(&f.store, ordinary);
    assert!(receipt.quiet_notice());
    assert!(front(&f.store).is_none());
}

#[test]
fn a_persons_prompt_names_the_leader_notice_only_when_chosen() {
    let mut request = json!({"session_id":"garden", "attachment_id":"desk",
        "target_agent_id":"ash", "prompt":"Check the fruit", "attachments":[]});
    let round_trip = |value: &Value| {
        let prompt: crate::local::SubmitPromptRequest =
            serde_json::from_value(value.clone()).unwrap();
        serde_json::to_value(prompt).unwrap()
    };
    assert_eq!(round_trip(&request), request);
    for mode in ["results", "every_turn"] {
        request["notify"] = mode.into();
        assert_eq!(round_trip(&request), request);
    }
    request["notify"] = "unknown".into();
    assert!(serde_json::from_value::<crate::local::SubmitPromptRequest>(request).is_err());
}

#[test]
fn a_peer_receipt_keeps_its_first_decision_when_the_creator_follow_ends() {
    let f = tests::Fixture::new();
    let mut event = occurrence(
        ROOM,
        LEAD,
        "south/orchard/elm",
        "task-terminal-pick",
        "peer_event",
        json!({"task_id":"first","success":true,"unrelated_turn":true,
               "turn":{"agent_id":"elm","turn_ref":"pick"}}),
    );
    let first = record(&f.store, event.clone());
    assert!(first.quiet_notice());
    event
        .payload
        .as_object_mut()
        .unwrap()
        .remove("unrelated_turn");
    event.payload["task_id"] = "later".into();
    let retry = record(&f.store, event.clone());
    assert_eq!(retry.sequence, first.sequence);
    assert!(retry.quiet_notice());
    assert_eq!(retry.payload["task_ids"], json!(["first", "later"]));
    assert!(front(&f.store).is_none());
    event.payload["success"] = false.into();
    assert!(f.store.agent_lifecycle(Operation::Occur(event)).is_err());
}

fn start_child(f: &tests::Fixture) {
    f.apply(Operation::Begin {
        room: ROOM.into(),
        agent: "elm".into(),
        owner: "owner".into(),
        prompt: "pick".into(),
        run: Some("picking".into()),
        now: 1,
    });
}

#[test]
fn queued_or_earlier_messages_cannot_replace_the_result() {
    for urgent in [false, true] {
        let f = tests::Fixture::new();
        start_child(&f);
        let mut message = occurrence(
            ROOM,
            LEAD,
            "elm",
            "boxes",
            "message",
            json!({"message":"Ready"}),
        );
        message.urgent = urgent;
        let Outcome::Event(sent) = f.apply(Operation::Send {
            task: "pick".into(),
            prompt: "pick".into(),
            event: message,
        }) else {
            panic!("missing message")
        };
        if urgent {
            handled(&f.store, &sent);
            f.apply(Operation::Progress {
                task: "pick".into(),
                prompt: "pick".into(),
                receipt: "second-box".into(),
                now: sent.arrived_at_ms.unwrap() + 1,
            });
        }
        let finish = record(&f.store, end("elm", "pick", json!({"notify":"results"})));
        assert_eq!(front(&f.store), Some(finish), "urgent={urgent}");
    }
}

#[test]
fn a_nonurgent_peer_message_is_not_a_wake() {
    let f = tests::Fixture::new();
    record(
        &f.store,
        occurrence(
            ROOM,
            LEAD,
            "peer:south:elm",
            "south:result",
            "message",
            json!({"message":"Ready","sender_kernel_id":"south","sender_room_id":"orchard","sender_agent_id":"elm","sender_prompt_id":"pick"}),
        ),
    );
    let finish = record(
        &f.store,
        occurrence(
            ROOM,
            LEAD,
            "south/orchard/elm",
            "task-terminal-pick",
            "peer_event",
            json!({"success":true,"turn":{"agent_id":"elm","turn_ref":"pick"}}),
        ),
    );
    assert_eq!(front(&f.store), Some(finish));
}

#[test]
fn an_unrelated_later_turn_does_not_replace_an_assigned_result() {
    let f = tests::Fixture::new();
    let finish = record(
        &f.store,
        end("elm", "spawn-prompt-elm", json!({"worked_since":true})),
    );
    assert_eq!(front(&f.store), Some(finish));
}

fn brief_in_running_turn(steer: bool) {
    let f = tests::Fixture::new();
    start_child(&f);
    let mut message = occurrence(
        ROOM,
        "elm",
        LEAD,
        "boxes",
        "message",
        json!({"message":"Pick apples","sender_room_id":ROOM,"sender_agent_id":LEAD}),
    );
    message.urgent = steer;
    let brief = record(&f.store, message);
    if steer {
        f.apply(Operation::Attempt {
            room: ROOM.into(),
            agent: "elm".into(),
            sequence: brief.sequence,
            prompt: brief.transport_prompt_id(false),
            target: Some("pick".into()),
            run: Some("picking".into()),
            now: 2,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: ROOM.into(),
            agent: "elm".into(),
            sequence: brief.sequence,
            state: "accepted".into(),
            now: 3,
        });
    }
    f.apply(Operation::MarkShown {
        room: ROOM.into(),
        agent: "elm".into(),
        sequences: vec![brief.sequence],
        reader: Some(InboxReader {
            task: "pick".into(),
            prompt: "pick".into(),
        }),
    });
    let finish = record(&f.store, end("elm", "pick", json!({})));
    assert_eq!(front(&f.store), Some(finish));
}

#[test]
fn a_steered_brief_counts_for_the_turn_that_received_it() {
    brief_in_running_turn(true);
}

#[test]
fn a_brief_read_in_the_inbox_counts_for_the_reading_turn() {
    brief_in_running_turn(false);
}

#[test]
fn an_explicit_wait_survives_a_quiet_finish_in_either_order() {
    for first in [true, false] {
        let f = tests::Fixture::new();
        f.begin("p");
        f.register();
        f.subscribe();
        f.yield_now();
        let quiet = || {
            let mut finish = end("child", "pick", json!({"notify":"inbox_only"}));
            finish.room_id = "room".into();
            finish.agent_id = "parent".into();
            assert!(record(&f.store, finish).quiet_notice());
        };
        if first {
            quiet();
        }
        f.apply(Operation::SourceOutcome {
            now: 4,
            room: "room".into(),
            source: "child".into(),
            occurrence: "task-terminal-pick".into(),
            success: true,
            public_answer: None,
        });
        if !first {
            quiet();
        }
        let receipt = f
            .store
            .agent_delivery_front("room", "parent")
            .unwrap()
            .expect("wait lost");
        assert_eq!(receipt.kind, "source_completed");
    }
}

#[test]
fn the_creators_brief_can_be_second_in_a_peer_batch() {
    for urgent in [false, true] {
        let f = tests::Fixture::new();
        let send = |sender: &str, urgent| {
            let mut message = occurrence(
                "orchard",
                "elm",
                &format!("peer:south:{sender}"),
                sender,
                "message",
                json!({"message":"Pick apples","sender_kernel_id":"south","sender_room_id":ROOM,"sender_agent_id":sender}),
            );
            message.urgent = urgent;
            record(&f.store, message)
        };
        let first = send("other", true);
        let last = send(LEAD, urgent);
        let prompt = first.transport_prompt_id(false);
        f.apply(Operation::Attempt {
            room: "orchard".into(),
            agent: "elm".into(),
            sequence: first.sequence,
            prompt: prompt.clone(),
            target: None,
            run: Some("picking".into()),
            now: 2,
            work: None,
            through: last.sequence,
        });
        assert_eq!(
            f.store
                .agent_inbox_event(last.sequence)
                .unwrap()
                .unwrap()
                .0
                .prompt_id,
            Some(prompt.clone())
        );
        f.apply(Operation::Receipt {
            room: "orchard".into(),
            agent: "elm".into(),
            sequence: first.sequence,
            state: "accepted".into(),
            now: 3,
        });
        f.apply(Operation::Begin {
            room: "orchard".into(),
            agent: "elm".into(),
            owner: "owner".into(),
            prompt: prompt.clone(),
            run: Some("picking".into()),
            now: 4,
        });
        let id = format!("task-terminal-{prompt}");
        let facts = {
            let mut db = f.store.lock_connection("test.peer_batch").unwrap();
            let tx = db.transaction().unwrap();
            peer_notice::facts(&tx, "orchard", "elm", &id, Some("south"))
                .unwrap()
                .unwrap()
        };
        let mut payload = json!({"success":true});
        peer_notice::attach(&facts, transitions::EndHeardBy::Creator, LEAD, &mut payload);
        let finish = record(
            &f.store,
            occurrence(ROOM, LEAD, "north/orchard/elm", &id, "peer_event", payload),
        );
        assert_eq!(front(&f.store), Some(finish), "urgent={urgent}");
    }
}

#[test]
fn the_same_peer_turn_with_background_work_has_one_wake_per_choice() {
    for mode in ["results", "every_turn", "inbox_only"] {
        let f = tests::Fixture::new();
        for (id, waiting) in [
            ("task-terminal-turn-pick", true),
            ("task-terminal-pick", false),
        ] {
            let event = record(
                &f.store,
                occurrence(
                    ROOM,
                    LEAD,
                    "south/orchard/elm",
                    id,
                    "peer_event",
                    json!({"turn":{"agent_id":"elm","turn_ref":"pick"},"success":true,"waiting":waiting,"notify":mode}),
                ),
            );
            let wakes = if waiting {
                mode == "every_turn"
            } else {
                mode == "results"
            };
            assert_eq!(front(&f.store).is_some(), wakes, "{mode}: {id}");
            if wakes {
                handled(&f.store, &event);
            }
        }
        assert_eq!(f.store.agent_inbox(ROOM, LEAD, 0).unwrap().len(), 2);
    }
}

#[test]
fn releasing_an_ordinary_message_for_an_idle_leader_preserves_the_result() {
    for peer in [false, true] {
        let f = tests::Fixture::new();
        start_child(&f);
        let mut note = occurrence(
            ROOM,
            LEAD,
            "elm",
            "status",
            "message",
            json!({"message":"Started picking","sender_room_id":ROOM,"sender_prompt_id":"pick"}),
        );
        let sent = if peer {
            note.source_id = "peer:south:elm".into();
            note.payload["sender_kernel_id"] = "south".into();
            record(&f.store, note)
        } else {
            let Outcome::Event(row) = f.apply(Operation::Send {
                task: "pick".into(),
                prompt: "pick".into(),
                event: note,
            }) else {
                panic!()
            };
            row
        };
        assert!(!sent.urgent);
        f.apply(Operation::ReleaseQueuedMessage {
            room: ROOM.into(),
            agent: LEAD.into(),
            sequence: sent.sequence,
        });
        let started = front(&f.store).unwrap();
        assert_eq!(started.sequence, sent.sequence);
        handled(&f.store, &started);
        let mut f = f;
        let temporary =
            DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
        drop(std::mem::replace(&mut f.store, temporary));
        f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
        let finish = if peer {
            occurrence(
                ROOM,
                LEAD,
                "south/garden/elm",
                "task-terminal-pick",
                "peer_event",
                json!({"success":true,"turn":{"agent_id":"elm","turn_ref":"pick"}}),
            )
        } else {
            end("elm", "pick", json!({"notify":"results"}))
        };
        let row = record(&f.store, finish);
        assert_eq!(front(&f.store), Some(row), "peer={peer}");
    }
}

#[test]
fn explicitly_waiting_on_an_inbox_only_peer_overrides_the_brief() {
    for early in [false, true] {
        let f = tests::Fixture::new();
        f.begin("p");
        let source = "south/orchard/elm";
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "reg".into(),
                task_id: "p".into(),
                source_id: source.into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        });
        let result = Operation::PeerReported {
            room: "room".into(),
            source: source.into(),
            occurrence: "task-terminal-pick".into(),
            success: true,
            public_answer: None,
            notice: Some(peer_notice::PeerNotice {
                prompt: "pick".into(),
                continuing: false,
                replaced: false,
                started_by_creator: false,
                requesters: [("parent".into(), finish_notice::Notify::InboxOnly)].into(),
                creator_overrides: Default::default(),
                notify: None,
            }),
            now: 4,
        };
        let next = || f.store.agent_delivery_front("room", "parent").unwrap();
        if early {
            f.apply(result.clone());
            assert!(next().is_none());
        }
        f.yield_now();
        f.settle("p", true);
        if !early {
            f.apply(result.clone());
        }
        let row = next().expect("explicit cross-Room wait lost");
        assert_eq!(row.kind, "peer_event");
        assert_eq!(row.source_id, source);
        f.apply(result);
        assert_eq!(next(), Some(row));
        assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
    }
}
