//! An orchestrator can give a long-running child an explicit long wait. A deadline that
//! finds the child still running keeps the running child wait.
use super::tests::Fixture;
use super::*;

const OLD_DEADLINE_MS: u64 = 20 * 60_000;

fn sweep(f: &Fixture, now: u64) {
    f.apply(Operation::Sweep {
        now,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
}

fn wait_on_child(f: &Fixture, deadline: Option<u64>) {
    f.begin("p");
    f.register();
    f.subscribe();
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg".into()],
        cursor: 0,
        deadline,
        reason: "child result".into(),
        now: 2,
    });
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);
}

#[test]
fn an_explicit_long_wait_gets_no_early_timed_wake_while_the_child_runs() {
    let f = Fixture::new();
    wait_on_child(&f, Some(6 * 60 * 60_000));
    for round in 1..=4 {
        sweep(&f, 3 * OLD_DEADLINE_MS * round);
    }
    assert!(
        f.store.agent_inbox("room", "parent", 0).unwrap().is_empty(),
        "no timer wakes the parent"
    );
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Waiting);
}

#[test]
fn a_deadline_that_finds_the_child_running_keeps_work_live() {
    let f = Fixture::new();
    wait_on_child(&f, Some(OLD_DEADLINE_MS));
    sweep(&f, OLD_DEADLINE_MS + 1);
    let wake = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "deadline_reached")
        .expect("the deadline wakes the parent");
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: wake.sequence,
        prompt: "wake".into(),
        target: None,
        run: Some("run".into()),
        now: OLD_DEADLINE_MS + 2,
        work: None,
        through: 0,
    });
    assert_eq!(f.task().state, ExecutionState::Working);
    assert_eq!(f.task().wait.unwrap().registration_ids, vec!["reg"]);
}

#[test]
fn repeated_deadline_wakes_on_a_running_child_keep_the_orchestrator_live() {
    let f = Fixture::new();
    wait_on_child(&f, Some(OLD_DEADLINE_MS));
    for n in 1..=4u64 {
        let Outcome::Event(event) = f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "parent-task",
            &format!("deadline-{n}"),
            "deadline_reached",
            serde_json::json!({"task_id":"p"}),
        ))) else {
            panic!("event")
        };
        let prompt = format!("wake-{n}");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
            prompt: prompt.clone(),
            target: None,
            run: None,
            now: 10 + n,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
            state: "accepted".into(),
            now: 10 + n,
        });
        f.begin(&prompt);
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: prompt.clone(),
            registrations: vec!["reg".into()],
            cursor: event.sequence,
            deadline: Some(OLD_DEADLINE_MS * (n + 1)),
            reason: "the child is still running".into(),
            now: 20 + n,
        });
        f.settle(&prompt, true);
        let task = f.task();
        assert_eq!(task.state, ExecutionState::Waiting, "wake {n}: {task:?}");
    }
}

fn child_finishes(f: &Fixture) -> u64 {
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "child-result".into(),
        success: true,
        public_answer: Some(serde_json::json!({"text":"finished"})),
        now: 4,
    });
    f.store.agent_inbox("room", "parent", 0).unwrap()[0].sequence
}

fn handle(f: &Fixture, sequence: u64, handled: bool) {
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "parent".into(),
        sequence,
        handled,
        now: 5,
        reader: None,
    });
}

#[test]
fn kfinish_handling_the_last_outcome_ends_the_earlier_wait() {
    for deadline in [None, Some(60_000)] {
        let f = Fixture::new();
        wait_on_child(&f, deadline);
        let sequence = child_finishes(&f);
        // An unrelated event turn handles the original task's final receipt.
        f.begin("event-turn");
        handle(&f, sequence, true);
        f.settle("event-turn", true);
        let finished = f.store.agent_task("p").unwrap().unwrap();
        assert_eq!(finished.state, ExecutionState::Done, "{finished:?}");
        assert!(finished.wait.is_none());
        assert!(!finished.reason.is_empty(), "record why the old wait ended");
        let revision = finished.revision;
        sweep(&f, OLD_DEADLINE_MS * 4);
        assert_eq!(f.store.agent_task("p").unwrap().unwrap().revision, revision);
        assert!(
            f.store
                .agent_inbox("room", "parent", sequence)
                .unwrap()
                .is_empty(),
            "a settled task has no deadline or recheck wake"
        );
        let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
        assert_eq!(reopened.agent_task("p").unwrap().unwrap(), finished);
    }
}

#[test]
fn kfinish_a_receipt_ack_without_handling_keeps_the_wait_unfinished() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    let sequence = child_finishes(&f);
    handle(&f, sequence, false);
    sweep(&f, 6);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(f.task().obligations[0].status, "settling");
    handle(&f, sequence, true);
    assert_eq!(f.task().state, ExecutionState::Done);
}

#[test]
fn kfinish_sweep_ends_a_wait_whose_last_spawn_was_cancelled() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    f.apply(Operation::ReleaseSpawn {
        room: "room".into(),
        source: "child".into(),
    });
    let event = f.store.agent_inbox("room", "parent", 0).unwrap().remove(0);
    handle(&f, event.sequence, true);
    sweep(&f, 60_001);
    let finished = f.task();
    assert_eq!(finished.state, ExecutionState::Done, "{finished:?}");
    assert_eq!(finished.obligations[0].status, "cancelled");
    assert!(finished.wait.is_none());
    assert!(f
        .store
        .agent_inbox("room", "parent", event.sequence)
        .unwrap()
        .is_empty());
}

#[test]
fn kfinish_cancelling_the_last_spawn_still_requires_handling_its_loss() {
    let f = Fixture::new();
    wait_on_child(&f, None);
    f.apply(Operation::ReleaseSpawn {
        room: "room".into(),
        source: "child".into(),
    });
    sweep(&f, 6);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    let event = f.store.agent_inbox("room", "parent", 0).unwrap().remove(0);
    handle(&f, event.sequence, true);
    assert_eq!(f.task().state, ExecutionState::Done);
}

fn orphaned_registration_wait(deadline: Option<u64>) -> Fixture {
    let f = Fixture::new();
    wait_on_child(&f, deadline);
    let receipt = child_finishes(&f);
    f.begin("event-turn");
    // Model storage loss after the receipt retired the registration, but before
    // the parent turn ended and could settle the original task.
    let bridge = Connection::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        bridge
            .execute(
                "DELETE FROM agent_registrations WHERE id=?1 AND task_id=?2",
                params!["reg", "p"]
            )
            .unwrap(),
        1
    );
    handle(&f, receipt, true);
    f.settle("event-turn", true);
    assert!(f
        .task()
        .obligations
        .iter()
        .all(|o| !o.requires_resolution()));
    f
}

#[test]
fn orphaned_wait_settles_after_parent_turn_or_deadline() {
    eprintln!("case orphaned_wait_settlement_after_parent_turn");
    {
        let f = orphaned_registration_wait(None);
        sweep(&f, 60_001);
        assert_eq!(f.task().state, ExecutionState::Done);
    }
    eprintln!("case orphaned_wait_settlement_after_deadline");
    {
        let f = orphaned_registration_wait(Some(60_000));
        sweep(&f, 60_001);
        assert_eq!(f.task().state, ExecutionState::Done);
    }
}

#[test]
fn orphaned_wait_settlement_with_retired_registration_and_busy_sibling() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    let receipt = child_finishes(&f);
    f.begin("event-turn");
    handle(&f, receipt, true);
    f.begin("unrelated-turn");
    f.settle("event-turn", true);
    let regs = f.store.agent_registrations("p").unwrap();
    assert_eq!(regs.len(), 1);
    assert!(!regs[0].live);
    assert!(f
        .task()
        .obligations
        .iter()
        .all(|o| !o.requires_resolution()));
    sweep(&f, 60_001);
    assert_eq!(f.task().state, ExecutionState::Done);
}

/// Another task of the same agent, waiting for `source` with `deadline` left.
fn waits_on_other_work(f: &Fixture, prompt: &str, source: &str, deadline: u64) {
    f.begin(prompt);
    starts_and_waits(f, prompt, prompt, source, deadline);
    f.settle(prompt, true);
    assert_eq!(state(f, prompt), ExecutionState::Waiting);
}

/// The turn `prompt` starts `source` for `task` and waits for it.
fn starts_and_waits(f: &Fixture, task: &str, prompt: &str, source: &str, deadline: u64) {
    starts(f, task, prompt, source);
    f.apply(Operation::Yield {
        task: task.into(),
        prompt: prompt.into(),
        registrations: vec![format!("reg-{source}")],
        cursor: 0,
        deadline: Some(deadline),
        reason: "other work".into(),
        now: 2,
    });
}

/// The turn `prompt` starts `source` for `task`.
fn starts(f: &Fixture, task: &str, prompt: &str, source: &str) {
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: prompt.into(),
        run: Some("run".into()),
        id: format!("obligation-{source}"),
        kind: "delegate".into(),
        resource: Some(source.into()),
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: task.into(),
        prompt: prompt.into(),
        registration: Registration {
            id: format!("reg-{source}"),
            task_id: task.into(),
            source_id: source.into(),
            obligation_id: Some(format!("obligation-{source}")),
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
}

fn state(f: &Fixture, task: &str) -> ExecutionState {
    f.store.agent_task(task).unwrap().unwrap().state
}

/// Row 1854: a wait whose result was handled ends with the turn that handled it. The agent's
/// other open work, begun before or by that turn, is its own task and does not hold it until the
/// wait's time limit.
#[test]
fn row1854_a_resolved_wait_ends_with_the_turn_that_handled_it() {
    for handled_by_a_turn_that_waits in [false, true] {
        let f = Fixture::new();
        wait_on_child(&f, Some(super::DEFAULT_WAIT_TIMEOUT_MS));
        waits_on_other_work(&f, "other", "build", 10 * super::DEFAULT_WAIT_TIMEOUT_MS);
        let receipt = child_finishes(&f);
        f.begin("event-turn");
        handle(&f, receipt, true);
        sweep(&f, 6);
        assert_eq!(
            state(&f, "p"),
            ExecutionState::Waiting,
            "the result is still being handled"
        );
        if handled_by_a_turn_that_waits {
            starts_and_waits(
                &f,
                "event-turn",
                "event-turn",
                "next-build",
                10 * super::DEFAULT_WAIT_TIMEOUT_MS,
            );
        }
        f.settle("event-turn", true);
        assert_eq!(
            state(&f, "p"),
            ExecutionState::Done,
            "unrelated work holds the finished wait (handler waits: {handled_by_a_turn_that_waits})"
        );
        assert_eq!(state(&f, "other"), ExecutionState::Waiting);
        if handled_by_a_turn_that_waits {
            assert_eq!(state(&f, "event-turn"), ExecutionState::Waiting);
        }
    }
}

/// Row 1854: the turn that handles a result may run past the wait's time limit. The work is not
/// finished before that turn is.
#[test]
fn row1854_a_result_still_being_handled_keeps_the_wait_open_past_its_time_limit() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    let receipt = child_finishes(&f);
    f.begin("event-turn");
    handled_by(&f, receipt, "event-turn");
    sweep(&f, 60_001);
    assert_eq!(state(&f, "p"), ExecutionState::Waiting);
    f.settle("event-turn", true);
    assert_eq!(state(&f, "p"), ExecutionState::Done);
}

/// Row 1854: a second thing the same task waits for is not other work: the task stays open until
/// that ended and was handled too.
#[test]
fn row1854_a_task_that_waits_for_a_second_thing_is_not_finished() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    starts(&f, "p", "p", "second");
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg".into(), "reg-second".into()],
        cursor: 0,
        deadline: Some(super::DEFAULT_WAIT_TIMEOUT_MS),
        reason: "both results".into(),
        now: 2,
    });
    f.settle("p", true);
    let first = child_finishes(&f);
    f.begin("first-turn");
    handle(&f, first, true);
    f.settle("first-turn", true);
    sweep(&f, 6);
    assert_eq!(
        state(&f, "p"),
        ExecutionState::Waiting,
        "the second result is still out"
    );
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "second".into(),
        occurrence: "second-result".into(),
        success: true,
        public_answer: None,
        now: 7,
    });
    // The regular check may have asked the agent to look at its wait again in between.
    let second = f
        .store
        .agent_inbox("room", "parent", first)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == "second")
        .unwrap()
        .sequence;
    f.begin("second-turn");
    handle(&f, second, true);
    assert_eq!(state(&f, "p"), ExecutionState::Waiting);
    f.settle("second-turn", true);
    assert_eq!(state(&f, "p"), ExecutionState::Done);
}

/// The turn `turn` was woken with `receipt` and handles it. A finish names the child, not the task
/// that waits for it, so that turn is a task of its own: written directly, as this fixture's
/// outcome names the waiting task.
fn handled_by(f: &Fixture, receipt: u64, turn: &str) {
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.state','accepted','$.prompt_id',?2) \
             WHERE sequence=?1",
            params![receipt as i64, turn],
        )
        .unwrap(),
        1
    );
    drop(db);
    handle(f, receipt, true);
}

/// Row 1854: a turn that is corrected once is not over: the wait whose result it handled stays
/// open for the correction, ends with it and takes its answer.
#[test]
fn row1854_a_corrected_turn_keeps_the_wait_it_handled_open() {
    let f = Fixture::new();
    wait_on_child(&f, Some(super::DEFAULT_WAIT_TIMEOUT_MS));
    let receipt = child_finishes(&f);
    f.begin("event-turn");
    handled_by(&f, receipt, "event-turn");
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: "event-turn".into(),
        run: Some("run".into()),
        id: "owed".into(),
        kind: "message".into(),
        resource: Some("peer".into()),
        now: 5,
    });
    let Outcome::Settled { task, correction } = f.settle("event-turn", true) else {
        panic!("settled")
    };
    assert!(correction);
    sweep(&f, 6);
    assert_eq!(
        state(&f, "p"),
        ExecutionState::Waiting,
        "the correction still handles the result"
    );
    // A turn that was already queued runs and ends before the correction does.
    f.begin("queued-turn");
    f.settle("queued-turn", true);
    assert_eq!(state(&f, "queued-turn"), ExecutionState::Done);
    assert_eq!(
        state(&f, "p"),
        ExecutionState::Waiting,
        "another turn's end does not end what the correction still handles"
    );
    let correction = task.pending_prompt_id.unwrap();
    f.begin(&correction);
    f.settle(&correction, true);
    let finished = f.store.agent_task("p").unwrap().unwrap();
    assert_eq!(finished.state, ExecutionState::Done);
    assert_eq!(
        f.store.agent_task_outcome_turn(&finished).unwrap(),
        Some(correction),
        "the wait takes the corrected answer"
    );
}

/// Row 1854: a turn that handled the result and ends on a question of its own is over.
#[test]
fn row1854_a_turn_that_ends_on_its_question_ends_the_wait_it_handled() {
    let f = Fixture::new();
    wait_on_child(&f, Some(super::DEFAULT_WAIT_TIMEOUT_MS));
    let receipt = child_finishes(&f);
    f.begin("event-turn");
    handled_by(&f, receipt, "event-turn");
    f.apply(Operation::ArmWake {
        task: "event-turn".into(),
        prompt: "event-turn".into(),
        wake: Box::new(AgentWake {
            id: "question".into(),
            task_id: "event-turn".into(),
            room_id: "room".into(),
            agent_id: "parent".into(),
            registration_id: "completion-question".into(),
            kind: "interaction".into(),
            label: "Which one?".into(),
            state: "starting".into(),
            created_at_ms: 5,
            verified_at_ms: Some(5),
            next_due_ms: Some(super::DEFAULT_WAIT_TIMEOUT_MS),
            interval_ms: None,
            command: vec![],
            match_text: None,
            matched_at_ms: None,
            pid: None,
            exit_code: None,
            summary: String::new(),
            detail: serde_json::Value::Null,
            fire_count: 0,
            missed_fires: 0,
            last_fired_at_ms: None,
            last_sequence: None,
            last_delivery: None,
            last_delivered_at_ms: None,
            last_acknowledged_at_ms: None,
            alerted_sequence: None,
            for_a_guest: false,
        }),
    });
    f.settle("event-turn", true);
    assert_eq!(state(&f, "event-turn"), ExecutionState::Waiting);
    let finished = f.store.agent_task("p").unwrap().unwrap();
    assert_eq!(finished.state, ExecutionState::Done);
    assert_eq!(
        f.store.agent_task_outcome_turn(&finished).unwrap(),
        Some("event-turn".into())
    );
}

fn starts_goal(f: &Fixture, prompt: &str) {
    f.begin(prompt);
    f.apply(Operation::StartGoal {
        task: prompt.into(),
        owner: "owner".into(),
        objective: "Implement and verify real work".into(),
        minutes: 60,
        now: 1,
    });
}

/// Row 1854: the task of a turn can go on after that turn ended: a goal gets its next prompt, a
/// background command keeps running. The wait whose result the turn handled ends with the turn.
#[test]
fn row1854_a_turn_whose_task_goes_on_ends_the_wait_it_handled() {
    for goal in [true, false] {
        let f = Fixture::new();
        wait_on_child(&f, Some(super::DEFAULT_WAIT_TIMEOUT_MS));
        let receipt = child_finishes(&f);
        if goal {
            starts_goal(&f, "long");
        } else {
            f.begin("long");
        }
        handled_by(&f, receipt, "long");
        sweep(&f, super::DEFAULT_WAIT_TIMEOUT_MS + 1);
        assert_eq!(state(&f, "p"), ExecutionState::Waiting, "goal: {goal}");
        if goal {
            f.settle("long", true);
        } else {
            f.apply(Operation::EndHeldTurn {
                task: "long".into(),
                prompt: "long".into(),
            });
        }
        assert_eq!(state(&f, "long"), ExecutionState::Working, "goal: {goal}");
        let finished = f.store.agent_task("p").unwrap().unwrap();
        assert_eq!(finished.state, ExecutionState::Done, "goal: {goal}");
        assert_eq!(
            f.store.agent_task_outcome_turn(&finished).unwrap(),
            Some("long".into())
        );
    }
}

/// Row 1854: a task that stays Working without having handled the result holds the wait no longer
/// than the wait's time limit, as before.
#[test]
fn row1854_other_working_tasks_hold_a_handled_wait_only_up_to_its_time_limit() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    let receipt = child_finishes(&f);
    starts_goal(&f, "goal");
    handle(&f, receipt, true);
    sweep(&f, 59_999);
    assert_eq!(state(&f, "p"), ExecutionState::Waiting);
    sweep(&f, 60_001);
    assert_eq!(state(&f, "goal"), ExecutionState::Working);
    assert_eq!(state(&f, "p"), ExecutionState::Done);
}

/// Row 1854: a result steered into a turn is handled only after that turn ended, while its
/// background command still runs. The ended turn does not hold the wait: the turn that is running
/// does, and only up to the time limit.
#[test]
fn row1854_a_result_handled_after_its_turn_ended_is_not_held_by_that_turns_command() {
    for late_receipt in [false, true] {
        for turn_ends in [true, false] {
            let case = format!("late receipt: {late_receipt}, turn ends: {turn_ends}");
            let f = Fixture::new();
            wait_on_child(&f, Some(60_000));
            f.apply(Operation::SourceOutcome {
                room: "room".into(),
                source: "child".into(),
                occurrence: "child-result".into(),
                success: late_receipt,
                public_answer: None,
                now: 4,
            });
            let result = f.store.agent_inbox("room", "parent", 0).unwrap()[0].sequence;
            f.begin("server");
            let steered = if late_receipt {
                "submitting"
            } else {
                "accepted"
            };
            Connection::open(f.root.join("state.sqlite"))
                .unwrap()
                .execute(
                    "UPDATE agent_inbox SET payload=json_set(payload,'$.state',?2,\
                     '$.prompt_id','steer','$.target_prompt_id','server') WHERE sequence=?1",
                    params![result as i64, steered],
                )
                .unwrap();
            f.apply(Operation::MarkShown {
                room: "room".into(),
                agent: "parent".into(),
                sequences: vec![result],
                reader: None,
            });
            f.apply(Operation::EndHeldTurn {
                task: "server".into(),
                prompt: "server".into(),
            });
            f.begin("later");
            if late_receipt {
                f.apply(Operation::Receipt {
                    room: "room".into(),
                    agent: "parent".into(),
                    sequence: result,
                    state: "accepted".into(),
                    now: 5,
                });
            } else {
                f.apply(Operation::Ack {
                    room: "room".into(),
                    agent: "parent".into(),
                    sequence: result,
                    handled: true,
                    now: 5,
                    reader: Some(InboxReader {
                        task: "later".into(),
                        prompt: "later".into(),
                    }),
                });
            }
            let handled = f.store.agent_inbox("room", "parent", 0).unwrap()[0].clone();
            assert_eq!(handled.state, "handled", "{case}");
            assert_eq!(state(&f, "p"), ExecutionState::Waiting, "{case}");
            if turn_ends {
                f.settle("later", true);
            } else {
                sweep(&f, 60_001);
                assert_eq!(state(&f, "later"), ExecutionState::Working, "{case}");
            }
            assert_eq!(state(&f, "server"), ExecutionState::Working, "{case}");
            let finished = f.store.agent_task("p").unwrap().unwrap();
            assert_eq!(finished.state, ExecutionState::Done, "{case}");
            assert_eq!(
                f.store.agent_task_outcome_turn(&finished).unwrap(),
                None,
                "{case}"
            );
        }
    }
}

/// Row 1854: the notification turn of a background command uses the prompt of the turn that started
/// it. A result it handles is held for it and takes its answer, also one from before that turn's end.
#[test]
fn row1854_the_notification_turn_answers_for_the_result_it_handles() {
    let f = Fixture::new();
    wait_on_child(&f, Some(60_000));
    let result = child_finishes(&f);
    f.begin("server");
    Connection::open(f.root.join("state.sqlite"))
        .unwrap()
        .execute(
            "UPDATE agent_inbox SET payload=json_set(payload,'$.state','accepted',\
             '$.prompt_id','steer','$.target_prompt_id','server') WHERE sequence=?1",
            params![result as i64],
        )
        .unwrap();
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "parent".into(),
        sequences: vec![result],
        reader: None,
    });
    f.apply(Operation::EndHeldTurn {
        task: "server".into(),
        prompt: "server".into(),
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "parent".into(),
        sequence: result,
        handled: true,
        now: 5,
        reader: Some(InboxReader {
            task: "server".into(),
            prompt: "server".into(),
        }),
    });
    sweep(&f, 60_001);
    assert_eq!(state(&f, "p"), ExecutionState::Waiting);
    f.settle("server", true);
    let finished = f.store.agent_task("p").unwrap().unwrap();
    assert_eq!(finished.state, ExecutionState::Done);
    assert_eq!(
        f.store.agent_task_outcome_turn(&finished).unwrap(),
        Some("server".into())
    );
}

/// Row 777: a correcting turn keeps the wait whose outcome it handled open for its correction
/// (row 1854), while closing every other already-settled wait of the agent at once instead of
/// holding it behind the correction turn.
#[test]
fn row777_a_corrected_turn_closes_other_settled_waits_while_keeping_its_own_open() {
    let f = Fixture::new();
    // Wait A ("p"): its source finishes and is acknowledged without an answering turn (like a
    // manual ack during another running turn, as in event 856937).
    wait_on_child(&f, Some(super::DEFAULT_WAIT_TIMEOUT_MS));
    // Wait B ("other"): its source finishes and is handled by "event-turn".
    waits_on_other_work(&f, "other", "build", super::DEFAULT_WAIT_TIMEOUT_MS);
    let receipt_a = child_finishes(&f);
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "build".into(),
        occurrence: "build-done".into(),
        now: 4,
        public_answer: None,
        success: true,
    });
    let receipt_b = f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == "build")
        .expect("build outcome")
        .sequence;

    f.begin("event-turn");
    // Ack Wait A without assigning "event-turn" as its outcome turn, while Wait B is handled by
    // "event-turn".
    handle(&f, receipt_a, true);
    handled_by(&f, receipt_b, "event-turn");
    assert_eq!(state(&f, "p"), ExecutionState::Waiting);
    assert_eq!(state(&f, "other"), ExecutionState::Waiting);

    // Give "event-turn" an unresolved obligation so settling it triggers a correction turn.
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: "event-turn".into(),
        run: Some("run".into()),
        id: "owed".into(),
        kind: "message".into(),
        resource: Some("peer".into()),
        now: 5,
    });
    let Outcome::Settled { task, correction } = f.settle("event-turn", true) else {
        panic!("settled");
    };
    assert!(correction, "event-turn must enter correction");
    assert_eq!(
        state(&f, "p"),
        ExecutionState::Done,
        "an unrelated settled wait closes immediately when another turn enters correction"
    );
    assert_eq!(
        state(&f, "other"),
        ExecutionState::Waiting,
        "the wait whose outcome the correcting turn handled stays open for its correction (row 1854)"
    );
    let correction_prompt = task.pending_prompt_id.unwrap();
    f.begin(&correction_prompt);
    f.settle(&correction_prompt, true);
    assert_eq!(state(&f, "other"), ExecutionState::Done);
}
