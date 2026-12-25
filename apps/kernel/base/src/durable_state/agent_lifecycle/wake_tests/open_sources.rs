//! An agent may always end its turn: an open watched process or delegate never costs a correction
//! or a blocked card. The task ends Done and the open source stays supervised: its end reaches
//! the agent as a new event.
use super::*;

fn settle(f: &Fixture) -> AgentTaskExecution {
    let Outcome::Settled { task, correction } = f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 30,
    }) else {
        panic!("the turn did not settle")
    };
    assert!(!correction, "ending the turn is never corrected");
    task
}

fn running_process(f: &Fixture) {
    f.create("build", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "build".into(),
        pid: 42,
        now: 20,
    });
}

fn exit_process(f: &Fixture) {
    f.apply(Operation::ProcessExited {
        id: "build".into(),
        exit_code: Some(0),
        tail: "built".into(),
        now: 50,
    });
}

#[test]
fn a_turn_that_ends_with_an_open_process_is_done_and_the_process_stays_running() {
    let f = Fixture::new();
    running_process(&f);
    let task = settle(&f);
    assert_eq!(task.state, ExecutionState::Done);
    assert_eq!(f.wake("build").state, "running");
    assert!(
        f.inbox()
            .iter()
            .all(|e| !crate::durable_state::agent_lifecycle::is_open(e)),
        "ending the turn tells the agent nothing"
    );
}

#[test]
fn the_end_of_a_process_left_open_reaches_the_agent_as_an_event_to_deliver() {
    let f = Fixture::new();
    running_process(&f);
    settle(&f);
    exit_process(&f);
    let events = f
        .inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "source_completed");
    assert_eq!(events[0].payload["success"], true);
    assert!(
        events[0].payload["after_turn"] == true,
        "the event names that the turn that started the process had ended: {:?}",
        events[0].payload
    );
    assert_eq!(f.task().state, ExecutionState::Done);
    assert!(f
        .task()
        .obligations
        .iter()
        .all(|o| !o.requires_resolution()));

    // The woken turn reads the event and acknowledges it like any other.
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: events[0].sequence,
        handled: true,
        now: 60,
        reader: None,
    });
    assert!(f
        .inbox()
        .iter()
        .all(|e| !crate::durable_state::agent_lifecycle::is_open(e)));
}

fn open_delegate(f: &Fixture) {
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: Some("run".into()),
        id: "helper-work".into(),
        kind: "delegate".into(),
        resource: Some("helper".into()),
        now: 5,
    });
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "helper-reg".into(),
            task_id: "p".into(),
            source_id: "helper".into(),
            obligation_id: Some("helper-work".into()),
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
}

#[test]
fn a_turn_that_ends_with_an_open_delegate_is_done_and_its_end_closes_the_obligation() {
    let f = Fixture::new();
    open_delegate(&f);
    assert_eq!(settle(&f).state, ExecutionState::Done);
    assert_eq!(f.task().obligations[0].status, "open");

    // The helper's end reaches the agent as its child_finished; the ledger only closes the work.
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "helper".into(),
        occurrence: "terminal".into(),
        success: true,
        public_answer: None,
        now: 50,
    });
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.obligations.iter().all(|o| !o.requires_resolution()));
}

#[test]
fn an_open_process_and_an_open_delegate_do_not_hold_a_turn_that_also_waits() {
    let f = Fixture::new();
    running_process(&f);
    open_delegate(&f);
    f.create("waited", "timer", Some(1_000), None);
    f.wait_on(&["waited"]);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(f.wake("build").state, "running");
}

#[test]
fn a_nonzero_exiting_process_left_open_reaches_the_agent_as_source_completed() {
    let f = Fixture::new();
    running_process(&f);
    settle(&f);
    f.apply(Operation::ProcessExited {
        id: "build".into(),
        exit_code: Some(3),
        tail: "compiler exited 3".into(),
        now: 50,
    });
    let events = f
        .inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "source_completed", "{events:?}");
    assert_eq!(events[0].payload["success"], false);
    assert_eq!(events[0].payload["public_answer"]["exit_code"], 3);
    assert_eq!(events[0].payload["public_answer"]["process_lost"], false);
    assert_eq!(events[0].payload["after_turn"], true);
}

#[test]
fn a_failed_process_left_open_reaches_the_agent_as_a_lost_source() {
    let f = Fixture::new();
    running_process(&f);
    settle(&f);
    f.apply(Operation::ProcessExited {
        id: "build".into(),
        exit_code: None,
        tail: String::new(),
        now: 50,
    });
    let events = f
        .inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "source_lost");
    assert_eq!(events[0].payload["after_turn"], true);
}

#[test]
fn a_process_output_match_after_the_turn_ended_reaches_the_agent() {
    let f = Fixture::new();
    running_process(&f);
    settle(&f);
    f.apply(Operation::ProcessMatched {
        id: "build".into(),
        line: "ready".into(),
        now: 40,
    });
    let events = f
        .inbox()
        .into_iter()
        .filter(crate::durable_state::agent_lifecycle::is_open)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, "process_output_matched");
    assert_eq!(events[0].payload["after_turn"], true);
}

/// Row 2129: the kernel corrects a turn once; a watch set in the correction turn counts like any.
struct Corrected {
    f: Fixture,
    correction: String,
}

impl Corrected {
    /// `first` ends while the first turn runs unread, so that turn is corrected; the correction
    /// turn reads it and then watches `build`.
    fn new(owed: bool) -> Self {
        Self::with_first(owed, true)
    }

    /// `read`: the correction turn reads the end of `first` that its prompt names.
    fn with_first(owed: bool, read: bool) -> Self {
        let f = Fixture::new();
        f.create("first", "process", None, None);
        started(&f, "first");
        ended(&f, "first", Some(0));
        if owed {
            f.apply(Operation::RegisterObligation {
                owner: "owner".into(),
                room: "room".into(),
                agent: "agent".into(),
                prompt: "p".into(),
                run: Some("run".into()),
                id: "owed".into(),
                kind: "hand_off".into(),
                resource: None,
                now: 5,
            });
        }
        let Outcome::Settled { task, correction } = f.apply(turn_end("p")) else {
            panic!("the turn did not settle")
        };
        assert!(correction, "{task:?}");
        let correction = task.pending_prompt_id.unwrap();
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: correction.clone(),
            run: Some("run".into()),
            now: 31,
        });
        if read {
            f.apply(Operation::MarkShown {
                room: "room".into(),
                agent: "agent".into(),
                sequences: vec![f.inbox()[0].sequence],
                reader: None,
            });
        }
        let wake = unused(&f, "build");
        f.apply(Operation::CreateWake {
            task: "p".into(),
            prompt: correction.clone(),
            wake,
        });
        started(&f, "build");
        Self { f, correction }
    }

    fn end_turn(&self) -> AgentTaskExecution {
        let Outcome::Settled { task, correction } = self.f.apply(turn_end(&self.correction)) else {
            panic!("the correction turn did not settle")
        };
        assert!(!correction);
        task
    }

    /// The one end of `build`, waiting to start a turn of its own.
    fn told(&self) -> InboxEvent {
        let events = self
            .f
            .inbox()
            .into_iter()
            .filter(|e| e.source_id == "build")
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].state, "pending");
        events.into_iter().next().unwrap()
    }
}

/// The record of a new process watch `id` of the same task.
fn unused(f: &Fixture, id: &str) -> AgentWake {
    let mut wake = f.wake("first");
    wake.id = id.into();
    wake.registration_id = format!("completion-{id}");
    wake.state = String::new();
    wake.pid = None;
    wake.exit_code = None;
    wake.last_sequence = None;
    wake.last_delivery = None;
    wake.last_fired_at_ms = None;
    wake.fire_count = 0;
    wake
}

fn started(f: &Fixture, id: &str) {
    f.apply(Operation::ProcessStarted {
        id: id.into(),
        pid: 42,
        now: 20,
    });
}

fn ended(f: &Fixture, id: &str, exit_code: Option<i32>) {
    f.apply(Operation::ProcessExited {
        id: id.into(),
        exit_code,
        tail: "over".into(),
        now: 50,
    });
}

fn turn_end(prompt: &str) -> Operation {
    Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 30,
    }
}

#[test]
fn a_process_that_ends_unread_in_the_correction_turn_wakes_the_agent_after_it() {
    let c = Corrected::new(false);
    ended(&c.f, "build", Some(0));
    assert_eq!(c.end_turn().state, ExecutionState::Done);
    assert_eq!(c.told().payload["after_turn"], true, "{:?}", c.told());
    let first =
        c.f.inbox()
            .into_iter()
            .find(|e| e.source_id == "first")
            .unwrap();
    assert!(
        first.payload["after_turn"].is_null(),
        "an end a turn has read wakes nobody again: {first:?}"
    );
}

#[test]
fn a_process_from_a_correction_turn_that_ended_invalid_still_wakes_the_agent() {
    for exit_code in [Some(0), Some(3), None] {
        let c = Corrected::new(true);
        let task = c.end_turn();
        assert_eq!(task.state, ExecutionState::Blocked);
        ended(&c.f, "build", exit_code);
        assert_eq!(
            c.told().payload["after_turn"],
            true,
            "{exit_code:?} {:?}",
            c.told()
        );
        assert_eq!(
            c.f.task().state,
            ExecutionState::Blocked,
            "what else is owed stays the owner's to decide"
        );
    }
}

#[test]
fn a_process_that_ends_unread_before_an_invalid_correction_end_still_wakes_the_agent() {
    let c = Corrected::new(true);
    ended(&c.f, "build", Some(0));
    assert_eq!(c.end_turn().state, ExecutionState::Blocked);
    assert_eq!(c.told().payload["after_turn"], true, "{:?}", c.told());
}

/// Arms a timer due at 60 s in the correction turn.
fn arm_timer(c: &Corrected, id: &str, interval: Option<u64>) {
    let mut wake = unused(&c.f, id);
    wake.kind = "timer".into();
    wake.state = "scheduled".into();
    wake.next_due_ms = Some(60_000);
    wake.interval_ms = interval;
    c.f.apply(Operation::CreateWake {
        task: "p".into(),
        prompt: c.correction.clone(),
        wake,
    });
}

fn events_of(c: &Corrected, id: &str) -> Vec<InboxEvent> {
    let events = c.f.inbox().into_iter();
    events.filter(|e| e.source_id == id).collect()
}

#[test]
fn a_timer_that_fires_unread_in_the_correction_turn_wakes_the_agent_after_it() {
    for owed in [false, true] {
        let c = Corrected::new(owed);
        ended(&c.f, "build", Some(0));
        arm_timer(&c, "check", None);
        c.f.wakes(Operation::FireWakes { now: 60_000 });
        let expected = if owed {
            ExecutionState::Blocked
        } else {
            ExecutionState::Done
        };
        assert_eq!(c.end_turn().state, expected);
        let fired = events_of(&c, "check");
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(fired[0].payload["after_turn"], true, "{fired:?}");
    }
}

#[test]
fn a_one_shot_timer_from_a_correction_turn_that_ended_invalid_fires_once() {
    let c = Corrected::new(true);
    arm_timer(&c, "check", None);
    assert_eq!(c.end_turn().state, ExecutionState::Blocked);
    c.f.wakes(Operation::FireWakes { now: 60_000 });
    c.f.wakes(Operation::FireWakes { now: 600_000 });
    assert_eq!(c.f.wake("check").state, "fired");
    let fired = events_of(&c, "check");
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0].kind, "source_completed");
    assert_eq!(fired[0].payload["after_turn"], true, "{fired:?}");
    assert_eq!(c.f.task().state, ExecutionState::Blocked);
}

#[test]
fn a_recurring_timer_of_a_task_blocked_by_its_turn_end_stops_and_wakes_nobody() {
    let c = Corrected::new(true);
    arm_timer(&c, "check", Some(60_000));
    assert_eq!(c.end_turn().state, ExecutionState::Blocked);
    c.f.wakes(Operation::FireWakes { now: 60_000 });
    assert_eq!(c.f.wake("check").state, "cancelled");
    for event in events_of(&c, "check") {
        assert!(event.payload["after_turn"].is_null(), "{event:?}");
    }
}

#[test]
fn work_the_person_cancels_after_an_invalid_correction_end_wakes_nobody() {
    let c = Corrected::new(true);
    assert_eq!(c.end_turn().state, ExecutionState::Blocked);
    c.f.apply(Operation::CancelOwnerWake {
        id: "build".into(),
        room: "room".into(),
        owner: "owner".into(),
    });
    ended(&c.f, "build", None);
    for event in events_of(&c, "build") {
        assert!(event.payload["after_turn"].is_null(), "{event:?}");
    }
}

/// The correction prompt named the end of `first`: ignoring it costs no further turn.
#[test]
fn an_end_the_correction_prompt_named_starts_no_further_turn() {
    for owed in [false, true] {
        let c = Corrected::with_first(owed, false);
        ended(&c.f, "build", Some(0));
        c.end_turn();
        let first = events_of(&c, "first");
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].payload["after_turn"].is_null(), "{first:?}");
        assert_eq!(c.told().payload["after_turn"], true, "{:?}", c.told());
    }
}

/// The agent stops its own work in the correction turn, as the correction prompt tells it to, and
/// the work ends while that turn runs: its end starts no further turn.
#[test]
fn work_the_agent_stops_in_the_correction_turn_wakes_nobody() {
    for (kind, end) in [
        ("job", WakeEnd::Failed),
        ("job", WakeEnd::Lost),
        ("process", WakeEnd::Failed),
        ("process", WakeEnd::Lost),
    ] {
        let c = Corrected::new(true);
        ended(&c.f, "build", Some(0));
        let mut wake = unused(&c.f, "stopped");
        wake.kind = kind.into();
        wake.state = "starting".into();
        c.f.apply(Operation::ArmWake {
            task: "p".into(),
            prompt: c.correction.clone(),
            wake: Box::new(wake),
        });
        c.f.wakes(Operation::WakeVerified {
            id: "stopped".into(),
            now: 21,
        });
        c.f.apply(Operation::CancelWake {
            id: "stopped".into(),
            task: "p".into(),
            prompt: Some(c.correction.clone()),
            pending: true,
        });
        assert_eq!(c.f.wake("stopped").state, "cancelling");
        c.f.wakes(Operation::WakeOccurred {
            occurrence: "stopped-exit".into(),
            id: "stopped".into(),
            kind: "test_exited".into(),
            payload: serde_json::json!({}),
            summary: None,
            end: Some(end),
            now: 50,
        });
        assert_eq!(c.end_turn().state, ExecutionState::Blocked);
        let events = events_of(&c, "stopped");
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].payload["after_turn"].is_null(), "{events:?}");
        assert_eq!(c.told().payload["after_turn"], true, "{:?}", c.told());
    }
}
