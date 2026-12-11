//! Row 867: cancelling a watched process retires its `process_output_matched` events admitted
//! before the cancel, so none starts a turn afterwards — neither while the process is still
//! exiting (`cancelling`), nor after `ProcessExited` settles it (`cancelled`), nor when a
//! requeue transition (refusal, restart recovery, start failure, or unread steer) hands an
//! already-admitted match back to the queue, even after wake history retention drops the row.
use super::*;

#[derive(Clone, Copy)]
enum Cancel {
    Person,
    Agent,
    Stop,
}

/// A running watched process armed by turn `p`, which then ended without waiting on it.
fn running_process_left_by_turn(f: &Fixture) {
    f.create("watch", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "watch".into(),
        pid: 4242,
        now: 20,
    });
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
    assert_eq!(f.wake("watch").state, "running");
}

/// Emits one `process_output_matched` event for `watch` and returns it.
fn emit_match(f: &Fixture, now: u64) -> InboxEvent {
    f.apply(Operation::ProcessMatched {
        id: "watch".into(),
        line: "server ready".into(),
        now,
    });
    f.inbox()
        .into_iter()
        .rev()
        .find(|e| e.source_id == "watch" && e.kind == "process_output_matched")
        .expect("process matched")
}

/// Admits the match event to a new turn, or as a steer into the running turn `target`.
fn admit(f: &Fixture, matched: &InboxEvent, target: Option<&str>) {
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: matched.sequence,
        prompt: format!("agent-event-agent-{}", matched.sequence),
        target: target.map(str::to_owned),
        run: None,
        now: 1_001,
        work: None,
        through: matched.sequence,
    });
}

fn later_turn(f: &Fixture) {
    let begun = f
        .store
        .agent_tasks(Some("room"), Some("agent"))
        .unwrap()
        .iter()
        .any(|t| t.task_id == "later");
    if !begun {
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "later".into(),
            run: Some("run".into()),
            now: 40,
        });
    }
}

/// Requests cancellation of `watch` (moving it into `cancelling`) and optionally settles its
/// physical exit (`ProcessExited` -> `cancelled`).
fn cancel(f: &Fixture, how: Cancel, settle_exit: bool) {
    match how {
        Cancel::Person => {
            f.apply(Operation::CancelOwnerWake {
                id: "watch".into(),
                room: "room".into(),
                owner: "owner".into(),
            });
        }
        Cancel::Agent => {
            later_turn(f);
            f.apply(Operation::CancelWake {
                id: "watch".into(),
                task: "later".into(),
                prompt: Some("later".into()),
                pending: true,
            });
        }
        Cancel::Stop => {
            let revision = f
                .store
                .agent_tasks(Some("room"), Some("agent"))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == "p")
                .unwrap()
                .revision;
            f.apply(Operation::CancelTask {
                task: "p".into(),
                owner: "owner".into(),
                revision,
            });
            f.apply(Operation::CancelWake {
                id: "watch".into(),
                task: "p".into(),
                prompt: None,
                pending: true,
            });
        }
    }
    assert_eq!(f.wake("watch").state, "cancelling");
    if settle_exit {
        f.apply(Operation::ProcessExited {
            id: "watch".into(),
            exit_code: Some(143),
            tail: String::new(),
            now: 2_000,
        });
        assert_eq!(f.wake("watch").state, "cancelled");
    }
}

/// Ends more finished wakes than history retention keeps so a cancelled watch's wake row is pruned.
fn outlive_wake_history(f: &Fixture) {
    later_turn(f);
    for n in 0..70 {
        let id = format!("history-{n}");
        f.create_in("later", &id, "process", None, None);
        f.apply(Operation::ProcessExited {
            id: id.clone(),
            exit_code: None,
            tail: String::new(),
            now: 2_100 + n,
        });
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: f.wake(&id).last_sequence.unwrap(),
            handled: true,
            now: 2_200 + n,
            reader: None,
        });
    }
}

fn watch_row_kept(f: &Fixture) -> bool {
    f.store
        .agent_wakes(None, None)
        .unwrap()
        .iter()
        .any(|w| w.id == "watch")
}

fn receipt(f: &Fixture, matched: &InboxEvent, state: &str) -> InboxEvent {
    let Outcome::Event(e) = f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: matched.sequence,
        state: state.into(),
        now: 3_000,
    }) else {
        panic!("receipt")
    };
    e
}

fn event_of(f: &Fixture, sequence: u64) -> InboxEvent {
    f.inbox()
        .into_iter()
        .find(|e| e.sequence == sequence)
        .unwrap()
}

/// A queued `process_output_matched` expires immediately when cancel is requested — even while the
/// watched process is still exiting (`cancelling`) — and stays expired after `ProcessExited`.
#[test]
fn a_queued_process_match_expires_immediately_on_cancel_while_still_exiting() {
    for how in [Cancel::Person, Cancel::Agent, Cancel::Stop] {
        let f = Fixture::new();
        running_process_left_by_turn(&f);
        let matched = emit_match(&f, 1_000);
        assert_eq!(matched.state, "pending");

        cancel(&f, how, false);
        assert_eq!(
            event_of(&f, matched.sequence).state,
            "expired",
            "queued match must expire as soon as cancel starts"
        );
        assert_eq!(
            f.wake("watch").last_delivery.as_deref(),
            Some("expired"),
            "wake receipt mirrors expired delivery while cancelling"
        );

        f.apply(Operation::ProcessExited {
            id: "watch".into(),
            exit_code: Some(143),
            tail: String::new(),
            now: 2_000,
        });
        assert_eq!(f.wake("watch").state, "cancelled");
        assert_eq!(event_of(&f, matched.sequence).state, "expired");
    }
}

/// Cancelling the owner's wait on a watched process also retires its pending match immediately
/// while the process is still exiting.
#[test]
fn owner_wait_cancel_expires_pending_process_match_while_still_exiting() {
    let f = Fixture::new();
    f.create("watch", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "watch".into(),
        pid: 4242,
        now: 20,
    });
    f.wait_on(&["watch"]);
    let started_at_ms = f.task().wait.as_ref().unwrap().started_at_ms;
    let matched = emit_match(&f, 1_000);
    assert_eq!(matched.state, "pending");

    f.apply(Operation::CancelOwnerWait {
        task: "p".into(),
        room: "room".into(),
        owner: "owner".into(),
        started_at_ms,
    });
    assert_eq!(f.wake("watch").state, "cancelling");
    assert_eq!(event_of(&f, matched.sequence).state, "expired");
    assert_eq!(f.wake("watch").last_delivery.as_deref(), Some("expired"));
}

/// A late `ProcessMatched` arriving while `cancelling` or after `cancelled` is rejected.
#[test]
fn late_process_match_after_cancel_is_rejected() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    cancel(&f, Cancel::Person, false);
    assert!(f
        .wakes(Operation::ProcessMatched {
            id: "watch".into(),
            line: "late match while cancelling".into(),
            now: 1_500,
        })
        .is_empty());
    f.apply(Operation::ProcessExited {
        id: "watch".into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 2_000,
    });
    assert!(f
        .wakes(Operation::ProcessMatched {
            id: "watch".into(),
            line: "late match after exit".into(),
            now: 2_500,
        })
        .is_empty());
    assert!(
        f.inbox().iter().all(|e| e.kind != "process_output_matched"),
        "no process_output_matched should be admitted after cancel: {:?}",
        f.inbox()
    );
}

/// Every requeue of an admitted `process_output_matched` after its watch was cancelled retires it
/// to `expired`, both while the process is still `cancelling` and after `ProcessExited` + history
/// pruning: busy refusal (`rejected`), restart recovery (`recovered`), and `StartFailed`.
fn admitted_match_is_retired_on_refusal(
    how: Cancel,
    refusal: &str,
    settle_exit: bool,
    pruned: bool,
) {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    let matched = emit_match(&f, 1_000);
    assert_eq!(matched.payload["after_turn"], true, "{matched:?}");
    admit(&f, &matched, None);
    cancel(&f, how, settle_exit);
    if pruned {
        assert!(settle_exit, "only terminal wakes are pruned");
        outlive_wake_history(&f);
        assert!(!watch_row_kept(&f), "the cancelled wake's row is pruned");
    }
    let refused = if refusal == "start_failed" {
        let Outcome::StartFailed {
            mut events,
            failure,
        } = f.apply(Operation::StartFailed {
            room: "room".into(),
            agent: "agent".into(),
            sequence: matched.sequence,
            error: "the room directory does not exist".into(),
            waits_on_owner: false,
            now: 3_000,
        })
        else {
            panic!("start failure")
        };
        assert!(
            failure.is_none(),
            "a retired match alone has no start failure to retry"
        );
        assert!(
            f.store
                .agent_start_failure(matched.sequence)
                .unwrap()
                .is_none(),
            "a retired match has no start to try again"
        );
        events.remove(0)
    } else {
        receipt(&f, &matched, refusal)
    };
    assert_eq!(
        refused.state, "expired",
        "the cancelled watch's match starts no turn: {refused:?}"
    );
    assert!(refused.prompt_id.is_none());
    assert!(refused.target_prompt_id.is_none());
    assert!(refused.provider_run_id.is_none());
    assert!(refused.submit_epoch.is_none());
    assert_eq!(event_of(&f, matched.sequence).state, "expired");
}

#[test]
fn an_admitted_match_is_retired_on_every_refusal_after_its_cancel() {
    eprintln!("case admitted_match_busy_refusal_while_cancelling_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Person, "rejected", false, false);
    eprintln!("case admitted_match_restart_recovery_while_cancelling_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Agent, "recovered", false, false);
    eprintln!("case admitted_match_start_failed_while_cancelling_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Stop, "start_failed", false, false);
    eprintln!("case admitted_match_busy_refusal_after_cancel_and_history_pruning_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Person, "rejected", true, true);
    eprintln!("case admitted_match_restart_recovery_after_cancel_and_history_pruning_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Agent, "recovered", true, true);
    eprintln!("case admitted_match_start_failed_after_cancel_and_history_pruning_retires_it");
    admitted_match_is_retired_on_refusal(Cancel::Stop, "start_failed", true, true);
}

/// If a waiting task was resumed by admitting `process_output_matched` and then the watch is
/// cancelled before the attempt is refused, the task still reverts to `Waiting` while the match
/// expires (never leaving the task stranded in `Working`).
#[test]
fn refused_admitted_match_for_waiting_task_reverts_wait_and_expires_match() {
    let f = Fixture::new();
    f.create("watch", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "watch".into(),
        pid: 4242,
        now: 20,
    });
    f.wait_on(&["watch"]);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, None);
    assert_eq!(f.task().state, ExecutionState::Working);

    f.apply(Operation::CancelOwnerWake {
        id: "watch".into(),
        room: "room".into(),
        owner: "owner".into(),
    });
    let refused = receipt(&f, &matched, "rejected");
    assert_eq!(refused.state, "expired");
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(f.task().pending_prompt_id.is_none());
}

/// A match steered into a running turn and cancelled before the turn read it expires when the
/// turn settles unread, even after the wake row is pruned.
#[test]
fn an_unread_steered_process_match_after_cancel_expires_when_turn_ends() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    later_turn(&f);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, Some("later"));
    assert_eq!(receipt(&f, &matched, "accepted").state, "accepted");

    cancel(&f, Cancel::Person, true);
    outlive_wake_history(&f);
    assert!(!watch_row_kept(&f), "the cancelled wake's row is pruned");

    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 4_000,
    });
    assert_eq!(
        event_of(&f, matched.sequence).state,
        "expired",
        "{:?}",
        f.inbox()
    );
}

/// A steer whose target turn ended before its `accepted` receipt arrived expires instead of
/// returning to `pending` when its watched process was cancelled.
#[test]
fn late_steer_receipt_for_cancelled_process_match_expires_instead_of_requeueing() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    later_turn(&f);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, Some("later"));

    cancel(&f, Cancel::Person, false);
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 2_500,
    });

    let settled = receipt(&f, &matched, "accepted");
    assert_eq!(settled.state, "expired", "{settled:?}");
    assert_eq!(event_of(&f, matched.sequence).state, "expired");
}

/// A match the agent already read stays read after the watched process is cancelled.
#[test]
fn a_process_match_the_agent_read_stays_read_after_cancel() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, None);
    receipt(&f, &matched, "accepted");
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: matched.sequence,
        handled: false,
        now: 1_500,
        reader: None,
    });
    cancel(&f, Cancel::Person, true);
    assert_eq!(event_of(&f, matched.sequence).state, "acknowledged");
}

/// Control: a refused match of a live (uncancelled) watched process still returns to `pending`.
#[test]
fn a_refused_match_of_a_live_process_is_queued_again() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, None);
    assert_eq!(receipt(&f, &matched, "rejected").state, "pending");
    assert_eq!(f.wake("watch").state, "running");
}

/// `RetireWakes` also marks an already-accepted (unread steer) `process_output_matched` row so it
/// expires if the turn ends unread instead of returning to `pending`.
#[test]
fn retire_wakes_marks_accepted_process_match_so_unread_steer_expires() {
    let f = Fixture::new();
    running_process_left_by_turn(&f);
    later_turn(&f);
    let matched = emit_match(&f, 1_000);
    admit(&f, &matched, Some("later"));
    assert_eq!(receipt(&f, &matched, "accepted").state, "accepted");

    f.apply(Operation::RetireWakes {
        room: "room".into(),
        agent: Some("agent".into()),
        now: 2_000,
        deadline: false,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 3_000,
    });
    assert_eq!(event_of(&f, matched.sequence).state, "expired");
}
