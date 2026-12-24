//! Row 619, review of #1889: the lifecycle of one fire of a recurring timer a turn left armed.
//! A cancel (by the person, by the agent, by Stop) is decided once, on the fires themselves: a
//! queued fire expires, and a fire already admitted to a turn is retired by any transition that
//! would hand it back to the queue. Nothing reads the wake row for it, which history retention
//! may already have dropped when the fire's receipt arrives.
use super::*;

#[derive(Clone, Copy)]
enum Cancel {
    Person,
    Agent,
    Stop,
}

/// A recurring heartbeat armed by turn `p`, which then ended without waiting on it.
fn schedule_left_by_turn(f: &Fixture) {
    f.create("heartbeat", "timer", Some(2_000), Some(60_000));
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
}

/// Fires the heartbeat at `now` and returns its fire.
fn fire(f: &Fixture, now: u64) -> InboxEvent {
    f.apply(Operation::FireWakes { now });
    f.inbox()
        .into_iter()
        .rev()
        .find(|e| e.source_id == "heartbeat" && e.kind == "timer_fired")
        .expect("the heartbeat fired")
}

/// Admits the fire to a new turn, or as a steer into the running turn `target`.
fn admit(f: &Fixture, fire: &InboxEvent, target: Option<&str>) {
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        prompt: format!("agent-event-agent-{}", fire.sequence),
        target: target.map(str::to_owned),
        run: None,
        now: 2_001,
        work: None,
        through: fire.sequence,
    });
}

/// A later turn of the agent, `later`, as a message or the person starts one.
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

fn cancel(f: &Fixture, how: Cancel) {
    match how {
        Cancel::Person => {
            f.apply(Operation::CancelOwnerWake {
                id: "heartbeat".into(),
                room: "room".into(),
                owner: "owner".into(),
            });
        }
        Cancel::Agent => {
            later_turn(f);
            f.apply(Operation::CancelWake {
                id: "heartbeat".into(),
                task: "later".into(),
                prompt: Some("later".into()),
                pending: false,
            });
        }
        // Stop asks for the end of the work the done turn retains, then cancels each wake.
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
                id: "heartbeat".into(),
                task: "p".into(),
                prompt: None,
                pending: false,
            });
        }
    }
    let wakes = f.store.agent_wakes(Some("room"), Some("agent")).unwrap();
    let heartbeat = wakes.iter().find(|w| w.id == "heartbeat").unwrap();
    assert_eq!(heartbeat.state, "cancelled");
}

/// The agent keeps working: more than the retained finished wakes end in a later turn, so
/// history retention drops a cancelled heartbeat's wake row.
fn outlive_wake_history(f: &Fixture) {
    later_turn(f);
    for n in 0..70 {
        let id = format!("history-{n}");
        f.create_in("later", &id, "process", None, None);
        f.apply(Operation::ProcessExited {
            id: id.clone(),
            exit_code: None,
            tail: String::new(),
            now: 50,
        });
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: f.wake(&id).last_sequence.unwrap(),
            handled: true,
            reader: None,
            now: 51,
        });
    }
}

fn heartbeat_row_kept(f: &Fixture) -> bool {
    let wakes = f.store.agent_wakes(None, None).unwrap();
    wakes.iter().any(|w| w.id == "heartbeat")
}

fn receipt(f: &Fixture, fire: &InboxEvent, state: &str) -> InboxEvent {
    let Outcome::Event(e) = f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fire.sequence,
        state: state.into(),
        now: 3_000,
    }) else {
        panic!("receipt")
    };
    e
}

fn state_of(f: &Fixture, fire: &InboxEvent) -> String {
    f.inbox()
        .into_iter()
        .find(|e| e.sequence == fire.sequence)
        .unwrap()
        .state
}

/// Every refusal of an admitted fire after its timer's cancel retires it, with or without the
/// wake row still kept: a busy refusal, the kernel's restart, and a refused start.
fn admitted_fire_is_retired_on_refusal(how: Cancel, refusal: &str, pruned: bool) {
    let f = Fixture::new();
    schedule_left_by_turn(&f);
    let fired = fire(&f, 2_000);
    assert_eq!(fired.payload["after_turn"], true, "{fired:?}");
    admit(&f, &fired, None);
    cancel(&f, how);
    if pruned {
        outlive_wake_history(&f);
        assert!(
            !heartbeat_row_kept(&f),
            "the cancelled wake's row is pruned"
        );
    }
    let refused = if refusal == "start_failed" {
        let Outcome::StartFailed {
            mut events,
            failure,
        } = f.apply(Operation::StartFailed {
            room: "room".into(),
            agent: "agent".into(),
            sequence: fired.sequence,
            error: "the room directory does not exist".into(),
            waits_on_owner: false,
            now: 3_000,
        })
        else {
            panic!("start failure")
        };
        assert!(
            failure.is_none(),
            "a retired fire alone has no start failure to retry"
        );
        assert!(
            f.store
                .agent_start_failure(fired.sequence)
                .unwrap()
                .is_none(),
            "a retired fire has no start to try again"
        );
        events.remove(0)
    } else {
        receipt(&f, &fired, refusal)
    };
    assert_eq!(
        refused.state, "expired",
        "the cancelled schedule's fire starts no turn: {refused:?}"
    );
    assert_eq!(state_of(&f, &fired), "expired");
}

#[test]
fn an_admitted_fire_is_retired_on_every_refusal_after_its_cancel() {
    // Review P1 (round 4): the cancel outlives the wake history kept for the agent.
    eprintln!("case a_busy_refusal_after_the_person_cancels_and_history_moves_on_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Person, "rejected", true);
    eprintln!("case a_restart_after_the_person_cancels_and_history_moves_on_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Person, "recovered", true);
    eprintln!(
        "case a_refused_start_after_the_person_cancels_and_history_moves_on_retires_the_fire"
    );
    admitted_fire_is_retired_on_refusal(Cancel::Person, "start_failed", true);
    eprintln!("case a_busy_refusal_after_the_agent_cancels_and_history_moves_on_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Agent, "rejected", true);
    eprintln!("case a_restart_after_stop_and_history_moves_on_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Stop, "recovered", true);
    // The same transitions with the wake row still kept.
    eprintln!("case a_refused_start_after_the_agent_cancels_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Agent, "start_failed", false);
    eprintln!("case a_busy_refusal_after_stop_retires_the_fire");
    admitted_fire_is_retired_on_refusal(Cancel::Stop, "rejected", false);
}

/// A fire steered into the agent's running turn, cancelled by the person before the turn read it:
/// when the turn ends unread the fire would go back to the queue. It is retired instead.
#[test]
fn an_unread_steered_fire_after_the_person_cancels_and_history_moves_on_is_retired() {
    let f = Fixture::new();
    schedule_left_by_turn(&f);
    later_turn(&f);
    let fired = fire(&f, 2_000);
    admit(&f, &fired, Some("later"));
    assert_eq!(receipt(&f, &fired, "accepted").state, "accepted");
    cancel(&f, Cancel::Person);
    outlive_wake_history(&f);
    assert!(
        !heartbeat_row_kept(&f),
        "the cancelled wake's row is pruned"
    );
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 4_000,
    });
    assert_eq!(state_of(&f, &fired), "expired", "{:?}", f.inbox());
}

/// A queued fire expires at the cancel itself, whoever cancels.
#[test]
fn a_queued_fire_expires_with_its_cancel_by_anyone() {
    for how in [Cancel::Person, Cancel::Agent, Cancel::Stop] {
        let f = Fixture::new();
        schedule_left_by_turn(&f);
        let fired = fire(&f, 2_000);
        assert_eq!(fired.state, "pending");
        cancel(&f, how);
        assert_eq!(state_of(&f, &fired), "expired");
    }
}

/// A fire the agent already read is its own: the cancel does not take it back.
#[test]
fn a_fire_the_agent_read_stays_read_after_the_cancel() {
    let f = Fixture::new();
    schedule_left_by_turn(&f);
    let fired = fire(&f, 2_000);
    admit(&f, &fired, None);
    receipt(&f, &fired, "accepted");
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: fired.sequence,
        handled: false,
        reader: None,
        now: 2_500,
    });
    cancel(&f, Cancel::Person);
    assert_eq!(state_of(&f, &fired), "acknowledged");
}

/// A live schedule's refused fire goes back to the queue: only the cancel retires fires.
#[test]
fn a_refused_fire_of_a_live_schedule_is_queued_again() {
    let f = Fixture::new();
    schedule_left_by_turn(&f);
    let fired = fire(&f, 2_000);
    admit(&f, &fired, None);
    outlive_wake_history(&f);
    assert_eq!(receipt(&f, &fired, "rejected").state, "pending");
    assert_eq!(f.wake("heartbeat").state, "scheduled");
}
