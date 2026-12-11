//! MP-08 / MP-09 / MP-10 / MP-11 A03: durable timer/process wake transactions.
use super::*;
mod assessment_sources;
mod goal_waits;
mod goal_yields;
mod open_sources;
mod owner_wait;
mod process_match_lifecycle;
mod stale_waits;
mod timer_ack_through;
mod timer_fire_lifecycle;
mod unwaited_timers;
mod wakeable_agents;
struct Fixture {
    root: std::path::PathBuf,
    store: DurableKernelStateStore,
}
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("chariox-am3-tests-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("state.sqlite")).unwrap();
        let f = Self { root, store };
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            now: 1,
        });
        f
    }
    fn apply(&self, op: Operation) -> Outcome {
        self.store.agent_lifecycle(op).unwrap()
    }
    fn wakes(&self, op: Operation) -> Vec<AgentWake> {
        match self.apply(op) {
            Outcome::Wakes(w) => w,
            other => panic!("unexpected {other:?}"),
        }
    }
    fn task(&self) -> AgentTaskExecution {
        self.store
            .agent_tasks(Some("room"), Some("agent"))
            .unwrap()
            .remove(0)
    }
    fn wake(&self, id: &str) -> AgentWake {
        self.store
            .agent_wakes(Some("room"), Some("agent"))
            .unwrap()
            .into_iter()
            .find(|w| w.id == id)
            .unwrap()
    }
    fn create(&self, id: &str, kind: &str, due: Option<u64>, interval: Option<u64>) -> AgentWake {
        self.create_in("p", id, kind, due, interval)
    }
    /// A wake armed by the turn of prompt `prompt` (its own task).
    fn create_in(
        &self,
        prompt: &str,
        id: &str,
        kind: &str,
        due: Option<u64>,
        interval: Option<u64>,
    ) -> AgentWake {
        self.wakes(Operation::CreateWake {
            task: prompt.into(),
            prompt: prompt.into(),
            wake: AgentWake {
                id: id.into(),
                task_id: prompt.into(),
                room_id: "room".into(),
                agent_id: "agent".into(),
                registration_id: format!("completion-{id}"),
                kind: kind.into(),
                label: format!("{kind} {id}"),
                state: String::new(),
                created_at_ms: 10,
                verified_at_ms: Some(10),
                next_due_ms: due,
                interval_ms: interval,
                command: vec![],
                match_text: Some("ready".into()),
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
            },
        })
        .remove(0)
    }
    fn wait_on(&self, ids: &[&str]) {
        self.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: ids.iter().map(|id| format!("completion-{id}")).collect(),
            cursor: 0,
            deadline: Some(10_000_000),
            reason: "wake".into(),
            now: 20,
        });
        self.apply(Operation::Settle {
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: 30,
        });
        assert_eq!(self.task().state, ExecutionState::Waiting);
    }
    fn inbox(&self) -> Vec<InboxEvent> {
        self.store.agent_inbox("room", "agent", 0).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn waitprior_rejects_the_second_wait_and_keeps_one_receipt_across_restart() {
    let mut f = Fixture::new();
    f.create("timer", "timer", Some(1_000), None);
    f.wait_on(&["timer"]);
    let original = f.task();

    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: Some("run".into()),
        now: 40,
    });
    let prior = f
        .store
        .agent_registrations_of_other_tasks("room", "agent", "later")
        .unwrap();
    assert_eq!(prior.len(), 1);
    let refuse = |store: &DurableKernelStateStore| {
        store
            .agent_lifecycle(Operation::Yield {
                task: "later".into(),
                prompt: "later".into(),
                registrations: vec![prior[0].id.clone()],
                cursor: 0,
                deadline: Some(20_000_000),
                reason: "reuse the earlier timer".into(),
                now: 50,
            })
            .unwrap_err()
            .to_string()
    };
    let error = refuse(&f.store);
    assert!(error.contains("completion-timer"), "{error}");
    assert!(error.contains("finish this turn"), "{error}");
    assert_eq!(f.task(), original);
    assert!(f.store.agent_registrations("later").unwrap().is_empty());

    for _ in 0..2 {
        f.apply(Operation::FireWakes { now: 1_000 });
    }
    let inbox = f.inbox();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, "source_completed");
    assert_eq!(inbox[0].payload["task_id"], original.task_id);
    assert_eq!(f.wake("timer").fire_count, 1);
    let ended = refuse(&f.store);
    assert!(ended.contains("chariox.events.inbox"), "{ended}");
}

#[test]
fn waitprior_cold_writer_adopts_a_retained_watch_and_delivers_once() {
    let mut f = Fixture::new();
    f.create("process", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "process".into(),
        pid: 42,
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
    let reopen = |f: &mut Fixture| {
        let temporary =
            DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
        drop(std::mem::replace(&mut f.store, temporary));
        f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
    };
    reopen(&mut f);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: Some("run".into()),
        now: 40,
    });
    f.apply(Operation::Yield {
        task: "later".into(),
        prompt: "later".into(),
        registrations: vec!["completion-process".into()],
        cursor: 0,
        deadline: Some(60_000),
        reason: "retained watch".into(),
        now: 50,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later".into(),
        run: "run".into(),
        has_answer: false,
        cancelled: false,
        now: 60,
    });
    reopen(&mut f);
    assert_eq!(f.wake("process").task_id, "later");
    assert_eq!(f.task().reason, "adopted by work later");
    for _ in 0..2 {
        f.apply(Operation::ProcessExited {
            id: "process".into(),
            exit_code: Some(0),
            tail: String::new(),
            now: 70,
        });
    }
    let inbox = f.inbox();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].payload["task_id"], "later");
    assert_eq!(f.wake("process").fire_count, 1);
}

// MP-08 / MP-09 / MP-10 / MP-11: a new user turn remains a separate task,
// but may explicitly cancel this same agent's retained watcher.
#[test]
fn a03_successor_turn_cancels_waiting_watch_without_transferring_ownership() {
    let f = Fixture::new();
    f.create("process", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "process".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["process"]);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "cancel-turn".into(),
        run: Some("run".into()),
        now: 40,
    });
    f.apply(Operation::CancelWake {
        id: "process".into(),
        task: "cancel-turn".into(),
        prompt: Some("cancel-turn".into()),
        pending: false,
    });
    assert_eq!(f.wake("process").state, "cancelling");
    assert_eq!(f.wake("process").task_id, "p");
    assert_eq!(f.task().obligations[0].status, "open");
    f.apply(Operation::ProcessExited {
        id: "process".into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 50,
    });
    assert_eq!(f.wake("process").state, "cancelled");
    assert_eq!(f.task().obligations[0].status, "cancelled");
    assert!(f
        .inbox()
        .iter()
        .any(|e| e.kind == "source_lost" && e.payload["task_id"] == "p"));
}

#[test]
fn a03_successor_timer_cancellation_wakes_original_wait() {
    let f = Fixture::new();
    f.create("timer", "timer", Some(1_000), Some(60_000));
    f.wait_on(&["timer"]);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "cancel-turn".into(),
        run: Some("run".into()),
        now: 40,
    });
    f.apply(Operation::CancelWake {
        id: "timer".into(),
        task: "cancel-turn".into(),
        prompt: Some("cancel-turn".into()),
        pending: false,
    });
    assert_eq!(f.wake("timer").state, "cancelled");
    assert!(f
        .inbox()
        .iter()
        .any(|e| e.kind == "source_lost" && e.payload["task_id"] == "p"));
    f.apply(Operation::FireWakes { now: 100_000 });
    assert_eq!(f.wake("timer").fire_count, 0);
}

#[test]
fn a03_successor_cancel_rejects_foreign_room_agent_owner_and_stale_turn() {
    for (room, agent, owner, prompt) in [
        ("foreign", "agent", "owner", "cancel-turn"),
        ("room", "other", "owner", "cancel-turn"),
        ("room", "agent", "foreign", "cancel-turn"),
        ("room", "agent", "owner", "stale"),
    ] {
        let f = Fixture::new();
        f.create("timer", "timer", Some(1_000), None);
        f.wait_on(&["timer"]);
        f.apply(Operation::Begin {
            owner: owner.into(),
            room: room.into(),
            agent: agent.into(),
            prompt: "cancel-turn".into(),
            run: Some("run".into()),
            now: 40,
        });
        assert!(f
            .store
            .agent_lifecycle(Operation::CancelWake {
                id: "timer".into(),
                task: "cancel-turn".into(),
                prompt: Some(prompt.into()),
                pending: false
            })
            .is_err());
        assert_eq!(f.wake("timer").state, "scheduled");
    }
}

#[test]
fn a03_owner_resume_delivery_cannot_create_a_second_task_before_continuation() {
    let f = Fixture::new();
    f.create("timer", "timer", Some(1_000), Some(60_000));
    f.apply(Operation::FireWakes { now: 1_000 });
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "owner action".into(),
    });
    let revision = f.task().blocked_revision;
    let sequence = f.inbox()[0].sequence;
    f.apply(Operation::OwnerResponse {
        task: "p".into(),
        revision,
        resume: true,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
        now: 1_001,
    });
    let resumed = f.task();
    let continuation = resumed.pending_prompt_id.clone().unwrap();
    let attempt = || Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence,
        prompt: "event-turn".into(),
        target: None,
        run: None,
        now: 1_002,
        work: None,
        through: 0,
    };
    assert!(
        f.store.agent_lifecycle(attempt()).is_err(),
        "an event must not overtake the owner continuation"
    );
    assert_eq!(f.inbox()[0].state, "pending");
    assert_eq!(f.task(), resumed);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: continuation.clone(),
        run: Some("run".into()),
        now: 1_003,
    });
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: continuation.clone(),
        registrations: vec!["completion-timer".into()],
        cursor: 0,
        deadline: Some(100_000),
        reason: "resume waiting".into(),
        now: 1_004,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: continuation,
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 1_005,
    });
    f.apply(attempt());
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "event-turn".into(),
        run: Some("run".into()),
        now: 1_006,
    });
    assert_eq!(f.task().task_id, "p");
    assert_eq!(f.task().prompt_id, "event-turn");
    assert_eq!(
        f.store
            .agent_tasks(Some("room"), Some("agent"))
            .unwrap()
            .len(),
        1
    );
    f.apply(Operation::CancelWake {
        id: "timer".into(),
        task: "p".into(),
        prompt: Some("event-turn".into()),
        pending: false,
    });
    assert_eq!(f.wake("timer").state, "cancelled");
}

#[test]
fn a03_interval_keeps_receipts_when_an_earlier_fire_is_acknowledged_late() {
    let f = Fixture::new();
    f.create("interval", "timer", Some(1_000), Some(60_000));
    f.wait_on(&["interval"]);
    f.apply(Operation::FireWakes { now: 1_000 });
    let first = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: first,
        handled: true,
        now: 60_000,
        reader: None,
    });
    f.apply(Operation::FireWakes { now: 61_000 });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: first,
        handled: true,
        now: 62_000,
        reader: None,
    });
    let db = f.store.lock_connection("test.wake.receipts").unwrap();
    let receipts: Result<(i64, bool), _> = db.query_row(
        "SELECT count(*),max(CASE WHEN sequence=?1 THEN json_extract(payload,'$.acknowledged_at_ms') IS NOT NULL ELSE 0 END) FROM agent_wake_receipts WHERE wake_id='interval'",
        [first as i64], |r| Ok((r.get(0)?, r.get(1)?)));
    assert_eq!(
        receipts.unwrap(),
        (2, true),
        "each fire retains its own receipt across later fires"
    );
    drop(db);
    assert!(
        f.wake("interval").last_acknowledged_at_ms.is_none(),
        "the earlier ACK must not acknowledge the later fire"
    );
}

#[test]
fn a03_process_cancel_waits_for_physical_exit_receipt() {
    let f = Fixture::new();
    f.create("process", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "process".into(),
        pid: 42,
        now: 20,
    });
    f.apply(Operation::CancelWake {
        id: "process".into(),
        task: "p".into(),
        prompt: Some("p".into()),
        pending: false,
    });
    assert_eq!(f.wake("process").state, "cancelling");
    assert_ne!(
        f.task().obligations[0].status,
        "cancelled",
        "a signal request is not physical settlement"
    );
    f.apply(Operation::ProcessExited {
        id: "process".into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 30,
    });
    assert_eq!(f.wake("process").state, "cancelled");
    assert_eq!(f.task().obligations[0].status, "cancelled");
}

#[test]
fn a03_timer_is_an_obligation_that_needs_scheduler_proof_of_life() {
    let f = Fixture::new();
    let wake = f.create("t1", "timer", Some(1_000), None);
    assert_eq!(wake.state, "scheduled");
    assert_eq!(
        wake.verified_at_ms, None,
        "creation alone is never assumed live"
    );
    let task = f.task();
    assert!(task
        .obligations
        .iter()
        .any(|o| o.id == "t1" && o.kind == "timer" && o.status == "open"));
    // Waiting on the timer keeps it armed until it fires or is cancelled.
    f.wait_on(&["t1"]);
    let verified = f.wakes(Operation::VerifyWakes { now: 40 });
    assert_eq!(verified.len(), 1);
    assert_eq!(f.wake("t1").verified_at_ms, Some(40));
    assert!(f.wakes(Operation::VerifyWakes { now: 50 }).is_empty());
}

/// A timer whose task is blocked until its owner decides must not stay scheduled past its
/// due time with no outcome: it ends there, cancelled, and says why.
#[test]
fn a03_due_timer_of_a_blocked_task_is_cancelled_with_the_reason_not_left_scheduled() {
    for interval in [None, Some(60_000)] {
        let f = Fixture::new();
        f.create("t1", "timer", Some(60_000), interval);
        let reason =
            "Three consecutive wakes without handled progress; owner must resume or cancel";
        f.apply(Operation::Block {
            task: "p".into(),
            prompt: "p".into(),
            reason: reason.into(),
        });
        assert_eq!(f.task().state, ExecutionState::Blocked);
        let ended = f.wakes(Operation::FireWakes { now: 120_000 });
        assert_eq!(ended.len(), 1, "interval {interval:?}: the due timer ends");
        let wake = f.wake("t1");
        assert_eq!(wake.state, "cancelled", "interval {interval:?}");
        assert_eq!(wake.next_due_ms, None);
        assert!(
            f.store.agent_armed_timers().unwrap().is_empty(),
            "no timer stays scheduled"
        );
        let lost = f.inbox().pop().unwrap();
        assert_eq!(lost.kind, "source_lost", "interval {interval:?}");
        assert_eq!(lost.payload["public_answer"]["cancelled"], true);
        let ended_because = lost.payload["public_answer"]["reason"].as_str().unwrap();
        assert!(ended_because.contains(reason), "{ended_because}");
        assert!(
            f.wakes(Operation::FireWakes { now: 240_000 }).is_empty(),
            "a cancelled timer never fires"
        );
    }
}

#[test]
fn a03_one_shot_timer_fires_once_wakes_the_wait_and_records_receipts() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.wait_on(&["t1"]);
    assert!(f.wakes(Operation::FireWakes { now: 999 }).is_empty());
    let fired = f.wakes(Operation::FireWakes { now: 1_500 });
    assert_eq!(fired.len(), 1);
    assert!(
        f.wakes(Operation::FireWakes { now: 2_000 }).is_empty(),
        "no duplicate fire"
    );
    let events = f.inbox();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(
        (e.kind.as_str(), e.payload["task_id"].as_str()),
        ("source_completed", Some("p"))
    );
    assert_eq!(e.payload["public_answer"]["late_ms"], 500);
    let wake = f.wake("t1");
    assert_eq!(
        (
            wake.state.as_str(),
            wake.last_fired_at_ms,
            wake.last_sequence
        ),
        ("fired", Some(1_500), Some(e.sequence))
    );
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: e.sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run".into()),
        now: 1_600,
        work: None,
        through: 0,
    });
    assert_eq!(f.task().state, ExecutionState::Working);
    assert_eq!(f.wake("t1").last_delivery.as_deref(), Some("submitting"));
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: e.sequence,
        state: "accepted".into(),
        now: 1_600,
    });
    let wake = f.wake("t1");
    assert!(wake.last_delivered_at_ms.is_some() && wake.last_acknowledged_at_ms.is_none());
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: e.sequence,
        handled: true,
        now: 1_700,
        reader: None,
    });
    let wake = f.wake("t1");
    assert_eq!(wake.last_delivery.as_deref(), Some("handled"));
    assert!(wake.last_acknowledged_at_ms.is_some());
    assert!(f.task().obligations.iter().all(|o| o.status == "satisfied"));
}

/// A wake turn the kernel lost before it finished leaves the task blocked with its wait and the
/// wake's prompt still retained. Once the wake is handled, nothing is left to wait for, so a later
/// turn retires the attempt instead of leaving its owner card open.
#[test]
fn a03_a_later_turn_retires_an_interrupted_wake_turn_whose_wake_was_handled() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.wait_on(&["t1"]);
    assert_eq!(f.wakes(Operation::FireWakes { now: 1_500 }).len(), 1);
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run".into()),
        now: 1_600,
        work: None,
        through: 0,
    });
    f.apply(Operation::EndFailedTurn {
        task: "p".into(),
        prompt: "p".into(),
        reason: "Interrupted before it finished".into(),
    });
    let interrupted = f.task();
    assert_eq!(interrupted.state, ExecutionState::Blocked);
    assert!(interrupted.wait.is_some() && interrupted.pending_prompt_id.is_some());
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        state: "accepted".into(),
        now: 1_700,
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        handled: true,
        now: 1_800,
        reader: None,
    });
    f.apply(Operation::RetireRestartFailure {
        task: "p".into(),
        revision: interrupted.blocked_revision,
        later_prompt: "later".into(),
        now: 2_000,
    });
    let retired = f.task();
    assert_eq!(retired.state, ExecutionState::Cancelled);
    assert!(retired.wait.is_none() && retired.pending_prompt_id.is_none());
}

/// The same interrupted turn keeps its owner action while another wake it waits on is still armed.
#[test]
fn a03_a_later_turn_keeps_an_interrupted_wake_turn_with_another_wake_still_armed() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.create("t2", "timer", Some(9_000_000), None);
    f.wait_on(&["t1", "t2"]);
    f.wakes(Operation::FireWakes { now: 1_500 });
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        prompt: "wake-turn".into(),
        target: None,
        run: Some("run".into()),
        now: 1_600,
        work: None,
        through: 0,
    });
    f.apply(Operation::EndFailedTurn {
        task: "p".into(),
        prompt: "p".into(),
        reason: "Interrupted before it finished".into(),
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        state: "accepted".into(),
        now: 1_700,
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: f.inbox()[0].sequence,
        handled: true,
        now: 1_800,
        reader: None,
    });
    let interrupted = f.task();
    f.apply(Operation::RetireRestartFailure {
        task: "p".into(),
        revision: interrupted.blocked_revision,
        later_prompt: "later".into(),
        now: 2_000,
    });
    assert_eq!(f.task(), interrupted, "t2 is still armed for this task");
}

/// Row 554 (d, e): a recurring timer the agent did not wait on keeps firing while its task waits on something else. Its first fire
/// is handled; the next one is due an interval later and must fire then, not stay scheduled in the past.
#[test]
fn a_recurring_timer_the_wait_does_not_name_keeps_firing_after_its_first_fire_is_handled() {
    let f = Fixture::new();
    f.create("interval", "timer", Some(60_000), Some(60_000));
    f.create("hold", "timer", Some(10_000_000), None);
    f.wait_on(&["hold"]);
    f.wakes(Operation::FireWakes { now: 60_000 });
    let first = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: first,
        handled: true,
        now: 61_000,
        reader: None,
    });
    f.wakes(Operation::FireWakes { now: 120_000 });
    let wake = f.wake("interval");
    assert_eq!(
        (wake.state.as_str(), wake.fire_count, wake.next_due_ms),
        ("scheduled", 2, Some(180_000)),
        "the second fire was due at 120000 and the wake is {wake:?}"
    );
}

/// Row 554 (d, e), the shape of the stuck 30-minute wake: the agent read its first fire without marking it handled
/// (`acknowledged`). The agent has seen it, so the next fire is due on time all the same: it must not wait, silently and for ever, for
/// a handling that may come only when the agent's wait ends.
#[test]
fn a_recurring_timer_keeps_firing_when_its_first_fire_was_only_acknowledged() {
    let f = Fixture::new();
    f.create("interval", "timer", Some(60_000), Some(60_000));
    f.create("hold", "timer", Some(10_000_000), None);
    f.wait_on(&["hold"]);
    f.wakes(Operation::FireWakes { now: 60_000 });
    let first = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: first,
        handled: false,
        now: 61_000,
        reader: None,
    });
    f.wakes(Operation::FireWakes { now: 120_000 });
    let wake = f.wake("interval");
    assert_eq!(
        (wake.state.as_str(), wake.fire_count, wake.next_due_ms),
        ("scheduled", 2, Some(180_000)),
        "the second fire was due at 120000 and the wake is {wake:?}"
    );
}

#[test]
fn a03_interval_timer_coalesces_missed_fires_and_stays_armed() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(60_000), Some(60_000));
    f.wait_on(&["t1"]);
    // Kernel down / host asleep for five intervals: one occurrence, explicit count.
    f.wakes(Operation::FireWakes { now: 300_010 });
    let events = f.inbox();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "timer_fired");
    assert_eq!(events[0].payload["missed_fires"], 4);
    let wake = f.wake("t1");
    assert_eq!(
        (wake.state.as_str(), wake.next_due_ms, wake.missed_fires),
        ("scheduled", Some(360_000), 4)
    );
    assert!(f.wakes(Operation::FireWakes { now: 359_999 }).is_empty());
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: events[0].sequence,
        handled: true,
        now: 359_999,
        reader: None,
    });
    f.wakes(Operation::FireWakes { now: 360_000 });
    assert_eq!(f.inbox().len(), 2);
    assert!(f
        .task()
        .obligations
        .iter()
        .any(|o| o.id == "t1" && o.status == "open"));
}

#[test]
fn a03_process_exit_and_loss_rewake_the_waiting_task() {
    for (code, kind, status) in [
        (Some(0), "source_completed", "settling"),
        (Some(2), "source_lost", "failed"),
        (None, "source_lost", "failed"),
    ] {
        let f = Fixture::new();
        f.create("p1", "process", None, None);
        assert_eq!(f.task().obligations[0].dispatch_state, "intent");
        f.wakes(Operation::ProcessStarted {
            id: "p1".into(),
            pid: 4242,
            now: 15,
        });
        let wake = f.wake("p1");
        assert_eq!(
            (wake.state.as_str(), wake.pid, wake.verified_at_ms),
            ("running", Some(4242), Some(15))
        );
        f.wait_on(&["p1"]);
        f.wakes(Operation::ProcessMatched {
            id: "p1".into(),
            line: "server ready".into(),
            now: 40,
        });
        f.wakes(Operation::ProcessMatched {
            id: "p1".into(),
            line: "server ready again".into(),
            now: 41,
        });
        f.wakes(Operation::ProcessExited {
            id: "p1".into(),
            exit_code: code,
            tail: "tail".into(),
            now: 50,
        });
        f.wakes(Operation::ProcessExited {
            id: "p1".into(),
            exit_code: code,
            tail: "tail".into(),
            now: 51,
        });
        let events = f.inbox();
        assert_eq!(
            events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            vec!["process_output_matched", kind]
        );
        assert_eq!(
            events[1].payload["public_answer"]["process_lost"],
            code.is_none()
        );
        assert_eq!(f.task().obligations[0].status, status);
        assert_eq!(
            f.wake("p1").state,
            if code.is_some() { "exited" } else { "lost" }
        );
    }
}

#[test]
fn a03_owning_turn_cancels_a_wake_and_can_then_finish() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), Some(60_000));
    assert!(f
        .store
        .agent_lifecycle(Operation::CancelWake {
            id: "t1".into(),
            task: "p".into(),
            prompt: Some("other".into()),
            pending: false
        })
        .is_err());
    assert!(f
        .store
        .agent_lifecycle(Operation::CancelWake {
            id: "t1".into(),
            task: "p".into(),
            prompt: None,
            pending: false
        })
        .is_err());
    f.wakes(Operation::CancelWake {
        id: "t1".into(),
        task: "p".into(),
        prompt: Some("p".into()),
        pending: false,
    });
    assert_eq!(f.wake("t1").state, "cancelled");
    assert!(f.wakes(Operation::FireWakes { now: 5_000 }).is_empty());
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

// MP-08 / MP-10 / MP-11: a turn that cancels its own timer already knows; the
// resulting source_lost receipt must not stay an unhandled item for the
// completion assessment (a real parent was blocked after one such receipt).
#[test]
fn a03_owning_turn_cancelling_its_own_wake_leaves_no_unhandled_receipt() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), Some(60_000));
    f.wakes(Operation::CancelWake {
        id: "t1".into(),
        task: "p".into(),
        prompt: Some("p".into()),
        pending: false,
    });
    let pending = f
        .inbox()
        .into_iter()
        .filter(|e| {
            e.source_id == "t1" && !matches!(e.state.as_str(), "handled" | "cancelled" | "expired")
        })
        .count();
    assert_eq!(pending, 0, "{:?}", f.inbox());
}

#[test]
fn a03_task_cancellation_settles_due_wakes_without_firing() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    assert!(f.wakes(Operation::FireWakes { now: 5_000 }).is_empty());
    assert_eq!(f.wake("t1").state, "cancelled");
    assert_eq!(f.task().obligations[0].status, "cancelled");
    assert!(f.inbox().iter().all(|e| e.kind != "source_completed"));
}

#[test]
fn a03_wake_creation_is_bounded_and_bound_to_the_current_turn() {
    let f = Fixture::new();
    let mut bad = f.create("t0", "timer", Some(1_000), None);
    bad.id = "t-bad".into();
    bad.registration_id = "completion-t-bad".into();
    bad.next_due_ms = Some(5);
    assert!(
        f.store
            .agent_lifecycle(Operation::CreateWake {
                task: "p".into(),
                prompt: "p".into(),
                wake: bad.clone()
            })
            .is_err(),
        "past due"
    );
    bad.next_due_ms = Some(1_000);
    assert!(
        f.store
            .agent_lifecycle(Operation::CreateWake {
                task: "p".into(),
                prompt: "stale".into(),
                wake: bad
            })
            .is_err(),
        "stale turn"
    );
    for i in 1..super::wakes::MAX_ACTIVE_WAKES {
        f.create(&format!("t{i}"), "timer", Some(1_000), None);
    }
    let mut over = f.wake("t0");
    over.id = "over".into();
    over.registration_id = "completion-over".into();
    assert!(f
        .store
        .agent_lifecycle(Operation::CreateWake {
            task: "p".into(),
            prompt: "p".into(),
            wake: over
        })
        .is_err());
}

// MP-09: real abrupt-restart drill exposed this old-progress/new-admission race.
#[test]
fn a03_overdue_wake_cold_admission_has_a_bounded_clock_without_fake_progress() {
    let f = Fixture::new();
    f.create("process", "process", None, None);
    f.wait_on(&["process"]);
    f.apply(Operation::ProcessExited {
        id: "process".into(),
        exit_code: None,
        tail: "process_lost".into(),
        now: 300_000,
    });
    let event = f.inbox().remove(0);
    let progress_before_admission = f.task().last_progress_at_ms;
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: event.sequence,
        prompt: "fresh-wake".into(),
        target: None,
        run: None,
        now: 300_001,
        work: None,
        through: 0,
    });
    let task = f.task();
    assert!(lacks_live_executor(&task, 300_002, false, false));
    assert!(f
        .store
        .agent_has_live_wake_admission(&task, || 300_002)
        .unwrap());
    assert!(!f
        .store
        .agent_has_live_wake_admission(&task, || 300_001 + DELIVERY_TIMEOUT_MS)
        .unwrap());
    assert_eq!(task.last_progress_at_ms, progress_before_admission);
    let mut wrong = task.clone();
    wrong.pending_prompt_id = Some("unrelated".into());
    assert!(!f
        .store
        .agent_has_live_wake_admission(&wrong, || 300_002)
        .unwrap());
    let mut foreign = task.clone();
    foreign.room_id = "foreign".into();
    assert!(!f
        .store
        .agent_has_live_wake_admission(&foreign, || 300_002)
        .unwrap());
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "fresh-wake".into(),
        run: None,
        now: 300_003,
    });
    let promoted = f.task();
    assert_eq!(promoted.prompt_id, "fresh-wake");
    assert!(promoted.pending_prompt_id.is_none());
    assert_eq!(promoted.last_progress_at_ms, progress_before_admission);
    assert!(
        f.store
            .agent_has_live_wake_admission(&promoted, || 300_004)
            .unwrap(),
        "promoting the exact wake prompt is admission, not an abandoned executor"
    );
    assert!(!f
        .store
        .agent_has_live_wake_admission(&promoted, || 300_001 + DELIVERY_TIMEOUT_MS)
        .unwrap());
    let mut unrelated = promoted;
    unrelated.prompt_id = "unrelated".into();
    assert!(!f
        .store
        .agent_has_live_wake_admission(&unrelated, || 300_004)
        .unwrap());
}

// MP-09/MP-11: a long-lived inbox must retain the exact new admission witness.
#[test]
fn a03_wake_admission_survives_more_than_one_page_of_handled_history() {
    let f = Fixture::new();
    f.create("process", "process", None, None);
    f.wait_on(&["process"]);
    for index in 0..128 {
        let Outcome::Event(event) = f.apply(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: "room".into(),
            agent_id: "agent".into(),
            source_id: "history".into(),
            occurrence_id: format!("handled-{index}"),
            kind: "message".into(),
            payload: serde_json::json!({}),
            urgent: false,
            reply_requested: false,
            state: "pending".into(),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        })) else {
            panic!("expected historical event")
        };
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            handled: true,
            now: 100,
            reader: None,
        });
    }
    f.apply(Operation::ProcessExited {
        id: "process".into(),
        exit_code: None,
        tail: "process_lost".into(),
        now: 300_000,
    });
    let event = f.store.agent_inbox("room", "agent", 128).unwrap().remove(0);
    assert!(event.sequence > 128);
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence: event.sequence,
        prompt: "fresh-wake".into(),
        target: None,
        run: None,
        now: 300_001,
        work: None,
        through: 0,
    });
    assert!(
        f.store
            .agent_has_live_wake_admission(&f.task(), || 300_002)
            .unwrap(),
        "handled inbox history must not hide the exact new wake admission"
    );
}

#[test]
fn recurring_timer_ack_only_passes_keep_running_after_six_wakes() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(60_000), Some(60_000));
    f.wait_on(&["t1"]);
    // Each real timer fire admits a turn that only acknowledges it and waits again.
    for n in 1..=6u64 {
        let now = n * 60_000;
        assert_eq!(f.wakes(Operation::FireWakes { now }).len(), 1);
        let e = f.inbox().pop().unwrap();
        assert_eq!(e.kind, "timer_fired");
        let prompt = format!("check-in-{n}");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            prompt: prompt.clone(),
            target: None,
            run: Some("run".into()),
            now: now + 1,
            work: None,
            through: 0,
        });
        let bind_run = |now| Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: prompt.clone(),
            run: Some("run".into()),
            now,
        };
        f.apply(bind_run(now + 2));
        f.apply(Operation::BindSubmission {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            prompt: prompt.clone(),
            target: None,
            run: "run".into(),
            submit_epoch: 1,
            before_send: true,
            now: now + 3,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            state: "accepted".into(),
            now: now + 4,
        });
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            handled: true,
            now: now + 5,
            reader: None,
        });
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: prompt.clone(),
            registrations: vec!["completion-t1".into()],
            cursor: e.sequence,
            deadline: Some(10_000_000),
            reason: "next check-in".into(),
            now: now + 6,
        });
        if n == 2 {
            // The restored provider yielded before the successor finished
            // binding this already-running turn during restart recovery.
            let accepted_wait = f.task().wait.unwrap();
            f.apply(bind_run(now + 7));
            assert_eq!(f.task().wait, Some(accepted_wait));
        }
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "agent".into(),
            prompt,
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: now + 8,
        });
        assert_eq!(
            f.task().state,
            ExecutionState::Waiting,
            "timer pass {n} must remain live without owner intervention"
        );
    }
    assert_eq!(f.wakes(Operation::FireWakes { now: 420_000 }).len(), 1);
    assert_eq!(f.wake("t1").fire_count, 7);
}

#[test]
fn a03_cancellation_is_not_recorded_as_a_fire() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    f.apply(Operation::FireWakes { now: 5_000 });
    let wake = f.wake("t1");
    assert_eq!(wake.state, "cancelled");
    assert_eq!(
        (wake.fire_count, wake.last_fired_at_ms, wake.last_sequence),
        (0, None, None),
        "a timer that never fired shows no fire"
    );
    assert!(f.store.agent_wake_receipts(None, None).unwrap().is_empty());
}

#[test]
fn a03_teardown_retires_wakes_without_owner_authority() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), Some(60_000));
    f.create("process", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "process".into(),
        pid: 42,
        now: 20,
    });
    f.wait_on(&["t1", "process"]);
    // A Sweep/Settle-admitted task has no owner; owner cancellation refuses it.
    f.apply(Operation::Begin {
        owner: String::new(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "unowned".into(),
        run: None,
        now: 25,
    });
    let retired = f.wakes(Operation::RetireWakes {
        room: "room".into(),
        agent: Some("agent".into()),
        now: 30,
        deadline: false,
    });
    assert_eq!(retired.len(), 2);
    assert_eq!(f.wake("t1").state, "cancelled");
    assert_eq!(
        f.wake("process").state,
        "cancelling",
        "a process settles only on its physical exit"
    );
    assert!(f.wakes(Operation::FireWakes { now: 120_000 }).is_empty());
    f.apply(Operation::ProcessExited {
        id: "process".into(),
        exit_code: Some(143),
        tail: String::new(),
        now: 40,
    });
    assert_eq!(f.wake("process").state, "cancelled");
    // The removed recipient keeps no work for the delivery sweep to retry.
    let tasks = f.store.agent_tasks(Some("room"), Some("agent")).unwrap();
    assert!(tasks.iter().all(|t| t.state == ExecutionState::Cancelled));
    assert!(f.inbox().iter().all(|e| e.state != "pending"));
    assert!(f.store.agent_pending_inbox_recipients().unwrap().is_empty());
}

#[test]
fn a03_teardown_settles_inflight_submitting_delivery_before_timeout() {
    teardown_settles_inflight_deliveries("submitting");
}

#[test]
fn a03_teardown_settles_inflight_uncertain_delivery_before_timeout() {
    teardown_settles_inflight_deliveries("uncertain");
}

fn teardown_settles_inflight_deliveries(state: &str) {
    for agent in [Some("agent"), None] {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), Some(60_000));
        f.wait_on(&["t1"]);
        f.apply(Operation::FireWakes { now: 1_000 });
        let sequence = f.inbox()[0].sequence;
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence,
            prompt: "wake-prompt".into(),
            target: None,
            run: Some("wake-run".into()),
            now: 1_001,
            work: None,
            through: 0,
        });
        if state == "uncertain" {
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "agent".into(),
                sequence,
                state: state.into(),
                now: 1_002,
            });
        }
        assert_eq!(f.inbox()[0].state, state);
        // Agent removal leaves peers alone; Room teardown leaves other Rooms alone.
        for (room, recipient) in [("room", "peer"), ("other-room", "agent")] {
            f.apply(Operation::Occur(occurrence(
                room,
                recipient,
                "source",
                "control",
                "message",
                serde_json::json!({}),
            )));
        }
        for _ in 0..2 {
            f.apply(Operation::RetireWakes {
                room: "room".into(),
                agent: agent.map(str::to_owned),
                now: 2_000 + DELIVERY_TIMEOUT_MS,
                deadline: false,
            });
        }
        f.apply(Operation::Sweep {
            now: 3_000 + 2 * DELIVERY_TIMEOUT_MS,
            vault_wait_recipients: Vec::new(),
            busy_recipients: vec![],
            held_work: Vec::new(),
        });
        assert!(
            f.store
                .agent_tasks(Some("room"), Some("agent"))
                .unwrap()
                .iter()
                .all(|t| t.state == ExecutionState::Cancelled),
            "teardown of {state} must not produce a new Blocked delivery task"
        );
        assert_eq!(f.inbox()[0].state, "expired");
        assert_eq!(f.wake("t1").last_delivery.as_deref(), Some("expired"));
        let receipts = f.store.agent_wake_receipts(None, None).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].delivery, "expired");
        assert!(receipts[0].delivered_at_ms.is_none());
        assert!(receipts[0].acknowledged_at_ms.is_none());
        for state in ["accepted", "rejected", "uncertain"] {
            assert!(f
                .store
                .agent_lifecycle(Operation::Receipt {
                    room: "room".into(),
                    agent: "agent".into(),
                    sequence,
                    state: state.into(),
                    now: 4_000 + 2 * DELIVERY_TIMEOUT_MS,
                })
                .is_err());
        }
        let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
        assert_eq!(
            reopened.agent_inbox("room", "agent", 0).unwrap()[0].state,
            "expired"
        );
        assert_eq!(
            reopened.agent_inbox("room", "peer", 0).unwrap()[0].state,
            if agent.is_some() {
                "pending"
            } else {
                "expired"
            }
        );
        assert_eq!(
            reopened.agent_inbox("other-room", "agent", 0).unwrap()[0].state,
            "pending"
        );
    }
}

#[test]
fn a03_wake_history_and_receipts_are_bounded() {
    let f = Fixture::new();
    f.create("interval", "timer", Some(60_000), Some(60_000));
    for n in 1..=100u64 {
        f.apply(Operation::FireWakes { now: n * 60_000 });
        let e = f.inbox().pop().unwrap();
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            handled: true,
            now: n * 60_000 + 1,
            reader: None,
        });
    }
    let receipts = f.store.agent_wake_receipts(None, None).unwrap();
    assert!(receipts.len() <= 64, "{} receipts retained", receipts.len());
    assert_eq!(
        receipts.last().map(|r| r.sequence),
        f.wake("interval").last_sequence,
        "the newest receipt is kept"
    );
    for n in 0..100 {
        let id = format!("finished-{n}");
        f.create(&id, "process", None, None);
        f.apply(Operation::ProcessExited {
            id: id.clone(),
            exit_code: None,
            tail: String::new(),
            now: 50,
        });
        // History retention is independent of the outstanding source budget.
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: f.wake(&id).last_sequence.unwrap(),
            handled: true,
            now: 51,
            reader: None,
        });
    }
    let wakes = f.store.agent_wakes(None, None).unwrap();
    assert!(
        wakes.len() <= 66,
        "finished wakes are bounded per agent, {} retained",
        wakes.len()
    );
    assert!(
        wakes.iter().any(|w| w.id == "interval"),
        "armed wakes are kept"
    );
    assert!(wakes.iter().any(|w| w.id == "finished-99"));
}

// MP-09/MP-11 secrev-d F1: a timer cannot fill its own inbox without ACKs.
#[test]
fn security_f1_one_shot_admission_bounds_unhandled_fires() {
    let f = Fixture::new();
    for n in 0..32 {
        f.create(&format!("flood-{n}"), "timer", Some(1000), None);
        f.apply(Operation::FireWakes { now: 1000 });
    }
    let mut wake = f.wake("flood-31");
    wake.id = "overflow".into();
    wake.registration_id = "completion-overflow".into();
    wake.next_due_ms = Some(2000);
    let result = f.store.agent_lifecycle(Operation::CreateWake {
        task: "p".into(),
        prompt: "p".into(),
        wake,
    });
    assert!(
        result.is_err(),
        "unhandled fires must reserve wake capacity"
    );
}

#[test]
fn security_f1_recurring_fire_coalesces_until_handled() {
    let f = Fixture::new();
    f.create("recurring", "timer", Some(1000), Some(60000));
    f.apply(Operation::FireWakes { now: 1000 });
    f.apply(Operation::FireWakes { now: 181000 });
    assert_eq!(
        f.inbox().len(),
        1,
        "one unhandled occurrence per recurring source"
    );
    let seq = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: seq,
        handled: true,
        now: 181001,
        reader: None,
    });
    // Row 619: the intervals due while it was queued counted on it; reading it fires nothing
    // late, and the next fire comes at its own time.
    f.apply(Operation::FireWakes { now: 181002 });
    assert_eq!(f.wake("recurring").fire_count, 1);
    assert_eq!(f.wake("recurring").missed_fires, 3);
    f.apply(Operation::FireWakes { now: 241000 });
    assert_eq!(f.wake("recurring").fire_count, 2);
}

#[test]
fn security_f1_full_recipient_does_not_stop_peer_timers() {
    let f = Fixture::new();
    let mut peer = f.create("healthy", "timer", Some(1000), None);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "other-room".into(),
        agent: "peer".into(),
        prompt: "peer-turn".into(),
        run: Some("peer-run".into()),
        now: 1,
    });
    peer.id = "peer-wake".into();
    peer.task_id = "peer-turn".into();
    peer.room_id = "other-room".into();
    peer.agent_id = "peer".into();
    peer.registration_id = "completion-peer-wake".into();
    f.apply(Operation::CreateWake {
        task: "peer-turn".into(),
        prompt: "peer-turn".into(),
        wake: peer,
    });
    for n in 0..1024 {
        f.apply(Operation::Occur(occurrence(
            "room",
            "agent",
            "sender",
            &n.to_string(),
            "message",
            serde_json::json!({}),
        )));
    }
    let result = f.store.agent_lifecycle(Operation::FireWakes { now: 1000 });
    assert!(
        result.is_ok(),
        "one recipient must not roll back all timers: {result:?}"
    );
    let peer = f
        .store
        .agent_wakes(Some("other-room"), Some("peer"))
        .unwrap();
    assert_eq!(peer[0].state, "fired");
    // #914 may bypass the message cap for derived events. Until its shared
    // policy lands, #925 retains the blocked occurrence for retry. Both paths
    // must keep the occurrence, never silently lose it or stop peer timers.
    let own = f.wake("healthy");
    assert!(
        (own.state == "scheduled" && own.fire_count == 0 && own.next_due_ms == Some(1000))
            || (own.state == "fired" && own.fire_count == 1 && own.last_sequence.is_some()),
        "full recipient must retain a retryable or committed occurrence: {own:?}"
    );
    let oldest = f.inbox()[0].sequence;
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "agent".into(),
        sequence: oldest,
        handled: true,
        now: 1001,
        reader: None,
    });
    f.apply(Operation::FireWakes { now: 1002 });
    assert_eq!(f.wake("healthy").state, "fired");
    assert_eq!(
        f.wake("healthy").fire_count,
        1,
        "retry cannot duplicate the occurrence"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: canonical room workflow admission
// and legacy persisted admission both get a completion registration.
#[test]
fn a03_workflow_run_receipt_admits_a_live_completion_registration() {
    for kind in ["workflow", "workflow_run"] {
        let f = Fixture::new();
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "workflow-obligation".into(),
            kind: kind.into(),
            resource: Some("workflow-run".into()),
            now: 10,
        });
        f.apply(Operation::DispatchReceipt {
            id: "workflow-obligation".into(),
            accepted: true,
            resource: Some("workflow-run".into()),
        });
        let regs = f.store.agent_registrations("p").unwrap();
        assert!(
            regs.iter().any(|r| r.source_id == "workflow-run" && r.live),
            "{kind} must admit its completion source"
        );
    }
}

// MP-08/MP-10/MP-11 A10: a late retry cannot adopt or relaunch another source.
#[test]
fn leased_process_receipts_pin_birth_lease_and_terminal_outcome() {
    let f = Fixture::new();
    let wake = f.create("leased-source", "process", None, None);
    let intent = LeasedProcessReceipt {
        job: None,
        binding: LeasedProcessBinding {
            worker_kernel_id: "worker".into(),
            worker_machine_id: "machine".into(),
            execution_lease_id: "lease".into(),
            leased_agent_id: "leased".into(),
            home_prompt_id: "p".into(),
            worker_provider_run_id: "run".into(),
        },
        wake,
        command_digest: "command".into(),
        worker_boot_id: "boot".into(),
        process_start_ticks: None,
        matched_line: None,
        output_tail: String::new(),
        revision: 1,
        backing_room: "backing".into(),
        backing_agent: "executor".into(),
    };
    f.apply(Operation::LeasedProcess(LeasedProcessMutation::Intent(
        intent.clone(),
    )));
    let mut running = intent.clone();
    running.wake.pid = Some(200);
    running.process_start_ticks = Some(10);
    running.wake.state = "running".into();
    f.apply(Operation::LeasedProcess(LeasedProcessMutation::Update {
        id: running.wake.id.clone(),
        expected_revision: 1,
        receipt: running.clone(),
    }));
    f.apply(Operation::LeasedProcess(LeasedProcessMutation::Intent(
        intent.clone(),
    )));
    let current = f
        .store
        .leased_process_receipt(&intent.wake.id)
        .unwrap()
        .unwrap();
    assert_eq!(current.wake.pid, Some(200));
    assert_eq!(current.revision, 2);
    let mut forged = intent.clone();
    forged.binding.execution_lease_id = "replacement".into();
    assert!(f
        .store
        .agent_lifecycle(Operation::LeasedProcess(LeasedProcessMutation::Intent(
            forged
        )))
        .is_err());
    let mut forged = current.clone();
    forged.wake.pid = Some(201);
    assert!(f
        .store
        .agent_lifecycle(Operation::LeasedProcess(LeasedProcessMutation::Update {
            id: intent.wake.id.clone(),
            expected_revision: 2,
            receipt: forged
        }))
        .is_err());
    assert!(f
        .store
        .agent_lifecycle(Operation::LeasedProcess(LeasedProcessMutation::Update {
            id: intent.wake.id.clone(),
            expected_revision: 1,
            receipt: current.clone()
        }))
        .is_err());
    let mut lost = current;
    lost.wake.state = "lost".into();
    lost.output_tail = "worker source lost".into();
    f.apply(Operation::LeasedProcess(LeasedProcessMutation::Update {
        id: intent.wake.id.clone(),
        expected_revision: 2,
        receipt: lost,
    }));
    f.apply(Operation::LeasedProcess(LeasedProcessMutation::Intent(
        intent.clone(),
    )));
    assert_eq!(
        f.store
            .leased_process_receipt(&intent.wake.id)
            .unwrap()
            .unwrap()
            .wake
            .state,
        "lost"
    );
    assert_eq!(
        f.store.agent_tasks(None, None).unwrap().len(),
        1,
        "execution receipts do not add task authority"
    );
}

// MP-08/MP-10/MP-11 A10: late confirmation is limited to the retained leased source.
#[test]
fn leased_wait_confirms_its_original_launch_without_granting_local_start_authority() {
    let f = Fixture::new();
    let local = f.create("local-source", "process", None, None);
    let mut leased = local.clone();
    leased.id = "remote-source".into();
    leased.registration_id = "completion-remote-source".into();
    let binding = LeasedProcessBinding {
        worker_kernel_id: "worker".into(),
        worker_machine_id: "machine".into(),
        execution_lease_id: "lease".into(),
        leased_agent_id: "leased".into(),
        home_prompt_id: "p".into(),
        worker_provider_run_id: "run".into(),
    };
    f.apply(Operation::CreateLeasedWake {
        task: "p".into(),
        prompt: "p".into(),
        wake: leased.clone(),
        binding,
    });
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec![local.registration_id, leased.registration_id],
        cursor: 0,
        deadline: Some(1000),
        reason: "both original sources".into(),
        now: 20,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 21,
    });
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert!(f
        .store
        .agent_lifecycle(Operation::ProcessStarted {
            id: local.id,
            pid: 200,
            now: 22
        })
        .is_err());
    f.apply(Operation::ProcessStarted {
        id: leased.id.clone(),
        pid: 201,
        now: 22,
    });
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(f.wake(&leased.id).state, "running");
}

// MP-08 / MP-09 / MP-10 / MP-11 A10: a blocked loss ACK remains reconcilable
// after an explicit owner Resume without replaying delivery or progress.
#[test]
fn a10_owner_resume_reconciles_already_handled_source_loss_once() {
    let f = Fixture::new();
    f.create("lost-process", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "lost-process".into(),
        pid: 4242,
        now: 15,
    });
    f.wait_on(&["lost-process"]);
    f.apply(Operation::ProcessExited {
        id: "lost-process".into(),
        exit_code: None,
        tail: String::new(),
        now: 50,
    });
    let sequence = f.inbox().last().unwrap().sequence;
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "agent".into(),
        sequence,
        prompt: "loss-turn".into(),
        target: None,
        run: None,
        now: 50,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "agent".into(),
        sequence,
        state: "accepted".into(),
        now: 50,
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "loss-turn".into(),
        run: Some("run".into()),
        now: 50,
    });
    assert_eq!(
        f.task().task_id,
        "p",
        "loss delivery continues the original task"
    );
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "loss-turn".into(),
        reason: "Original process is gone; owner must resume".into(),
    });
    let ack = |now| {
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence,
            handled: true,
            now,
            reader: None,
        })
    };
    ack(51);
    let blocked = f.task();
    assert_eq!(blocked.state, ExecutionState::Blocked);
    assert_eq!(blocked.obligations[0].status, "failed");
    assert_eq!(f.inbox().last().unwrap().state, "handled");
    ack(52);
    assert_eq!(
        f.task(),
        blocked,
        "ACK cannot bypass the owner's blocked decision"
    );
    f.apply(Operation::OwnerResponse {
        task: "p".into(),
        revision: blocked.blocked_revision,
        resume: true,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
        now: 60,
    });
    let resumed = f.task();
    assert_eq!(resumed.state, ExecutionState::Working);
    ack(61);
    let reconciled = f.task();
    assert_eq!(
        reconciled.obligations[0].status, "satisfied",
        "the already-handled loss must remain reconcilable after owner Resume"
    );
    ack(62);
    assert_eq!(
        f.task(),
        reconciled,
        "duplicate ACK cannot manufacture progress"
    );
    assert_eq!(
        f.wake("lost-process").state,
        "lost",
        "never relaunch the lost source"
    );
    let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        reopened.agent_tasks(Some("room"), Some("agent")).unwrap()[0],
        reconciled
    );
}

/// MP-08 / MP-09 / MP-10 / MP-11 A03: the same contract through the generic
/// wake driver interface (`ArmWake`, `WakeVerified`, `WakeOccurred`), with a
/// `test` driver kind standing in for a terminal or watcher source.
mod driver_sources {
    use super::*;

    fn exited(id: String, code: Option<i32>, tail: impl std::fmt::Display, now: u64) -> Operation {
        Operation::WakeOccurred {
            occurrence: format!("{id}-exit"),
            id,
            kind: "test_exited".into(),
            payload: serde_json::json!({"exit_code": code, "output_tail": tail.to_string()}),
            summary: None,
            end: Some(match code {
                Some(0) => WakeEnd::Succeeded,
                Some(_) => WakeEnd::Failed,
                None => WakeEnd::Lost,
            }),
            now,
        }
    }
    fn matched(id: String, line: &str, now: u64) -> Operation {
        Operation::WakeOccurred {
            occurrence: format!("{id}-match"),
            id,
            kind: "test_matched".into(),
            payload: serde_json::json!({"line": line}),
            summary: None,
            end: None,
            now,
        }
    }
    struct Fixture {
        root: std::path::PathBuf,
        store: DurableKernelStateStore,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("chariox-am3-tests-{:032x}", rand::random::<u128>()));
            std::fs::create_dir(&root).unwrap();
            let store = DurableKernelStateStore::open_owned(root.join("state.sqlite")).unwrap();
            let f = Self { root, store };
            f.apply(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: "agent".into(),
                prompt: "p".into(),
                run: Some("run".into()),
                now: 1,
            });
            f
        }
        fn apply(&self, op: Operation) -> Outcome {
            self.store.agent_lifecycle(op).unwrap()
        }
        fn wakes(&self, op: Operation) -> Vec<AgentWake> {
            match self.apply(op) {
                Outcome::Wakes(w) => w,
                other => panic!("unexpected {other:?}"),
            }
        }
        fn task(&self) -> AgentTaskExecution {
            self.store
                .agent_tasks(Some("room"), Some("agent"))
                .unwrap()
                .remove(0)
        }
        fn wake(&self, id: &str) -> AgentWake {
            self.store
                .agent_wakes(Some("room"), Some("agent"))
                .unwrap()
                .into_iter()
                .find(|w| w.id == id)
                .unwrap()
        }
        fn create(
            &self,
            id: &str,
            kind: &str,
            due: Option<u64>,
            interval: Option<u64>,
        ) -> AgentWake {
            self.wakes(Operation::ArmWake {
                task: "p".into(),
                prompt: "p".into(),
                wake: Box::new(AgentWake {
                    id: id.into(),
                    task_id: "p".into(),
                    room_id: "room".into(),
                    agent_id: "agent".into(),
                    registration_id: format!("completion-{id}"),
                    kind: if kind == "timer" { "timer" } else { "test" }.into(),
                    label: format!("{kind} {id}"),
                    state: if kind == "timer" {
                        "scheduled"
                    } else {
                        "starting"
                    }
                    .into(),
                    created_at_ms: 10,
                    verified_at_ms: Some(10),
                    next_due_ms: due,
                    interval_ms: interval,
                    command: vec![],
                    match_text: None,
                    matched_at_ms: None,
                    pid: None,
                    exit_code: None,
                    summary: format!("{kind} {id}"),
                    detail: serde_json::Value::Null,
                    fire_count: 0,
                    missed_fires: 0,
                    last_fired_at_ms: None,
                    last_sequence: None,
                    last_delivery: None,
                    last_delivered_at_ms: None,
                    last_acknowledged_at_ms: None,
                    alerted_sequence: None,
                }),
            })
            .remove(0)
        }
        fn wait_on(&self, ids: &[&str]) {
            self.apply(Operation::Yield {
                task: "p".into(),
                prompt: "p".into(),
                registrations: ids.iter().map(|id| format!("completion-{id}")).collect(),
                cursor: 0,
                deadline: Some(10_000_000),
                reason: "wake".into(),
                now: 20,
            });
            self.apply(Operation::Settle {
                room: "room".into(),
                agent: "agent".into(),
                prompt: "p".into(),
                run: "run".into(),
                has_answer: true,
                cancelled: false,
                now: 30,
            });
            assert_eq!(self.task().state, ExecutionState::Waiting);
        }
        fn inbox(&self) -> Vec<InboxEvent> {
            self.store.agent_inbox("room", "agent", 0).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    // MP-08 / MP-09 / MP-10 / MP-11: a new user turn remains a separate task,
    // but may explicitly cancel this same agent's retained watcher.
    #[test]
    fn a03_successor_turn_cancels_waiting_watch_without_transferring_ownership() {
        let f = Fixture::new();
        f.create("process", "process", None, None);
        f.apply(Operation::WakeVerified {
            id: "process".into(),
            now: 20,
        });
        f.wait_on(&["process"]);
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "cancel-turn".into(),
            run: Some("run".into()),
            now: 40,
        });
        f.apply(Operation::CancelWake {
            id: "process".into(),
            task: "cancel-turn".into(),
            prompt: Some("cancel-turn".into()),
            pending: true,
        });
        assert_eq!(f.wake("process").state, "cancelling");
        assert_eq!(f.wake("process").task_id, "p");
        assert_eq!(f.task().obligations[0].status, "open");
        f.apply(exited("process".into(), Some(143), String::new(), 50));
        assert_eq!(f.wake("process").state, "cancelled");
        assert_eq!(f.task().obligations[0].status, "cancelled");
        assert!(f
            .inbox()
            .iter()
            .any(|e| e.kind == "source_lost" && e.payload["task_id"] == "p"));
    }

    #[test]
    fn a03_successor_timer_cancellation_wakes_original_wait() {
        let f = Fixture::new();
        f.create("timer", "timer", Some(1_000), Some(60_000));
        f.wait_on(&["timer"]);
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "cancel-turn".into(),
            run: Some("run".into()),
            now: 40,
        });
        f.apply(Operation::CancelWake {
            id: "timer".into(),
            task: "cancel-turn".into(),
            prompt: Some("cancel-turn".into()),
            pending: false,
        });
        assert_eq!(f.wake("timer").state, "cancelled");
        assert!(f
            .inbox()
            .iter()
            .any(|e| e.kind == "source_lost" && e.payload["task_id"] == "p"));
        f.apply(Operation::FireWakes { now: 100_000 });
        assert_eq!(f.wake("timer").fire_count, 0);
    }

    #[test]
    fn a03_successor_cancel_rejects_foreign_room_agent_owner_and_stale_turn() {
        for (room, agent, owner, prompt) in [
            ("foreign", "agent", "owner", "cancel-turn"),
            ("room", "other", "owner", "cancel-turn"),
            ("room", "agent", "foreign", "cancel-turn"),
            ("room", "agent", "owner", "stale"),
        ] {
            let f = Fixture::new();
            f.create("timer", "timer", Some(1_000), None);
            f.wait_on(&["timer"]);
            f.apply(Operation::Begin {
                owner: owner.into(),
                room: room.into(),
                agent: agent.into(),
                prompt: "cancel-turn".into(),
                run: Some("run".into()),
                now: 40,
            });
            assert!(f
                .store
                .agent_lifecycle(Operation::CancelWake {
                    id: "timer".into(),
                    task: "cancel-turn".into(),
                    prompt: Some(prompt.into()),
                    pending: false
                })
                .is_err());
            assert_eq!(f.wake("timer").state, "scheduled");
        }
    }

    #[test]
    fn a03_owner_resume_delivery_cannot_create_a_second_task_before_continuation() {
        let f = Fixture::new();
        f.create("timer", "timer", Some(1_000), Some(60_000));
        f.apply(Operation::FireWakes { now: 1_000 });
        f.apply(Operation::Block {
            task: "p".into(),
            prompt: "p".into(),
            reason: "owner action".into(),
        });
        let revision = f.task().blocked_revision;
        let sequence = f.inbox()[0].sequence;
        f.apply(Operation::OwnerResponse {
            task: "p".into(),
            revision,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: 1_001,
        });
        let resumed = f.task();
        let continuation = resumed.pending_prompt_id.clone().unwrap();
        let attempt = || Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence,
            prompt: "event-turn".into(),
            target: None,
            run: None,
            now: 1_002,
            work: None,
            through: 0,
        };
        assert!(
            f.store.agent_lifecycle(attempt()).is_err(),
            "an event must not overtake the owner continuation"
        );
        assert_eq!(f.inbox()[0].state, "pending");
        assert_eq!(f.task(), resumed);
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: continuation.clone(),
            run: Some("run".into()),
            now: 1_003,
        });
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: continuation.clone(),
            registrations: vec!["completion-timer".into()],
            cursor: 0,
            deadline: Some(100_000),
            reason: "resume waiting".into(),
            now: 1_004,
        });
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "agent".into(),
            prompt: continuation,
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: 1_005,
        });
        f.apply(attempt());
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "event-turn".into(),
            run: Some("run".into()),
            now: 1_006,
        });
        assert_eq!(f.task().task_id, "p");
        assert_eq!(f.task().prompt_id, "event-turn");
        assert_eq!(
            f.store
                .agent_tasks(Some("room"), Some("agent"))
                .unwrap()
                .len(),
            1
        );
        f.apply(Operation::CancelWake {
            id: "timer".into(),
            task: "p".into(),
            prompt: Some("event-turn".into()),
            pending: false,
        });
        assert_eq!(f.wake("timer").state, "cancelled");
    }

    #[test]
    fn a03_interval_keeps_receipts_when_an_earlier_fire_is_acknowledged_late() {
        let f = Fixture::new();
        f.create("interval", "timer", Some(1_000), Some(60_000));
        f.wait_on(&["interval"]);
        f.apply(Operation::FireWakes { now: 1_000 });
        let first = f.inbox()[0].sequence;
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: first,
            handled: true,
            now: 60_000,
            reader: None,
        });
        f.apply(Operation::FireWakes { now: 61_000 });
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: first,
            handled: true,
            now: 62_000,
            reader: None,
        });
        let db = f.store.lock_connection("test.wake.receipts").unwrap();
        let receipts: Result<(i64, bool), _> = db.query_row(
            "SELECT count(*),max(CASE WHEN sequence=?1 THEN json_extract(payload,'$.acknowledged_at_ms') IS NOT NULL ELSE 0 END) FROM agent_wake_receipts WHERE wake_id='interval'",
            [first as i64], |r| Ok((r.get(0)?, r.get(1)?)));
        assert_eq!(
            receipts.unwrap(),
            (2, true),
            "each fire retains its own receipt across later fires"
        );
        drop(db);
        assert!(
            f.wake("interval").last_acknowledged_at_ms.is_none(),
            "the earlier ACK must not acknowledge the later fire"
        );
    }

    #[test]
    fn a03_process_cancel_waits_for_physical_exit_receipt() {
        let f = Fixture::new();
        f.create("process", "process", None, None);
        f.apply(Operation::WakeVerified {
            id: "process".into(),
            now: 20,
        });
        f.apply(Operation::CancelWake {
            id: "process".into(),
            task: "p".into(),
            prompt: Some("p".into()),
            pending: true,
        });
        assert_eq!(f.wake("process").state, "cancelling");
        assert_ne!(
            f.task().obligations[0].status,
            "cancelled",
            "a signal request is not physical settlement"
        );
        f.apply(exited("process".into(), Some(143), String::new(), 30));
        assert_eq!(f.wake("process").state, "cancelled");
        assert_eq!(f.task().obligations[0].status, "cancelled");
    }

    #[test]
    fn a03_timer_is_an_obligation_that_needs_scheduler_proof_of_life() {
        let f = Fixture::new();
        let wake = f.create("t1", "timer", Some(1_000), None);
        assert_eq!(wake.state, "scheduled");
        assert_eq!(
            wake.verified_at_ms, None,
            "creation alone is never assumed live"
        );
        let task = f.task();
        assert!(task
            .obligations
            .iter()
            .any(|o| o.id == "t1" && o.kind == "timer" && o.status == "open"));
        // Waiting on the timer keeps it armed until it fires or is cancelled.
        f.wait_on(&["t1"]);
        let verified = f.wakes(Operation::VerifyWakes { now: 40 });
        assert_eq!(verified.len(), 1);
        assert_eq!(f.wake("t1").verified_at_ms, Some(40));
        assert!(f.wakes(Operation::VerifyWakes { now: 50 }).is_empty());
    }

    #[test]
    fn a03_one_shot_timer_fires_once_wakes_the_wait_and_records_receipts() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), None);
        f.wait_on(&["t1"]);
        assert!(f.wakes(Operation::FireWakes { now: 999 }).is_empty());
        let fired = f.wakes(Operation::FireWakes { now: 1_500 });
        assert_eq!(fired.len(), 1);
        assert!(
            f.wakes(Operation::FireWakes { now: 2_000 }).is_empty(),
            "no duplicate fire"
        );
        let events = f.inbox();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(
            (e.kind.as_str(), e.payload["task_id"].as_str()),
            ("source_completed", Some("p"))
        );
        assert_eq!(e.payload["public_answer"]["late_ms"], 500);
        let wake = f.wake("t1");
        assert_eq!(
            (
                wake.state.as_str(),
                wake.last_fired_at_ms,
                wake.last_sequence
            ),
            ("fired", Some(1_500), Some(e.sequence))
        );
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            prompt: "wake-turn".into(),
            target: None,
            run: Some("run".into()),
            now: 1_600,
            work: None,
            through: 0,
        });
        assert_eq!(f.task().state, ExecutionState::Working);
        assert_eq!(f.wake("t1").last_delivery.as_deref(), Some("submitting"));
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            state: "accepted".into(),
            now: 1_600,
        });
        let wake = f.wake("t1");
        assert!(wake.last_delivered_at_ms.is_some() && wake.last_acknowledged_at_ms.is_none());
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: e.sequence,
            handled: true,
            now: 1_700,
            reader: None,
        });
        let wake = f.wake("t1");
        assert_eq!(wake.last_delivery.as_deref(), Some("handled"));
        assert!(wake.last_acknowledged_at_ms.is_some());
        assert!(f.task().obligations.iter().all(|o| o.status == "satisfied"));
    }

    #[test]
    fn a03_interval_timer_coalesces_missed_fires_and_stays_armed() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(60_000), Some(60_000));
        f.wait_on(&["t1"]);
        // Kernel down / host asleep for five intervals: one occurrence, explicit count.
        f.wakes(Operation::FireWakes { now: 300_010 });
        let events = f.inbox();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "timer_fired");
        assert_eq!(events[0].payload["missed_fires"], 4);
        let wake = f.wake("t1");
        assert_eq!(
            (wake.state.as_str(), wake.next_due_ms, wake.missed_fires),
            ("scheduled", Some(360_000), 4)
        );
        assert!(f.wakes(Operation::FireWakes { now: 359_999 }).is_empty());
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: events[0].sequence,
            handled: true,
            now: 359_999,
            reader: None,
        });
        f.wakes(Operation::FireWakes { now: 360_000 });
        assert_eq!(f.inbox().len(), 2);
        assert!(f
            .task()
            .obligations
            .iter()
            .any(|o| o.id == "t1" && o.status == "open"));
    }

    #[test]
    fn a03_process_exit_and_loss_rewake_the_waiting_task() {
        for (code, kind, status) in [
            (Some(0), "source_completed", "settling"),
            (Some(2), "source_lost", "failed"),
            (None, "source_lost", "failed"),
        ] {
            let f = Fixture::new();
            f.create("p1", "process", None, None);
            assert_eq!(f.task().obligations[0].dispatch_state, "intent");
            f.wakes(Operation::WakeVerified {
                id: "p1".into(),
                now: 15,
            });
            let wake = f.wake("p1");
            assert_eq!(
                (wake.state.as_str(), wake.verified_at_ms),
                ("running", Some(15))
            );
            f.wait_on(&["p1"]);
            f.wakes(matched("p1".into(), "server ready", 40));
            f.wakes(matched("p1".into(), "server ready again", 41));
            f.wakes(exited("p1".into(), code, "tail", 50));
            f.wakes(exited("p1".into(), code, "tail", 51));
            let events = f.inbox();
            assert_eq!(
                events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
                vec!["test_matched", kind]
            );
            assert_eq!(
                events[1].payload["public_answer"]["end"] == "lost",
                code.is_none()
            );
            assert_eq!(f.task().obligations[0].status, status);
            assert_eq!(
                f.wake("p1").state,
                if code.is_some() { "exited" } else { "lost" }
            );
        }
    }

    #[test]
    fn a03_owning_turn_cancels_a_wake_and_can_then_finish() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), Some(60_000));
        assert!(f
            .store
            .agent_lifecycle(Operation::CancelWake {
                id: "t1".into(),
                task: "p".into(),
                prompt: Some("other".into()),
                pending: false
            })
            .is_err());
        assert!(f
            .store
            .agent_lifecycle(Operation::CancelWake {
                id: "t1".into(),
                task: "p".into(),
                prompt: None,
                pending: false
            })
            .is_err());
        f.wakes(Operation::CancelWake {
            id: "t1".into(),
            task: "p".into(),
            prompt: Some("p".into()),
            pending: false,
        });
        assert_eq!(f.wake("t1").state, "cancelled");
        assert!(f.wakes(Operation::FireWakes { now: 5_000 }).is_empty());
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

    // MP-08 / MP-10 / MP-11: a turn that cancels its own timer already knows; the
    // resulting source_lost receipt must not stay an unhandled item for the
    // completion assessment (a real parent was blocked after one such receipt).
    #[test]
    fn a03_owning_turn_cancelling_its_own_wake_leaves_no_unhandled_receipt() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), Some(60_000));
        f.wakes(Operation::CancelWake {
            id: "t1".into(),
            task: "p".into(),
            prompt: Some("p".into()),
            pending: false,
        });
        let pending = f
            .inbox()
            .into_iter()
            .filter(|e| {
                e.source_id == "t1"
                    && !matches!(e.state.as_str(), "handled" | "cancelled" | "expired")
            })
            .count();
        assert_eq!(pending, 0, "{:?}", f.inbox());
    }

    #[test]
    fn a03_task_cancellation_settles_due_wakes_without_firing() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), None);
        f.apply(Operation::CancelTask {
            task: "p".into(),
            owner: "owner".into(),
            revision: f.task().revision,
        });
        assert!(f.wakes(Operation::FireWakes { now: 5_000 }).is_empty());
        assert_eq!(f.wake("t1").state, "cancelled");
        assert_eq!(f.task().obligations[0].status, "cancelled");
        assert!(f.inbox().iter().all(|e| e.kind != "source_completed"));
    }

    #[test]
    fn a03_wake_creation_is_bounded_and_bound_to_the_current_turn() {
        let f = Fixture::new();
        let mut bad = f.create("t0", "timer", Some(1_000), None);
        bad.id = "t-bad".into();
        bad.registration_id = "completion-t-bad".into();
        bad.next_due_ms = Some(5);
        assert!(
            f.store
                .agent_lifecycle(Operation::ArmWake {
                    task: "p".into(),
                    prompt: "p".into(),
                    wake: Box::new(bad.clone())
                })
                .is_err(),
            "past due"
        );
        bad.next_due_ms = Some(1_000);
        assert!(
            f.store
                .agent_lifecycle(Operation::ArmWake {
                    task: "p".into(),
                    prompt: "stale".into(),
                    wake: Box::new(bad)
                })
                .is_err(),
            "stale turn"
        );
        for i in 1..super::super::wakes::MAX_ACTIVE_WAKES {
            f.create(&format!("t{i}"), "timer", Some(1_000), None);
        }
        let mut over = f.wake("t0");
        over.id = "over".into();
        over.registration_id = "completion-over".into();
        assert!(f
            .store
            .agent_lifecycle(Operation::ArmWake {
                task: "p".into(),
                prompt: "p".into(),
                wake: Box::new(over)
            })
            .is_err());
    }

    // MP-09: real abrupt-restart drill exposed this old-progress/new-admission race.
    #[test]
    fn a03_overdue_wake_cold_admission_has_a_bounded_clock_without_fake_progress() {
        let f = Fixture::new();
        f.create("process", "process", None, None);
        f.wait_on(&["process"]);
        f.apply(exited("process".into(), None, "process_lost", 300_000));
        let event = f.inbox().remove(0);
        let progress_before_admission = f.task().last_progress_at_ms;
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            prompt: "fresh-wake".into(),
            target: None,
            run: None,
            now: 300_001,
            work: None,
            through: 0,
        });
        let task = f.task();
        assert!(lacks_live_executor(&task, 300_002, false, false));
        assert!(f
            .store
            .agent_has_live_wake_admission(&task, || 300_002)
            .unwrap());
        assert!(!f
            .store
            .agent_has_live_wake_admission(&task, || 300_001 + DELIVERY_TIMEOUT_MS)
            .unwrap());
        assert_eq!(task.last_progress_at_ms, progress_before_admission);
        let mut wrong = task.clone();
        wrong.pending_prompt_id = Some("unrelated".into());
        assert!(!f
            .store
            .agent_has_live_wake_admission(&wrong, || 300_002)
            .unwrap());
        let mut foreign = task.clone();
        foreign.room_id = "foreign".into();
        assert!(!f
            .store
            .agent_has_live_wake_admission(&foreign, || 300_002)
            .unwrap());
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "fresh-wake".into(),
            run: None,
            now: 300_003,
        });
        let promoted = f.task();
        assert_eq!(promoted.prompt_id, "fresh-wake");
        assert!(promoted.pending_prompt_id.is_none());
        assert_eq!(promoted.last_progress_at_ms, progress_before_admission);
        assert!(
            f.store
                .agent_has_live_wake_admission(&promoted, || 300_004)
                .unwrap(),
            "promoting the exact wake prompt is admission, not an abandoned executor"
        );
        assert!(!f
            .store
            .agent_has_live_wake_admission(&promoted, || 300_001 + DELIVERY_TIMEOUT_MS)
            .unwrap());
        let mut unrelated = promoted;
        unrelated.prompt_id = "unrelated".into();
        assert!(!f
            .store
            .agent_has_live_wake_admission(&unrelated, || 300_004)
            .unwrap());
    }

    // MP-09/MP-11: a long-lived inbox must retain the exact new admission witness.
    #[test]
    fn a03_wake_admission_survives_more_than_one_page_of_handled_history() {
        let f = Fixture::new();
        f.create("process", "process", None, None);
        f.wait_on(&["process"]);
        for index in 0..128 {
            let Outcome::Event(event) = f.apply(Operation::Occur(InboxEvent {
                sequence: 0,
                room_id: "room".into(),
                agent_id: "agent".into(),
                source_id: "history".into(),
                occurrence_id: format!("handled-{index}"),
                kind: "message".into(),
                payload: serde_json::json!({}),
                urgent: false,
                reply_requested: false,
                state: "pending".into(),
                prompt_id: None,
                target_prompt_id: None,
                provider_run_id: None,
                arrived_at_ms: None,
                attempted_at_ms: None,
                submit_epoch: None,
                resumed_at_ms: None,
            })) else {
                panic!("expected historical event")
            };
            f.apply(Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: event.sequence,
                handled: true,
                now: 100,
                reader: None,
            });
        }
        f.apply(exited("process".into(), None, "process_lost", 300_000));
        let event = f.store.agent_inbox("room", "agent", 128).unwrap().remove(0);
        assert!(event.sequence > 128);
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            prompt: "fresh-wake".into(),
            target: None,
            run: None,
            now: 300_001,
            work: None,
            through: 0,
        });
        assert!(
            f.store
                .agent_has_live_wake_admission(&f.task(), || 300_002)
                .unwrap(),
            "handled inbox history must not hide the exact new wake admission"
        );
    }

    #[test]
    fn a03_cancellation_is_not_recorded_as_a_fire() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), None);
        f.apply(Operation::CancelTask {
            task: "p".into(),
            owner: "owner".into(),
            revision: f.task().revision,
        });
        f.apply(Operation::FireWakes { now: 5_000 });
        let wake = f.wake("t1");
        assert_eq!(wake.state, "cancelled");
        assert_eq!(
            (wake.fire_count, wake.last_fired_at_ms, wake.last_sequence),
            (0, None, None),
            "a timer that never fired shows no fire"
        );
        assert!(f.store.agent_wake_receipts(None, None).unwrap().is_empty());
    }

    #[test]
    fn a03_teardown_retires_wakes_without_owner_authority() {
        let f = Fixture::new();
        f.create("t1", "timer", Some(1_000), Some(60_000));
        f.create("process", "process", None, None);
        f.apply(Operation::WakeVerified {
            id: "process".into(),
            now: 20,
        });
        f.wait_on(&["t1", "process"]);
        // A Sweep/Settle-admitted task has no owner; owner cancellation refuses it.
        f.apply(Operation::Begin {
            owner: String::new(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "unowned".into(),
            run: None,
            now: 25,
        });
        let retired = f.wakes(Operation::RetireWakes {
            room: "room".into(),
            agent: Some("agent".into()),
            now: 30,
            deadline: false,
        });
        assert_eq!(retired.len(), 2);
        assert_eq!(f.wake("t1").state, "cancelled");
        assert_eq!(
            f.wake("process").state,
            "cancelling",
            "a process settles only on its physical exit"
        );
        assert!(f.wakes(Operation::FireWakes { now: 120_000 }).is_empty());
        f.apply(exited("process".into(), Some(143), String::new(), 40));
        assert_eq!(f.wake("process").state, "cancelled");
        // The removed recipient keeps no work for the delivery sweep to retry.
        let tasks = f.store.agent_tasks(Some("room"), Some("agent")).unwrap();
        assert!(tasks.iter().all(|t| t.state == ExecutionState::Cancelled));
        assert!(f.inbox().iter().all(|e| e.state != "pending"));
        assert!(f.store.agent_pending_inbox_recipients().unwrap().is_empty());
    }

    #[test]
    fn a03_teardown_settles_inflight_submitting_delivery_before_timeout() {
        teardown_settles_inflight_deliveries("submitting");
    }

    #[test]
    fn a03_teardown_settles_inflight_uncertain_delivery_before_timeout() {
        teardown_settles_inflight_deliveries("uncertain");
    }

    fn teardown_settles_inflight_deliveries(state: &str) {
        for agent in [Some("agent"), None] {
            let f = Fixture::new();
            f.create("t1", "timer", Some(1_000), Some(60_000));
            f.wait_on(&["t1"]);
            f.apply(Operation::FireWakes { now: 1_000 });
            let sequence = f.inbox()[0].sequence;
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "agent".into(),
                sequence,
                prompt: "wake-prompt".into(),
                target: None,
                run: Some("wake-run".into()),
                now: 1_001,
                work: None,
                through: 0,
            });
            if state == "uncertain" {
                f.apply(Operation::Receipt {
                    room: "room".into(),
                    agent: "agent".into(),
                    sequence,
                    state: state.into(),
                    now: 1_002,
                });
            }
            assert_eq!(f.inbox()[0].state, state);
            // Agent removal leaves peers alone; Room teardown leaves other Rooms alone.
            for (room, recipient) in [("room", "peer"), ("other-room", "agent")] {
                f.apply(Operation::Occur(occurrence(
                    room,
                    recipient,
                    "source",
                    "control",
                    "message",
                    serde_json::json!({}),
                )));
            }
            for _ in 0..2 {
                f.apply(Operation::RetireWakes {
                    room: "room".into(),
                    agent: agent.map(str::to_owned),
                    now: 2_000 + DELIVERY_TIMEOUT_MS,
                    deadline: false,
                });
            }
            f.apply(Operation::Sweep {
                now: 3_000 + 2 * DELIVERY_TIMEOUT_MS,
                vault_wait_recipients: Vec::new(),
                busy_recipients: vec![],
                held_work: Vec::new(),
            });
            assert!(
                f.store
                    .agent_tasks(Some("room"), Some("agent"))
                    .unwrap()
                    .iter()
                    .all(|t| t.state == ExecutionState::Cancelled),
                "teardown of {state} must not produce a new Blocked delivery task"
            );
            assert_eq!(f.inbox()[0].state, "expired");
            assert_eq!(f.wake("t1").last_delivery.as_deref(), Some("expired"));
            let receipts = f.store.agent_wake_receipts(None, None).unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].delivery, "expired");
            assert!(receipts[0].delivered_at_ms.is_none());
            assert!(receipts[0].acknowledged_at_ms.is_none());
            for state in ["accepted", "rejected", "uncertain"] {
                assert!(f
                    .store
                    .agent_lifecycle(Operation::Receipt {
                        room: "room".into(),
                        agent: "agent".into(),
                        sequence,
                        state: state.into(),
                        now: 4_000 + 2 * DELIVERY_TIMEOUT_MS,
                    })
                    .is_err());
            }
            let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
            assert_eq!(
                reopened.agent_inbox("room", "agent", 0).unwrap()[0].state,
                "expired"
            );
            assert_eq!(
                reopened.agent_inbox("room", "peer", 0).unwrap()[0].state,
                if agent.is_some() {
                    "pending"
                } else {
                    "expired"
                }
            );
            assert_eq!(
                reopened.agent_inbox("other-room", "agent", 0).unwrap()[0].state,
                "pending"
            );
        }
    }

    #[test]
    fn a03_wake_history_and_receipts_are_bounded() {
        let f = Fixture::new();
        f.create("interval", "timer", Some(60_000), Some(60_000));
        for n in 1..=100u64 {
            f.apply(Operation::FireWakes { now: n * 60_000 });
            let e = f.inbox().pop().unwrap();
            f.apply(Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: e.sequence,
                handled: true,
                now: n * 60_000 + 1,
                reader: None,
            });
        }
        let receipts = f.store.agent_wake_receipts(None, None).unwrap();
        assert!(receipts.len() <= 64, "{} receipts retained", receipts.len());
        assert_eq!(
            receipts.last().map(|r| r.sequence),
            f.wake("interval").last_sequence,
            "the newest receipt is kept"
        );
        for n in 0..100 {
            let id = format!("finished-{n}");
            f.create(&id, "process", None, None);
            f.apply(exited(id.clone(), None, String::new(), 50));
            // History retention is independent of the outstanding source budget.
            f.apply(Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: f.wake(&id).last_sequence.unwrap(),
                handled: true,
                now: 51,
                reader: None,
            });
        }
        let wakes = f.store.agent_wakes(None, None).unwrap();
        assert!(
            wakes.len() <= 66,
            "finished wakes are bounded per agent, {} retained",
            wakes.len()
        );
        assert!(
            wakes.iter().any(|w| w.id == "interval"),
            "armed wakes are kept"
        );
        assert!(wakes.iter().any(|w| w.id == "finished-99"));
    }

    // MP-09/MP-11 secrev-d F1: a timer cannot fill its own inbox without ACKs.
    #[test]
    fn security_f1_one_shot_admission_bounds_unhandled_fires() {
        let f = Fixture::new();
        for n in 0..32 {
            f.create(&format!("flood-{n}"), "timer", Some(1000), None);
            f.apply(Operation::FireWakes { now: 1000 });
        }
        let mut wake = f.wake("flood-31");
        wake.id = "overflow".into();
        wake.registration_id = "completion-overflow".into();
        wake.next_due_ms = Some(2000);
        let result = f.store.agent_lifecycle(Operation::ArmWake {
            task: "p".into(),
            prompt: "p".into(),
            wake: Box::new(wake),
        });
        assert!(
            result.is_err(),
            "unhandled fires must reserve wake capacity"
        );
    }

    #[test]
    fn security_f1_recurring_fire_coalesces_until_handled() {
        let f = Fixture::new();
        f.create("recurring", "timer", Some(1000), Some(60000));
        f.apply(Operation::FireWakes { now: 1000 });
        f.apply(Operation::FireWakes { now: 181000 });
        assert_eq!(
            f.inbox().len(),
            1,
            "one unhandled occurrence per recurring source"
        );
        let seq = f.inbox()[0].sequence;
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: seq,
            handled: true,
            now: 181001,
            reader: None,
        });
        // Row 619: the intervals due while it was queued counted on it; reading it fires nothing
        // late, and the next fire comes at its own time.
        f.apply(Operation::FireWakes { now: 181002 });
        assert_eq!(f.wake("recurring").fire_count, 1);
        assert_eq!(f.wake("recurring").missed_fires, 3);
        f.apply(Operation::FireWakes { now: 241000 });
        assert_eq!(f.wake("recurring").fire_count, 2);
    }

    #[test]
    fn security_f1_full_recipient_does_not_stop_peer_timers() {
        let f = Fixture::new();
        let mut peer = f.create("healthy", "timer", Some(1000), None);
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "other-room".into(),
            agent: "peer".into(),
            prompt: "peer-turn".into(),
            run: Some("peer-run".into()),
            now: 1,
        });
        peer.id = "peer-wake".into();
        peer.task_id = "peer-turn".into();
        peer.room_id = "other-room".into();
        peer.agent_id = "peer".into();
        peer.registration_id = "completion-peer-wake".into();
        f.apply(Operation::ArmWake {
            task: "peer-turn".into(),
            prompt: "peer-turn".into(),
            wake: Box::new(peer),
        });
        for n in 0..1024 {
            f.apply(Operation::Occur(occurrence(
                "room",
                "agent",
                "sender",
                &n.to_string(),
                "message",
                serde_json::json!({}),
            )));
        }
        let result = f.store.agent_lifecycle(Operation::FireWakes { now: 1000 });
        assert!(
            result.is_ok(),
            "one recipient must not roll back all timers: {result:?}"
        );
        let peer = f
            .store
            .agent_wakes(Some("other-room"), Some("peer"))
            .unwrap();
        assert_eq!(peer[0].state, "fired");
        // #914 may bypass the message cap for derived events. Until its shared
        // policy lands, #925 retains the blocked occurrence for retry. Both paths
        // must keep the occurrence, never silently lose it or stop peer timers.
        let own = f.wake("healthy");
        assert!(
            (own.state == "scheduled" && own.fire_count == 0 && own.next_due_ms == Some(1000))
                || (own.state == "fired" && own.fire_count == 1 && own.last_sequence.is_some()),
            "full recipient must retain a retryable or committed occurrence: {own:?}"
        );
        let oldest = f.inbox()[0].sequence;
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: oldest,
            handled: true,
            now: 1001,
            reader: None,
        });
        f.apply(Operation::FireWakes { now: 1002 });
        assert_eq!(f.wake("healthy").state, "fired");
        assert_eq!(
            f.wake("healthy").fire_count,
            1,
            "retry cannot duplicate the occurrence"
        );
    }

    // MP-08 / MP-09 / MP-10 / MP-11: canonical room workflow admission
    // and legacy persisted admission both get a completion registration.

    // Source-interface conformance: any driver kind uses the same ledger path.
    #[test]
    fn driver_occurrence_is_one_admission_and_cannot_forge_ledger_kinds() {
        let f = Fixture::new();
        f.create("src", "test", None, None);
        f.apply(Operation::WakeVerified {
            id: "src".into(),
            now: 20,
        });
        for _ in 0..2 {
            f.wakes(matched("src".into(), "ready", 30));
        }
        assert_eq!(f.inbox().len(), 1);
        assert_eq!(f.wake("src").fire_count, 1);
        for kind in ["source_completed", "deadline_reached", ""] {
            assert!(f
                .store
                .agent_lifecycle(Operation::WakeOccurred {
                    id: "src".into(),
                    occurrence: "forged".into(),
                    kind: kind.into(),
                    payload: serde_json::json!({}),
                    summary: None,
                    end: None,
                    now: 31,
                })
                .is_err());
        }
        assert_eq!(f.inbox().len(), 1);
    }

    #[test]
    fn driver_wake_is_bound_to_its_kind_state_and_task() {
        let f = Fixture::new();
        let mut wake = f.store.agent_wakes(None, None).unwrap();
        assert!(wake.is_empty());
        wake.clear();
        let arm = |kind: &str, state: &str, due: Option<u64>| {
            f.store.agent_lifecycle(Operation::ArmWake {
                task: "p".into(),
                prompt: "p".into(),
                wake: Box::new(AgentWake {
                    id: "w".into(),
                    task_id: "p".into(),
                    room_id: "room".into(),
                    agent_id: "agent".into(),
                    registration_id: "completion-w".into(),
                    kind: kind.into(),
                    label: "w".into(),
                    state: state.into(),
                    created_at_ms: 10,
                    verified_at_ms: None,
                    next_due_ms: due,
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
                }),
            })
        };
        // Only the kernel timer is time-driven; a driver kind starts unconfirmed.
        assert!(arm("test", "scheduled", Some(1_000)).is_err());
        assert!(arm("timer", "starting", None).is_err());
        assert!(arm("", "starting", None).is_err());
        assert!(arm("timer", "scheduled", Some(5)).is_err());
        assert!(f.store.agent_wakes(None, None).unwrap().is_empty());
        assert!(arm("test", "starting", None).is_ok());
    }

    #[test]
    fn driver_receipt_after_the_task_ended_is_refused() {
        let f = Fixture::new();
        f.create("src", "test", None, None);
        f.apply(Operation::CancelTask {
            task: "p".into(),
            owner: "owner".into(),
            revision: f.task().revision,
        });
        assert!(f
            .store
            .agent_lifecycle(Operation::WakeVerified {
                id: "src".into(),
                now: 20
            })
            .is_err());
    }

    // MP-08/MP-10: long timers survive the hourly dead-man checks without
    // spending their delivery budget before their requested deadline.
    #[test]
    fn long_timer_wait_reaches_due_time_without_artificial_deadline_wakes() {
        let f = Fixture::new();
        let due = 7 * 86_400_000;
        let deadline = due + 60_000;
        f.create("tomorrow", "timer", Some(due), None);
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["completion-tomorrow".into()],
            cursor: 0,
            deadline: Some(deadline),
            reason: "remind me next week".into(),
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
        for hour in 1..168 {
            let now = hour * 3_600_000 + 30;
            f.apply(Operation::FireWakes { now });
            f.apply(Operation::Sweep {
                now,
                vault_wait_recipients: Vec::new(),
                busy_recipients: Vec::new(),
                held_work: Vec::new(),
            });
            assert!(f.inbox().is_empty(), "unexpected early wake at hour {hour}");
            assert_eq!(f.task().state, ExecutionState::Waiting);
            assert_eq!(f.task().wait.unwrap().deadline_ms, Some(deadline));
        }
        f.apply(Operation::FireWakes { now: due });
        let event = f.inbox().remove(0);
        assert_eq!(event.kind, "source_completed");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            prompt: "wake-turn".into(),
            target: None,
            run: Some("run".into()),
            now: due + 1,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            state: "accepted".into(),
            now: due + 2,
        });
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "agent".into(),
            prompt: "wake-turn".into(),
            run: Some("run".into()),
            now: due + 3,
        });
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            handled: true,
            now: due + 4,
            reader: None,
        });
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "agent".into(),
            prompt: "wake-turn".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: due + 5,
        });
        assert_eq!(f.task().state, ExecutionState::Done);
        assert_eq!(f.wake("tomorrow").fire_count, 1);
        assert_eq!(f.inbox()[0].state, "handled");
    }
}

/// A02-S04 (amcore r1 live): a one-shot timer fired while its source
/// registration was corrupt, so the task was quarantined to Blocked and the
/// fire never reached the obligation. The ended timer has nothing to stop, but
/// owner cancellation still settles that obligation instead of leaving it open.
#[test]
fn a02_task_cancellation_settles_the_obligation_of_an_already_fired_timer() {
    let f = Fixture::new();
    f.create("t1", "timer", Some(1_000), None);
    f.wait_on(&["t1"]);
    rusqlite::Connection::open(f.root.join("state.sqlite"))
        .unwrap()
        .execute(
            "UPDATE agent_registrations SET payload='{corrupt source receipt' WHERE task_id='p'",
            [],
        )
        .unwrap();
    let _ = f.store.agent_lifecycle(Operation::FireWakes { now: 1_500 });
    assert_eq!(f.wake("t1").state, "fired");
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Blocked, "{task:?}");
    assert_eq!(
        task.obligations
            .iter()
            .find(|o| o.id == "t1")
            .unwrap()
            .status,
        "open"
    );
    f.apply(Operation::CancelTask {
        task: task.task_id.clone(),
        owner: "owner".into(),
        revision: task.revision,
    });
    f.apply(Operation::CancelWake {
        id: "t1".into(),
        task: task.task_id.clone(),
        prompt: None,
        pending: false,
    });
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Cancelled);
    let timer = task.obligations.iter().find(|o| o.id == "t1").unwrap();
    assert_eq!(timer.status, "cancelled", "{task:?}");
}

#[test]
fn blocked_question_admission_preserves_turn_and_work_boundaries() {
    let f = Fixture::new();
    let template = f.create("template", "process", None, None);
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "Owner decision required".into(),
    });
    let blocked = f.task();
    let arm = |kind: &str, prompt: &str| {
        let mut wake = template.clone();
        wake.id = format!("blocked-{kind}");
        wake.registration_id = format!("completion-{}", wake.id);
        wake.kind = kind.into();
        wake.state = if kind == "timer" {
            "scheduled"
        } else {
            "starting"
        }
        .into();
        wake.next_due_ms = Some(1_000);
        f.store.agent_lifecycle(Operation::ArmWake {
            task: "p".into(),
            prompt: prompt.into(),
            wake: Box::new(wake),
        })
    };
    for kind in ["timer", "process"] {
        assert!(arm(kind, "p").is_err(), "blocked work cannot start {kind}");
    }
    assert!(arm("interaction", "stale").is_err());
    assert_eq!(
        f.task(),
        blocked,
        "refused admissions must not mutate the task"
    );
    assert!(
        f.store
            .agent_lifecycle(Operation::WakeVerified {
                id: template.id.clone(),
                now: 20,
            })
            .is_err(),
        "blocked work cannot confirm a process start"
    );
    arm("interaction", "p").unwrap();
    f.apply(Operation::WakeVerified {
        id: "blocked-interaction".into(),
        now: 20,
    });
    assert_eq!(f.wake("blocked-interaction").state, "running");
    f.apply(Operation::CancelWake {
        id: "blocked-interaction".into(),
        task: "p".into(),
        prompt: Some("p".into()),
        pending: false,
    });
    assert_eq!(f.wake("blocked-interaction").state, "cancelled");
    assert_eq!(f.task().state, ExecutionState::Blocked);
    assert_eq!(f.task().blocked_revision, blocked.blocked_revision);
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    assert!(arm("interaction", "p").is_err(), "closed tasks cannot ask");
}

#[test]
fn kwait_an_older_tasks_timer_still_fires_after_a_later_event_turn() {
    let f = Fixture::new();
    f.create("older-timer", "timer", Some(1_000), None);
    f.wait_on(&["older-timer"]);
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later-event".into(),
        run: Some("run".into()),
        now: 40,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "later-event".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 50,
    });
    f.apply(Operation::FireWakes { now: 45 * 60_000 });
    let wake = f.wake("older-timer");
    assert_eq!(wake.state, "fired");
    assert_eq!(wake.fire_count, 1);
    assert_eq!(wake.task_id, "p");
    assert!(f
        .inbox()
        .iter()
        .any(|e| e.source_id == wake.id && e.kind == "source_completed"));
}
