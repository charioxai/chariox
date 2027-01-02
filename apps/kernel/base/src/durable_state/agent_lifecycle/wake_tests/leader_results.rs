// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A result belongs to the task that was assigned, even across a change of turn.
use super::*;
use serde_json::json;

fn reopen(f: &mut Fixture) {
    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
}

fn brief(f: &Fixture, peer: bool, target: &str, id: &str, mode: &str) {
    let mut event = occurrence(
        "room",
        "agent",
        if peer { "peer:north:lead" } else { "lead" },
        id,
        "message",
        json!({"message":"Pick apples","sender_room_id":"garden","sender_agent_id":"lead","notify":mode}),
    );
    if peer {
        event.payload["sender_kernel_id"] = "north".into();
    }
    event.urgent = true;
    let Outcome::Event(row) = f.apply(Operation::Occur(event)) else {
        panic!()
    };
    deliver(f, &row, &row.transport_prompt_id(false), Some(target));
    // The automatic delivery path has no explicit inbox reader.
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "agent".into(),
        sequences: vec![row.sequence],
        reader: None,
    });
}

fn deliver(f: &Fixture, row: &InboxEvent, prompt: &str, target: Option<&str>) {
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: row.sequence,
        prompt: prompt.into(),
        target: target.map(str::to_owned),
        run: Some("run".into()),
        now: 1100,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: row.sequence,
        state: "accepted".into(),
        now: 1101,
    });
}

fn wake(f: &Fixture, now: u64, prompt: &str) {
    f.apply(Operation::FireWakes { now });
    let row = f
        .store
        .agent_delivery_front("room", "agent")
        .unwrap()
        .unwrap();
    assert_eq!(row.kind, "source_completed");
    deliver(f, &row, prompt, None);
    f.apply(Operation::Begin {
        room: "room".into(),
        agent: "agent".into(),
        owner: "owner".into(),
        prompt: prompt.into(),
        run: Some("run".into()),
        now: now + 150,
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: row.sequence,
        handled: true,
        now: now + 200,
        reader: None,
    });
}

fn wait(f: &Fixture, task: &str, prompt: &str, id: &str) {
    f.apply(Operation::Yield {
        task: task.into(),
        prompt: prompt.into(),
        registrations: vec![format!("completion-{id}")],
        cursor: 0,
        deadline: Some(100_000),
        reason: "finish picking".into(),
        now: 1300,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 1400,
    });
}

#[derive(Clone, Copy, Debug)]
enum Assignment {
    OwnWait,
    TakenOver,
    Follower,
    Steered,
    Queued,
}

fn prepare(f: &Fixture, assignment: Assignment, peer: bool) -> &'static str {
    use Assignment::*;
    if matches!(assignment, Queued) {
        f.apply(Operation::BeginAssigned {
            room: "room".into(),
            agent: "agent".into(),
            owner: "owner".into(),
            prompt: "queued".into(),
            run: None,
            now: 2,
            notify: finish_notice::Notify::Results,
        });
        return "queued";
    }
    if matches!(assignment, OwnWait | TakenOver) {
        brief(f, peer, "p", "leader", "results");
    }
    f.create("old", "timer", Some(2000), None);
    if matches!(assignment, Steered) {
        f.create("first", "timer", Some(1000), None);
        f.wait_on(&["first", "old"]);
        wake(f, 1000, "w1");
        brief(f, peer, "w1", "later", "results");
        wait(f, "p", "w1", "old");
    } else {
        f.wait_on(&["old"]);
    }
    let task = if matches!(assignment, TakenOver) {
        f.apply(Operation::Begin {
            room: "room".into(),
            agent: "agent".into(),
            owner: "owner".into(),
            prompt: "other".into(),
            run: Some("run".into()),
            now: 1200,
        });
        wait(f, "other", "other", "old");
        assert_eq!(
            f.store.agent_wait_takeover("p").unwrap().unwrap().task_id,
            "other"
        );
        "other"
    } else {
        "p"
    };
    wake(f, 2000, "w2");
    task
}

#[derive(Clone, Copy, Debug)]
enum End {
    Result,
    Progress,
    Failure,
    Question,
    Limit,
    Stall,
}

fn check(assignment: Assignment, outcome: End, peer: bool, restart: bool, expected: bool) {
    use End::*;
    let mut f = Fixture::new();
    let task = prepare(&f, assignment, peer);
    if restart {
        reopen(&mut f);
    }
    let child = f
        .store
        .agent_tasks(Some("room"), Some("agent"))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == task)
        .unwrap();
    let earlier = f.store.agent_tasks_ended_in(&child).unwrap();
    if matches!(assignment, Assignment::TakenOver) {
        assert_eq!(earlier, ["p"]);
    }
    let id = format!("task-terminal-{task}");
    let mut payload = json!({"success":!matches!(outcome,Failure|Limit),"child_task_id":task,
        "child_room_id":"room","child_agent_id":"agent","ends_earlier_tasks":earlier});
    if matches!(outcome, Progress) {
        payload["background_work_still_running"] = json!(["one more basket"]);
    }
    if matches!(outcome, Limit) {
        payload["deadline_reached"] = true.into();
    }
    let kind = match outcome {
        Question => {
            payload["needs_answer"] = true.into();
            "child_decision"
        }
        Stall => "child_blocked",
        _ if peer || matches!(assignment, Assignment::Follower) => {
            let mut db = f.store.lock_connection("test.leader_results").unwrap();
            let tx = db.transaction().unwrap();
            let facts = peer_notice::facts(&tx, "room", "agent", &id, Some("north"))
                .unwrap()
                .unwrap();
            let listener = if matches!(assignment, Assignment::Follower) {
                transitions::EndHeardBy::Follower
            } else {
                transitions::EndHeardBy::Creator
            };
            peer_notice::attach(&facts, listener, "lead", &mut payload);
            "peer_event"
        }
        _ => {
            if let Some(mode) = child.notify {
                payload["notify"] = json!(mode);
            }
            "child_finished"
        }
    };
    let source = if kind == "peer_event" {
        "south/room/agent"
    } else {
        "agent"
    };
    let mut event = occurrence("garden", "lead", source, &id, kind, payload);
    event.urgent = matches!(outcome, Question);
    let Outcome::Event(row) = f.apply(Operation::Occur(event.clone())) else {
        panic!()
    };
    f.apply(Operation::Occur(event));
    if restart {
        reopen(&mut f);
    }
    let front = f.store.agent_delivery_front("garden", "lead").unwrap();
    assert_eq!(
        front.map(|e| e.sequence),
        expected.then_some(row.sequence),
        "{assignment:?} {outcome:?}, peer={peer}, restart={restart}"
    );
    assert_eq!(f.store.agent_inbox("garden", "lead", 0).unwrap().len(), 1);
}

#[test]
fn the_result_of_a_taken_over_wait_reaches_the_original_leader() {
    check(Assignment::TakenOver, End::Result, false, false, true);
}

#[test]
fn a_steer_into_a_wake_still_counts_after_another_yield() {
    check(Assignment::Steered, End::Result, false, false, true);
}

#[test]
fn peer_facts_keep_the_owner_of_a_taken_over_wait() {
    check(Assignment::TakenOver, End::Result, true, true, true);
}

#[test]
fn peer_facts_keep_a_steer_across_another_yield() {
    check(Assignment::Steered, End::Result, true, true, true);
}

#[test]
fn results_before_and_after_restart() {
    use Assignment::*;
    use End::*;
    // The default choice wakes for each outcome except unfinished progress.
    let outcomes = [Result, Progress, Failure, Question, Limit, Stall];
    let table = [
        (OwnWait, [true, false, true, true, true, true]),
        (TakenOver, [true, false, true, true, true, true]),
        (Follower, [true, false, true, true, true, true]),
        (Steered, [true, false, true, true, true, true]),
        (Queued, [true, false, true, true, true, true]),
    ];
    for (assignment, row) in table {
        for (outcome, expected) in outcomes.into_iter().zip(row) {
            for restart in [false, true] {
                check(assignment, outcome, false, restart, expected);
                if !matches!(assignment, Follower) && !matches!(outcome, Question | Stall) {
                    check(assignment, outcome, true, restart, expected);
                }
            }
        }
    }
}

#[test]
fn later_explicit_results_supersede_inbox_only() {
    let f = Fixture::new();
    brief(&f, false, "p", "first", "inbox_only");
    brief(&f, false, "p", "second", "results");
    let e = occurrence(
        "garden",
        "lead",
        "agent",
        "task-terminal-p",
        "child_finished",
        json!({"child_room_id":"room","child_task_id":"p","success":true}),
    );
    f.apply(Operation::Occur(e));
    assert!(f
        .store
        .agent_delivery_front("garden", "lead")
        .unwrap()
        .is_some());
}

#[test]
fn an_inherited_inbox_only_brief_cannot_silence_a_separate_requested_result() {
    let mut f = Fixture::new();
    brief(&f, true, "p", "quiet", "inbox_only");
    f.create("old", "timer", Some(2000), None);
    f.wait_on(&["old"]);
    f.apply(Operation::BeginAssigned {
        room: "room".into(),
        agent: "agent".into(),
        owner: "owner".into(),
        prompt: "other".into(),
        run: Some("run".into()),
        now: 1200,
        notify: finish_notice::Notify::Results,
    });
    wait(&f, "other", "other", "old");
    reopen(&mut f);
    wake(&f, 2000, "w2");
    let id = "task-terminal-other";
    let facts = {
        let mut db = f.store.lock_connection("test.mixed_takeover").unwrap();
        let tx = db.transaction().unwrap();
        peer_notice::facts(&tx, "room", "agent", id, Some("north"))
            .unwrap()
            .unwrap()
    };
    let facts: peer_notice::PeerNotice =
        serde_json::from_value(serde_json::to_value(facts).unwrap()).unwrap();
    assert_eq!(facts.notify, Some(finish_notice::Notify::Results));
    let mut follower = json!({"success":true});
    peer_notice::attach(
        &facts,
        transitions::EndHeardBy::Follower,
        "lead",
        &mut follower,
    );
    assert_eq!(follower["notify"], "inbox_only");
    let mut payload = json!({"success":true});
    peer_notice::attach(
        &facts,
        transitions::EndHeardBy::Creator,
        "lead",
        &mut payload,
    );
    assert_eq!(payload["notify"], "results");
    let entry = occurrence(
        "garden",
        "lead",
        "south/room/agent",
        id,
        "peer_event",
        payload,
    );
    f.apply(Operation::Occur(entry));
    assert!(f
        .store
        .agent_delivery_front("garden", "lead")
        .unwrap()
        .is_some());
}

#[test]
fn explicitly_waiting_on_an_inbox_only_peer_in_another_room_survives_restart() {
    for waiting in [false, true] {
        let mut f = Fixture::new();
        brief(&f, false, "p", "pick", "inbox_only");
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "garden".into(),
            agent: "lead".into(),
            prompt: "plan".into(),
            run: Some("planning".into()),
            now: 1102,
        });
        f.apply(Operation::Subscribe {
            task: "plan".into(),
            prompt: "plan".into(),
            registration: Registration {
                id: "follow".into(),
                task_id: "plan".into(),
                source_id: "agent".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: true,
            },
        });
        if waiting {
            f.apply(Operation::Yield {
                task: "plan".into(),
                prompt: "plan".into(),
                registrations: vec!["follow".into()],
                cursor: 0,
                deadline: Some(60_000),
                reason: "waiting for apples".into(),
                now: 1103,
            });
            f.apply(Operation::Settle {
                room: "garden".into(),
                agent: "lead".into(),
                prompt: "plan".into(),
                run: "planning".into(),
                has_answer: true,
                cancelled: false,
                now: 1104,
            });
        }
        reopen(&mut f);
        f.apply(Operation::SourceOutcome {
            room: "room".into(),
            source: "agent".into(),
            occurrence: "task-terminal-p".into(),
            success: true,
            public_answer: None,
            now: 1105,
        });
        let rows = f.store.agent_inbox("garden", "lead", 0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].payload["notify"], "inbox_only");
        let front = f.store.agent_delivery_front("garden", "lead").unwrap();
        assert_eq!(front.as_ref(), waiting.then_some(&rows[0]));
    }
}
