// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An agent that got several prompts has waits in earlier prompts' tasks. A newer wait takes over
//! the earlier task's timers and watches; an earlier wait that times out beside a newer task starts
//! no turn; a wait the agent cancels itself leaves no notice behind (row 470).
use super::*;

/// The turn of prompt `prompt` begins as its own task, beside the earlier ones.
fn begin(f: &Fixture, prompt: &str) {
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: Some(format!("run-{prompt}")),
        now: 40,
    });
}

fn yield_in(f: &Fixture, prompt: &str, ids: &[&str], deadline: u64) {
    f.apply(Operation::Yield {
        task: prompt.into(),
        prompt: prompt.into(),
        registrations: ids.iter().map(|id| format!("completion-{id}")).collect(),
        cursor: 0,
        deadline: Some(deadline),
        reason: "wake".into(),
        now: 50,
    });
}

fn settle_in(f: &Fixture, prompt: &str) {
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: if prompt == "p" {
            "run".into()
        } else {
            format!("run-{prompt}")
        },
        has_answer: true,
        cancelled: false,
        now: 60,
    });
}

fn sweep(f: &Fixture, now: u64) {
    f.apply(Operation::Sweep {
        now,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
}

fn task(f: &Fixture, id: &str) -> AgentTaskExecution {
    f.store
        .agent_tasks(Some("room"), Some("agent"))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == id)
        .unwrap()
}

fn waiting(f: &Fixture) -> Vec<String> {
    f.store
        .agent_tasks(Some("room"), Some("agent"))
        .unwrap()
        .into_iter()
        .filter(|t| t.state == ExecutionState::Waiting)
        .map(|t| t.task_id)
        .collect()
}

/// The turns the agent's pending events would start: one per task they name.
fn woken_tasks(f: &Fixture) -> std::collections::BTreeSet<String> {
    f.inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .map(|e| {
            e.payload["task_id"]
                .as_str()
                .map_or_else(|| e.source_id.clone(), str::to_owned)
        })
        .collect()
}

/// C1: a newer wait takes over the earlier task's timer, so one source firing is one task's wake.
#[test]
fn c1_a_newer_wait_takes_over_the_earlier_tasks_timer() {
    let f = Fixture::new();
    f.create("old", "timer", Some(1_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    f.create_in("q", "new", "timer", Some(1_000), None);
    yield_in(&f, "q", &["new"], 10_000_000);
    settle_in(&f, "q");
    assert_eq!(waiting(&f), ["q"], "one wait holds both timers");
    let q = task(&f, "q");
    let held = q.wait.unwrap().registration_ids;
    assert!(held.contains(&"completion-old".to_owned()), "{held:?}");
    assert_eq!(f.wake("old").state, "scheduled", "the timer keeps running");
    f.apply(Operation::FireWakes { now: 2_000 });
    let woken = woken_tasks(&f);
    assert_eq!(woken.len(), 1, "both timers wake one task: {woken:?}");
}

/// C2: an earlier wait that times out beside a newer running task starts no turn.
#[test]
fn c2_an_earlier_wait_that_times_out_beside_a_newer_task_starts_no_turn() {
    let f = Fixture::new();
    f.create("old", "timer", Some(9_000_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    sweep(&f, 10_000_001);
    let timed_out: Vec<_> = f
        .inbox()
        .into_iter()
        .filter(|e| e.kind == "deadline_reached")
        .collect();
    assert!(timed_out.is_empty(), "{timed_out:?}");
}

/// C2b: the same when the newer task already waits (its deadline is later).
#[test]
fn c2b_an_earlier_wait_that_times_out_beside_a_newer_wait_starts_no_turn() {
    let f = Fixture::new();
    f.create("old", "timer", Some(9_000_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    f.create_in("q", "new", "timer", Some(30_000_000), None);
    yield_in(&f, "q", &["new"], 40_000_000);
    settle_in(&f, "q");
    sweep(&f, 10_000_001);
    let timed_out: Vec<_> = f
        .inbox()
        .into_iter()
        .filter(|e| e.kind == "deadline_reached")
        .collect();
    assert!(timed_out.is_empty(), "{timed_out:?}");
}

/// C3: a wait the agent cancels from a later prompt leaves no notice that starts a turn.
#[test]
fn c3_a_wait_the_agent_cancels_itself_starts_no_turn() {
    let f = Fixture::new();
    f.create("old", "timer", Some(9_000_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    f.apply(Operation::CancelWake {
        id: "old".into(),
        task: "q".into(),
        prompt: Some("q".into()),
        pending: false,
    });
    sweep(&f, 70);
    let open: Vec<_> = f
        .inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .collect();
    assert!(open.is_empty(), "{open:?}");
}

fn watch_process(f: &Fixture, prompt: &str, id: &str) {
    f.create_in(prompt, id, "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: id.into(),
        pid: 42,
        now: 20,
    });
}

fn cancel_in(f: &Fixture, prompt: &str, id: &str) {
    f.apply(Operation::CancelWake {
        id: id.into(),
        task: prompt.into(),
        prompt: Some(prompt.into()),
        pending: true,
    });
    assert_eq!(f.wake(id).state, "cancelling");
}

fn exit(f: &Fixture, id: &str) {
    f.apply(Operation::ProcessExited {
        id: id.into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 65,
    });
    assert_eq!(f.wake(id).state, "cancelled");
}

/// Row 1738: the same for watched processes, which end only when they exit: the agent cancels an
/// earlier wait's watches in the call that waits on another one. Their exits start no turn and
/// leave nothing to acknowledge.
#[test]
fn watched_processes_the_agent_cancels_itself_start_no_turn_when_they_exit() {
    let f = Fixture::new();
    watch_process(&f, "p", "one");
    watch_process(&f, "p", "two");
    f.wait_on(&["one", "two"]);
    begin(&f, "q");
    watch_process(&f, "q", "new");
    cancel_in(&f, "q", "one");
    cancel_in(&f, "q", "two");
    yield_in(&f, "q", &["new"], 40_000_000);
    exit(&f, "one");
    settle_in(&f, "q");
    exit(&f, "two");
    assert!(woken_tasks(&f).is_empty(), "{:?}", f.inbox());
    assert!(waiting(&f).contains(&"q".to_owned()));
    // The earlier wait has nothing left: it closes without a turn at its deadline.
    sweep(&f, 10_000_001);
    assert!(woken_tasks(&f).is_empty(), "{:?}", f.inbox());
    assert_eq!(waiting(&f), ["q"]);
}

/// Row 1738: the same when one turn started both watches and waits on the other.
#[test]
fn a_watched_process_cancelled_beside_the_turns_own_wait_starts_no_turn() {
    let f = Fixture::new();
    watch_process(&f, "p", "unneeded");
    watch_process(&f, "p", "needed");
    cancel_in(&f, "p", "unneeded");
    f.wait_on(&["needed"]);
    exit(&f, "unneeded");
    assert!(woken_tasks(&f).is_empty(), "{:?}", f.inbox());
    assert_eq!(waiting(&f), ["p"], "the other watch still holds the wait");
}

/// Row 1738: a turn that cancels a process and then waits for it to be gone still hears its exit.
#[test]
fn a_wait_on_a_process_the_agent_just_cancelled_hears_its_exit() {
    let f = Fixture::new();
    watch_process(&f, "p", "proc");
    cancel_in(&f, "p", "proc");
    f.wait_on(&["proc"]);
    exit(&f, "proc");
    assert_eq!(woken_tasks(&f).len(), 1, "{:?}", f.inbox());
}

/// C6: an earlier task whose wait source ended and was handled, or that a newer task adopted,
/// starts no turn when its deadline passes.
#[test]
fn c6_an_earlier_wait_whose_source_was_handled_starts_no_turn_at_its_deadline() {
    let f = Fixture::new();
    f.create("old", "timer", Some(1_000), None);
    f.wait_on(&["old"]);
    f.apply(Operation::FireWakes { now: 2_000 });
    for e in f.inbox() {
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            handled: true,
            now: 2_500,
            reader: None,
        });
    }
    begin(&f, "q");
    f.create_in("q", "new", "timer", Some(30_000_000), None);
    yield_in(&f, "q", &["new"], 40_000_000);
    settle_in(&f, "q");
    sweep(&f, 10_000_001);
    let timed_out: Vec<_> = f
        .inbox()
        .into_iter()
        .filter(|e| matches!(e.kind.as_str(), "deadline_reached" | "wait_recheck"))
        .collect();
    assert!(timed_out.is_empty(), "{timed_out:?}");
}

/// A source being cancelled stays with its holder: a later wait neither takes it over nor is
/// refused because of it, and the sweep does not stop on it.
#[test]
fn a_cancelling_process_stays_with_its_holder() {
    let f = Fixture::new();
    f.create("proc", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "proc".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["proc"]);
    begin(&f, "q");
    f.apply(Operation::CancelWake {
        id: "proc".into(),
        task: "q".into(),
        prompt: Some("q".into()),
        pending: true,
    });
    assert_eq!(f.wake("proc").state, "cancelling");
    f.create_in("q", "new", "timer", Some(30_000_000), None);
    yield_in(&f, "q", &["new"], 40_000_000);
    settle_in(&f, "q");
    assert!(waiting(&f).contains(&"q".to_owned()));
    // The earlier wait times out beside the newer one: the sweep goes through.
    sweep(&f, 10_000_001);
    assert_eq!(
        task(&f, "q").wait.unwrap().registration_ids,
        ["completion-new"]
    );
}

/// Row 861: naming an earlier waiting task's live timer (alone or alongside a new timer)
/// folds it in just like leaving it unnamed.
#[test]
fn naming_an_earlier_waiting_tasks_timer_folds_it_in() {
    for include_new in [false, true] {
        let f = Fixture::new();
        f.create("old", "timer", Some(1_000), None);
        f.wait_on(&["old"]);
        begin(&f, "q");
        if include_new {
            f.create_in("q", "new", "timer", Some(1_000), None);
            yield_in(&f, "q", &["old", "new"], 10_000_000);
        } else {
            yield_in(&f, "q", &["old"], 10_000_000);
        }
        settle_in(&f, "q");
        assert_eq!(waiting(&f), ["q"], "include_new={include_new}");
        let held = task(&f, "q").wait.unwrap().registration_ids;
        assert!(held.contains(&"completion-old".to_owned()), "{held:?}");
        if include_new {
            assert!(held.contains(&"completion-new".to_owned()), "{held:?}");
        }
        assert_eq!(task(&f, "p").state, ExecutionState::Done);
        assert_eq!(f.wake("old").state, "scheduled");
        f.apply(Operation::FireWakes { now: 2_000 });
        let woken = woken_tasks(&f);
        assert_eq!(woken.len(), 1, "one wake for folded timer: {woken:?}");
    }
}

/// Row 861: naming an earlier waiting task's live process watch folds it in too.
#[test]
fn naming_an_earlier_waiting_tasks_process_watch_folds_it_in() {
    let f = Fixture::new();
    f.create("proc", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "proc".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["proc"]);
    begin(&f, "q");
    yield_in(&f, "q", &["proc"], 10_000_000);
    settle_in(&f, "q");
    assert_eq!(waiting(&f), ["q"]);
    assert_eq!(
        task(&f, "q").wait.unwrap().registration_ids,
        ["completion-proc"]
    );
    assert_eq!(task(&f, "p").state, ExecutionState::Done);
    assert_eq!(f.wake("proc").state, "running");
}

/// Row 861: a refused mixed yield naming a foldable earlier timer and an unknown id
/// rolls back the fold so the earlier task stays Waiting and keeps its registration,
/// while naming the foldable timer in its retry hint.
#[test]
fn refused_mixed_yield_with_foldable_timer_rolls_back_and_hints_retry() {
    let f = Fixture::new();
    f.create("old", "timer", Some(1_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    let err = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "q".into(),
            prompt: "q".into(),
            registrations: vec!["completion-old".into(), "completion-missing".into()],
            cursor: 0,
            deadline: Some(10_000_000),
            reason: "wake".into(),
            now: 50,
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("completion-missing"), "{err}");
    assert!(
        err.contains("Retry with registration_ids [\"completion-old\"]"),
        "{err}"
    );
    assert_eq!(task(&f, "p").state, ExecutionState::Waiting);
    assert_eq!(f.wake("old").task_id, "p");
    assert!(task(&f, "q").wait.is_none());
}

/// Row 861: a non-foldable earlier waiting task (e.g. a cancelling process watch) is still refused.
#[test]
fn naming_a_cancelling_earlier_process_watch_is_still_refused() {
    let f = Fixture::new();
    f.create("proc", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "proc".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["proc"]);
    begin(&f, "q");
    f.apply(Operation::CancelWake {
        id: "proc".into(),
        task: "q".into(),
        prompt: Some("q".into()),
        pending: true,
    });
    let err = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "q".into(),
            prompt: "q".into(),
            registrations: vec!["completion-proc".into()],
            cursor: 0,
            deadline: Some(10_000_000),
            reason: "wake".into(),
            now: 50,
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("earlier turn is still waiting"), "{err}");
    assert_eq!(task(&f, "p").state, ExecutionState::Waiting);
}

/// Row 861 P2: when an earlier foldable watch is provisionally folded before adoption refuses
/// a yield from a turn with no live registrations of its own, the refusal must still tell the
/// agent to finish its turn instead of pointing it at this turn's empty subscriptions.
#[test]
fn refused_yield_after_provisional_fold_keeps_finish_turn_hint() {
    let f = Fixture::new();
    f.create("old", "timer", Some(1_000), None);
    f.wait_on(&["old"]);
    begin(&f, "q");
    let err = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "q".into(),
            prompt: "q".into(),
            registrations: vec!["completion-missing".into()],
            cursor: 0,
            deadline: Some(10_000_000),
            reason: "wake".into(),
            now: 50,
        })
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(
            "If you were only waiting on the earlier watches, finish this turn. They keep their owners."
        ),
        "expected finish-turn fallback hint, got: {err}"
    );
    assert!(
        !err.contains("Use only this turn's live registrations"),
        "provisionally folded watch must not corrupt fallback hint: {err}"
    );
    assert_eq!(task(&f, "p").state, ExecutionState::Waiting);
    assert_eq!(f.wake("old").task_id, "p");
}

fn send_reply_requested(f: &Fixture, prompt: &str, key: &str) {
    let mut message = occurrence(
        "room",
        "peer",
        "agent",
        key,
        "message",
        serde_json::json!({"message": "please check", "sender_room_id": "room"}),
    );
    message.reply_requested = true;
    f.apply(Operation::Send {
        task: prompt.into(),
        prompt: prompt.into(),
        event: message,
    });
}

fn quarantined_task_count(f: &Fixture) -> i64 {
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    db.query_row(
        "SELECT count(*) FROM agent_lifecycle_quarantine WHERE kind='task'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// Row 2986: an expired wait whose task also holds an open `reply` obligation outside the wait's
/// watched registrations closes cleanly as Done without leaving an invalid row that gets
/// quarantined on the next sweep or read.
#[test]
fn row2986_expired_wait_with_open_reply_obligation_closes_without_quarantine() {
    let f = Fixture::new();
    send_reply_requested(&f, "p", "ask-peer");
    watch_process(&f, "p", "proc");
    f.wait_on(&["proc"]);
    f.apply(Operation::ProcessExited {
        id: "proc".into(),
        exit_code: Some(0),
        tail: String::new(),
        now: 65,
    });
    for e in f.inbox() {
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            handled: true,
            now: 70,
            reader: None,
        });
    }

    // First sweep closes the expired wait whose watched process has ended.
    sweep(&f, 10_000_001);
    // Second sweep and task read must see a valid Done row, never a quarantined Blocked row.
    sweep(&f, 10_000_002);

    let done = task(&f, "p");
    assert_eq!(
        done.state,
        ExecutionState::Done,
        "expired wait must end Done, not quarantined/Blocked: {done:?}"
    );
    assert_eq!(done.reason, EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON);
    let reply = done
        .obligations
        .iter()
        .find(|o| o.kind == "reply")
        .expect("reply obligation retained in closed task");
    assert_eq!(reply.status, "cancelled", "{reply:?}");
    assert_eq!(reply.dispatch_state, "cancelled", "{reply:?}");
    assert_eq!(
        quarantined_task_count(&f),
        0,
        "closing an expired wait must never quarantine the task row"
    );
}

/// Row 2986: an earlier waiting task that still holds an open turn-scoped `reply` obligation is
/// NOT stolen by a newer turn (it keeps its wait and open reply); once that obligation is settled
/// (or when only the live watch remains), a newer turn folds/moves the watch to itself, closes the
/// earlier task cleanly as Done via `settled_waits::close`, and leaves zero quarantined rows.
#[test]
fn row2986_adopting_watch_from_waiting_task_with_open_reply_does_not_quarantine() {
    // 1. While `p` holds an active wait plus an open `reply` obligation, `q` cannot steal `proc`.
    let f = Fixture::new();
    send_reply_requested(&f, "p", "ask-peer");
    watch_process(&f, "p", "proc");
    f.wait_on(&["proc"]);

    begin(&f, "q");
    let refused = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "q".into(),
            prompt: "q".into(),
            registrations: vec!["completion-proc".into()],
            cursor: 0,
            deadline: Some(10_000_000),
            reason: "wake".into(),
            now: 50,
        })
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("earlier turn is still waiting"),
        "earlier waiting task with open reply must keep its wait: {refused}"
    );
    assert_eq!(task(&f, "p").state, ExecutionState::Waiting);
    assert_eq!(f.wake("proc").task_id, "p");
    assert_eq!(quarantined_task_count(&f), 0);

    // 2. When an earlier waiting task only holds its live watch (no blocking turn-scoped
    // obligation left), a newer turn moves the watch cleanly to itself and closes `p` as Done.
    let f2 = Fixture::new();
    watch_process(&f2, "p", "proc");
    f2.wait_on(&["proc"]);
    begin(&f2, "q");
    yield_in(&f2, "q", &["proc"], 10_000_000);
    settle_in(&f2, "q");
    sweep(&f2, 5_000_000);

    let earlier = task(&f2, "p");
    assert_eq!(
        earlier.state,
        ExecutionState::Done,
        "folded earlier wait must end Done, not quarantined/Blocked: {earlier:?}"
    );
    assert_eq!(waiting(&f2), ["q"]);
    assert_eq!(f2.wake("proc").task_id, "q");
    assert_eq!(quarantined_task_count(&f2), 0);
}

/// Row 2986: closing an old wait must never close valid work that is still live: a reply still
/// awaited in the wait, a running child (`delegate`), or an open question to the person
/// (`interaction`).
#[test]
fn row2986_closing_an_old_wait_preserves_valid_reply_running_child_and_person_question() {
    // 1. A reply still awaited in the wait keeps the wait open even after a co-watched process ends.
    {
        let f = Fixture::new();
        let mut msg = occurrence(
            "room",
            "peer",
            "agent",
            "ask-peer-awaited",
            "message",
            serde_json::json!({"message": "please answer", "sender_room_id": "room"}),
        );
        msg.reply_requested = true;
        let Outcome::Event(sent) = f.apply(Operation::Send {
            task: "p".into(),
            prompt: "p".into(),
            event: msg,
        }) else {
            panic!("message admitted")
        };
        watch_process(&f, "p", "proc");
        let reply_id = format!("reply-{}", sent.sequence);
        f.wait_on(&["proc", &reply_id]);
        f.apply(Operation::ProcessExited {
            id: "proc".into(),
            exit_code: Some(0),
            tail: String::new(),
            now: 65,
        });
        for e in f.inbox() {
            f.apply(Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: e.sequence,
                handled: true,
                now: 70,
                reader: None,
            });
        }
        // Before deadline, the reply registration is still live so the wait must stay Waiting.
        sweep(&f, 5_000_000);
        let still_waiting = task(&f, "p");
        assert_eq!(still_waiting.state, ExecutionState::Waiting);
        let reply = still_waiting
            .obligations
            .iter()
            .find(|o| o.id == reply_id)
            .expect("reply obligation present");
        assert_eq!(
            reply.status, "open",
            "awaited reply must stay open: {reply:?}"
        );
    }

    // 2. When an expired wait closes, a running child (`delegate`) and a person question card
    // (`interaction`) both outlive the turn and remain open.
    {
        let f = Fixture::new();
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "child-1".into(),
            kind: "delegate".into(),
            resource: Some("child-agent".into()),
            now: 12,
        });
        f.apply(Operation::DispatchReceipt {
            id: "child-1".into(),
            accepted: true,
            resource: Some("child-agent".into()),
        });
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "question-1".into(),
            kind: "interaction".into(),
            resource: Some("card-1".into()),
            now: 13,
        });
        f.apply(Operation::DispatchReceipt {
            id: "question-1".into(),
            accepted: true,
            resource: Some("card-1".into()),
        });
        watch_process(&f, "p", "proc");
        f.wait_on(&["proc"]);
        f.apply(Operation::ProcessExited {
            id: "proc".into(),
            exit_code: Some(0),
            tail: String::new(),
            now: 65,
        });
        for e in f.inbox() {
            f.apply(Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: e.sequence,
                handled: true,
                now: 70,
                reader: None,
            });
        }
        sweep(&f, 10_000_001);
        sweep(&f, 10_000_002);
        let done = task(&f, "p");
        assert_eq!(done.state, ExecutionState::Done, "{done:?}");
        let child = done
            .obligations
            .iter()
            .find(|o| o.id == "child-1")
            .expect("delegate obligation preserved");
        assert_eq!(
            child.status, "open",
            "running child must stay open: {child:?}"
        );
        let question = done
            .obligations
            .iter()
            .find(|o| o.id == "question-1")
            .expect("person card obligation preserved");
        assert_eq!(
            question.status, "open",
            "open person question must stay open: {question:?}"
        );
        assert_eq!(quarantined_task_count(&f), 0);
    }
}

/// Row 2986: an agent already blocked by the old quarantined expired-wait row (such as a previously
/// blocked worker) comes free automatically on the next kernel start without manual database surgery,
/// while genuinely corrupt quarantined rows stay quarantined.
#[test]
fn row2986_quarantined_expired_wait_recovers_automatically_on_next_kernel_start() {
    let mut f = Fixture::new();
    send_reply_requested(&f, "p", "ask-peer");
    let mut damaged_done = task(&f, "p");
    damaged_done.state = ExecutionState::Done;
    damaged_done.wait = None;
    damaged_done.reason = EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON.into();
    let old_done_json = serde_json::to_string(&damaged_done).unwrap();

    // Seed the exact post-quarantine DB state from an older kernel release:
    // 1. `p` has its original invalid Done payload in `agent_lifecycle_quarantine` and the
    //    `quarantine::task` Blocked placeholder in `agent_tasks`.
    // 2. `corrupt` has genuinely unreadable JSON in both tables and must stay quarantined.
    {
        let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
        let placeholder = quarantine::task("p".into(), "room".into(), "agent".into(), "p".into());
        db.execute(
            "INSERT INTO agent_lifecycle_quarantine(kind,id,payload,at_ms) VALUES('task','p',?1,100)",
            [&old_done_json],
        )
        .unwrap();
        db.execute(
            "UPDATE agent_tasks SET payload=?2 WHERE task_id=?1",
            rusqlite::params!["p", serde_json::to_string(&placeholder).unwrap()],
        )
        .unwrap();
        let corrupt_placeholder = quarantine::task(
            "corrupt".into(),
            "room".into(),
            "agent".into(),
            "corrupt".into(),
        );
        db.execute(
            "INSERT INTO agent_lifecycle_quarantine(kind,id,payload,at_ms) VALUES('task','corrupt','{not-json',100)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES('corrupt','room','agent','corrupt',?1)",
            [serde_json::to_string(&corrupt_placeholder).unwrap()],
        )
        .unwrap();
    }

    // Reopen the store as the next kernel start does (releasing the prior owner lock first).
    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
    let tasks = f.store.agent_tasks(Some("room"), Some("agent")).unwrap();
    let recovered = tasks.iter().find(|t| t.task_id == "p").unwrap();
    assert_eq!(
        recovered.state,
        ExecutionState::Done,
        "previously quarantined expired wait must come free automatically on restart: {recovered:?}"
    );
    assert_eq!(
        recovered.reason,
        EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON
    );
    let reply = recovered
        .obligations
        .iter()
        .find(|o| o.kind == "reply")
        .expect("reply obligation kept in history");
    assert_eq!(reply.status, "cancelled", "{reply:?}");
    assert_eq!(reply.dispatch_state, "cancelled", "{reply:?}");

    let corrupt = tasks.iter().find(|t| t.task_id == "corrupt").unwrap();
    assert_eq!(
        corrupt.state,
        ExecutionState::Blocked,
        "genuinely corrupt quarantined row must remain Blocked"
    );

    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    let remaining_p: i64 = db
        .query_row(
            "SELECT count(*) FROM agent_lifecycle_quarantine WHERE kind='task' AND id='p'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let remaining_corrupt: i64 = db
        .query_row(
            "SELECT count(*) FROM agent_lifecycle_quarantine WHERE kind='task' AND id='corrupt'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining_p, 0, "recovered task removed from quarantine");
    assert_eq!(
        remaining_corrupt, 1,
        "genuinely corrupt row stays quarantined"
    );
}
