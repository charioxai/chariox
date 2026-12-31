// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02 supplementary single-writer fault tests.
use super::*;

#[test]
fn workflow_output_follow_up_keeps_the_task_and_helper_obligations() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    let original = f.task();
    let next = format!(
        "{}p",
        crate::app::workflow_output_follow_up::FOLLOW_UP_PREFIX
    );
    let Outcome::Task(task) = f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: next.clone(),
        run: Some("run".into()),
        now: 3,
    }) else {
        panic!()
    };
    assert_eq!(task.task_id, original.task_id);
    assert_eq!(task.obligations, original.obligations);
    assert_eq!(task.prompt_id, next);
    assert_eq!(task.state, ExecutionState::Working);
    assert_eq!(
        f.store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .len(),
        1
    );
}
pub struct Fixture {
    pub root: std::path::PathBuf,
    pub store: DurableKernelStateStore,
}
impl Fixture {
    pub fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("chariox-am2-tests-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("state.sqlite")).unwrap();
        Self { root, store }
    }
    pub fn apply(&self, op: Operation) -> Outcome {
        self.store.agent_lifecycle(op).unwrap()
    }
    pub fn begin(&self, prompt: &str) {
        self.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: prompt.into(),
            run: Some("run".into()),
            now: 1,
        });
    }
    pub fn task(&self) -> AgentTaskExecution {
        self.store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .remove(0)
    }
    pub fn register(&self) {
        self.register_kind("delegate");
    }
    /// An obligation a turn may not end on: a reply the agent still owes or awaits.
    pub fn register_owed(&self) {
        self.register_kind("message");
    }
    fn register_kind(&self, kind: &str) {
        self.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "obligation".into(),
            kind: kind.into(),
            resource: Some("child".into()),
            now: 1,
        });
    }
    pub fn subscribe(&self) {
        self.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "reg".into(),
                task_id: "p".into(),
                source_id: "child".into(),
                obligation_id: Some("obligation".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
    }
    pub fn yield_now(&self) {
        self.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["reg".into()],
            cursor: 0,
            deadline: Some(60_000),
            reason: "child result".into(),
            now: 2,
        });
    }
    pub fn settle(&self, prompt: &str, answer: bool) -> Outcome {
        self.apply(Operation::Settle {
            room: "room".into(),
            agent: "parent".into(),
            prompt: prompt.into(),
            run: "run".into(),
            has_answer: answer,
            cancelled: false,
            now: 3,
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn settle_cancelled(f: &Fixture) -> AgentTaskExecution {
    let Outcome::Settled { task, .. } = f.apply(Operation::Settle {
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: false,
        cancelled: true,
        now: 3,
    }) else {
        panic!("the turn settles")
    };
    task
}
#[test]
fn the_owners_stop_outranks_an_agents_cancel_in_either_order() {
    for owner_first in [true, false] {
        let f = Fixture::new();
        f.begin("p");
        let note = |initiator| {
            f.apply(Operation::NoteTurnCancel {
                task: "p".into(),
                initiator,
            })
        };
        if owner_first {
            note(CancelInitiator::Owner);
            note(CancelInitiator::Agent);
        } else {
            note(CancelInitiator::Agent);
            note(CancelInitiator::Owner);
        }
        let task = settle_cancelled(&f);
        assert_eq!(task.state, ExecutionState::Cancelled);
        assert_eq!(task.reason, "Stopped by you", "owner first: {owner_first}");
        assert!(task.stopped_by_owner());
    }
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::NoteTurnCancel {
        task: "p".into(),
        initiator: CancelInitiator::Agent,
    });
    let task = settle_cancelled(&f);
    assert_eq!(task.reason, "Stopped by an agent");
    assert!(!task.stopped_by_owner());
}

#[test]
fn a02_queue_dispatch_revalidates_blocked_cancelled_and_done_tasks() {
    for state in ["blocked", "cancelled", "done"] {
        let f = Fixture::new();
        f.begin("p");
        match state {
            "blocked" => {
                f.apply(Operation::Block {
                    task: "p".into(),
                    prompt: "p".into(),
                    reason: "owner must resolve missing input".into(),
                });
            }
            "cancelled" => {
                f.apply(Operation::CancelTask {
                    task: "p".into(),
                    owner: "owner".into(),
                    revision: f.task().revision,
                });
            }
            _ => {
                f.settle("p", true);
            }
        }
        let before = f.task();
        assert!(f
            .store
            .agent_lifecycle(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: "parent".into(),
                prompt: "p".into(),
                run: Some("late-run".into()),
                now: 20,
            })
            .is_err());
        assert_eq!(f.task(), before);
        // The blocked older task cannot suppress independent authorized work.
        f.begin("new-user-prompt");
        assert!(f
            .store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .iter()
            .any(|t| t.task_id == "new-user-prompt" && t.state == ExecutionState::Working));
    }
}

#[test]
fn a02_done_with_obligation_corrects_once_across_restart() {
    let f = Fixture::new();
    f.begin("p");
    f.register_owed();
    let Outcome::Settled { task, correction } = f.settle("p", true) else {
        panic!()
    };
    assert!(correction);
    assert!(task.correction_used);
    assert_ne!(task.state, ExecutionState::Done);
    let id = task.pending_prompt_id.unwrap();
    f.begin(&id);
    let Outcome::Settled { task, correction } = f.settle(&id, true) else {
        panic!()
    };
    assert!(!correction);
    assert_eq!(task.state, ExecutionState::Blocked);
    assert!(task.correction_used);
    let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        reopened.agent_tasks(Some("room"), Some("parent")).unwrap()[0],
        task
    );
}
#[test]
fn a02_turn_end_block_clears_when_its_source_finishes() {
    let f = Fixture::new();
    f.begin("p");
    f.register_owed();
    let Outcome::Settled { task, .. } = f.settle("p", true) else {
        panic!()
    };
    let id = task.pending_prompt_id.unwrap();
    f.begin(&id);
    let Outcome::Settled { task, .. } = f.settle(&id, true) else {
        panic!()
    };
    assert_eq!(task.state, ExecutionState::Blocked);
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "child".into(),
        occurrence: "terminal".into(),
        success: true,
    });
    let task = f.task();
    assert!(
        task.state == ExecutionState::Done,
        "a task blocked only because its turn ended with a delegate open must end when the delegate finishes, was {:?}",
        task.state
    );
}
#[test]
fn a02_yield_commits_at_native_settlement_and_recovers_racing_result() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    assert_eq!(f.task().state, ExecutionState::Working);
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "child".into(),
        occurrence: "result".into(),
        success: true,
    });
    let Outcome::Settled { task, correction } = f.settle("p", true) else {
        panic!()
    };
    assert!(correction || task.state == ExecutionState::Waiting);
    assert_ne!(task.state, ExecutionState::Done);
    assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
}
/// A sweep a quarter of an hour into a wait: long enough that no earlier wake is owed.
const LATER_SWEEP_MS: u64 = 900_000;
#[test]
fn a02_deadline_occurrence_coalesces_across_sweeps() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    f.apply(Operation::Sweep {
        now: LATER_SWEEP_MS + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    f.apply(Operation::Sweep {
        now: LATER_SWEEP_MS + 2,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
}
/// Miguel 11-16: a wait is judged by nothing but its own sources and deadline; a quarter of an hour
/// without progress is no event, so no sweep reports the task as changed for it.
#[test]
fn a_wait_with_no_progress_for_a_quarter_hour_is_not_a_change() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    let revision = f.task().revision;
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: LATER_SWEEP_MS + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!("a sweep answers with what it changed")
    };
    assert!(
        changed.is_empty(),
        "nothing changed in a plain wait: {changed:?}"
    );
    assert_eq!(f.task().revision, revision);
}
#[test]
fn a02_empty_or_tool_only_end_with_open_obligations_never_silently_done() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    let Outcome::Settled { task, correction } = f.settle("p", false) else {
        panic!()
    };
    assert!(correction);
    assert_ne!(task.state, ExecutionState::Done);
}
/// A finished source whose outcome the agent never acknowledged is no question for a person:
/// after the one correction the kernel settles the task, with no card.
#[test]
fn a02_unacknowledged_source_outcome_after_the_correction_settles_without_a_card() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "finished".into(),
        success: true,
        public_answer: None,
        now: 2,
    });
    let Outcome::Settled { task, correction } = f.settle("p", true) else {
        panic!()
    };
    assert!(correction);
    let again = task.pending_prompt_id.unwrap();
    f.begin(&again);
    let Outcome::Settled { task, correction } = f.settle(&again, true) else {
        panic!()
    };
    assert!(!correction);
    assert_eq!(task.state, ExecutionState::Done);
    assert!(task.obligations.iter().all(|o| o.status == "satisfied"));
}
#[test]
fn a02_plain_turn_without_obligation_or_wait_ends_done_without_correction() {
    let f = Fixture::new();
    f.begin("p");
    let Outcome::Settled { task, correction } = f.settle("p", true) else {
        panic!()
    };
    assert!(!correction, "a plain answered turn is never corrected");
    assert_eq!(task.state, ExecutionState::Done);
}
#[test]
fn a02_yield_refuses_missing_dead_or_uncovered_sources() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    for ids in [vec![], vec!["missing".into()]] {
        assert!(f
            .store
            .agent_lifecycle(Operation::Yield {
                task: "p".into(),
                prompt: "p".into(),
                registrations: ids,
                cursor: 0,
                deadline: Some(10),
                reason: "waiting".into(),
                now: 1
            })
            .is_err());
    }
    f.subscribe();
    assert!(f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["reg".into()],
            cursor: 0,
            deadline: Some(1),
            reason: "waiting".into(),
            now: 1
        })
        .is_err());
}
#[test]
fn a02_uncertain_attempt_blocks_fifo_ack_never_repairs_it_and_settlement_sends_it_again() {
    let f = Fixture::new();
    f.begin("p");
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "one",
        "message",
        serde_json::json!({"message":"result"}),
    ))) else {
        panic!()
    };
    let duplicate = f.apply(Operation::Occur(e.clone()));
    let Outcome::Event(d) = duplicate else {
        panic!()
    };
    assert_eq!(e.sequence, d.sequence);
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        prompt: "wake".into(),
        target: Some("p".into()),
        run: Some("run".into()),
        now: 10,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        state: "uncertain".into(),
        now: 11,
    });
    assert!(f
        .store
        .agent_lifecycle(Operation::Ack {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            handled: true,
            now: 11,
            reader: None,
        })
        .is_err());
    assert!(f
        .store
        .agent_lifecycle(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            prompt: "second".into(),
            target: None,
            run: None,
            now: 12,
            work: None,
            through: 0,
        })
        .is_err());
    f.apply(Operation::Sweep {
        now: DELIVERY_TIMEOUT_MS + 10,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    // The sweep asks no owner: the kernel settles the attempt itself, and until it does
    // the attempt keeps holding the queue behind it.
    assert_eq!(f.task().state, ExecutionState::Working);
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].state,
        "uncertain"
    );
    // A rejection from the kernel's settlement hands the same event back for a second try.
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        state: "rejected".into(),
        now: DELIVERY_TIMEOUT_MS + 11,
    });
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].state,
        "pending"
    );
}
#[test]
fn a02_independent_task_never_hides_older_wait() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    f.begin("new");
    f.settle("new", true);
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].state, ExecutionState::Waiting);
    assert_eq!(tasks[1].state, ExecutionState::Done);
}
#[test]
fn a02_stale_owner_and_foreign_ack_are_denied() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "need owner resource".into(),
    });
    assert!(f
        .store
        .agent_lifecycle(Operation::OwnerResponse {
            task: "p".into(),
            revision: 0,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: 2
        })
        .is_err());
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "one",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    assert!(f
        .store
        .agent_lifecycle(Operation::Ack {
            room: "foreign".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            handled: true,
            now: 3,
            reader: None,
        })
        .is_err());
}
#[test]
fn repeated_wait_wakes_remain_live_across_reopen() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    for n in 1..=6 {
        let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "timer",
            &format!("tick-{n}"),
            "wait_recheck",
            serde_json::json!({"task_id":"p"}),
        ))) else {
            panic!()
        };
        let prompt = format!("wake-{n}");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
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
            sequence: e.sequence,
            state: "accepted".into(),
            now: 10 + n,
        });
        f.begin(&prompt);
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: prompt.clone(),
            registrations: vec!["reg".into()],
            cursor: e.sequence,
            deadline: Some(60_000),
            reason: "same child wait".into(),
            now: 20 + n,
        });
        f.settle(&prompt, true);
        assert_eq!(f.task().state, ExecutionState::Waiting);
        let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
        assert_eq!(
            reopened.agent_tasks(Some("room"), Some("parent")).unwrap()[0],
            f.task()
        );
    }
}
#[test]
fn a02_corrupt_delivery_is_quarantined_without_replay() {
    let f = Fixture::new();
    f.begin("p");
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "one",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE agent_inbox SET payload='broken' WHERE sequence=?1",
        [sql_integer(e.sequence).unwrap()],
    )
    .unwrap();
    f.apply(Operation::Sweep {
        now: 10,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let row = f
        .store
        .agent_delivery_front("room", "parent")
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "blocked");
    assert!(f
        .store
        .agent_tasks(Some("room"), Some("parent"))
        .unwrap()
        .iter()
        .any(|t| t.state == ExecutionState::Blocked));
    let count: i64 = db
        .query_row("SELECT count(*) FROM agent_lifecycle_quarantine", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);

    // An idle urgent message passes a quarantined `blocked` row without clearing it, while
    // non-urgent FIFO delivery still waits on the quarantined front.
    let mut urgent = occurrence(
        "room",
        "parent",
        "sender",
        "urgent-past-quarantine",
        "message",
        serde_json::json!({"message": "new urgent work"}),
    );
    urgent.urgent = true;
    let Outcome::Event(urgent) = f.apply(Operation::Occur(urgent)) else {
        panic!()
    };
    let candidates = f
        .store
        .agent_idle_urgent_candidates("room", "parent")
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].sequence, urgent.sequence);
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: urgent.sequence,
        prompt: "urgent-prompt".into(),
        target: None,
        run: None,
        now: 11,
        work: None,
        through: urgent.sequence,
    });
    assert_eq!(
        f.store
            .agent_inbox_event(e.sequence)
            .unwrap()
            .unwrap()
            .0
            .state,
        "blocked"
    );
    assert_eq!(
        f.store
            .agent_inbox_event(urgent.sequence)
            .unwrap()
            .unwrap()
            .0
            .state,
        "submitting"
    );
}
#[test]
fn a02_source_occurrence_preceding_subscription_is_recovered() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "peer".into(),
        occurrence: "answer".into(),
        success: true,
    });
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "reg".into(),
            task_id: "p".into(),
            source_id: "peer".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].kind,
        "source_completed"
    );
}

#[test]
fn a02_cancel_independent_task_preserves_uncertain_recipient_delivery() {
    for target in [Some("p"), None] {
        let f = Fixture::new();
        f.begin("p");
        f.begin("independent");
        let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "peer",
            "uncertain",
            "message",
            serde_json::json!({}),
        ))) else {
            panic!()
        };
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            prompt: "event".into(),
            target: target.map(str::to_owned),
            run: Some("run".into()),
            now: 1,
            work: None,
            through: 0,
        });
        f.apply(Operation::Sweep {
            now: DELIVERY_TIMEOUT_MS + 1,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        });
        let task = f
            .store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == "independent")
            .unwrap();
        // #914 review 6: unrelated work is not blocked by another turn's receipt.
        assert_eq!(task.state, ExecutionState::Working);
        f.apply(Operation::CancelTask {
            task: task.task_id,
            owner: "owner".into(),
            revision: task.revision,
        });
        assert_eq!(
            f.store.agent_inbox("room", "parent", 0).unwrap()[0].state,
            "submitting",
            "cancelling unrelated work must not abandon another turn's receipt"
        );
        assert!(
            f.store
                .agent_tasks(Some("room"), Some("parent"))
                .unwrap()
                .iter()
                .all(|t| !t.task_id.starts_with("delivery-")),
            "the kernel settles the delivery; no card asks the owner"
        );
    }
}

#[test]
fn a02_named_wake_keeps_independent_waits_separate() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    f.begin("other");
    f.apply(Operation::Subscribe {
        task: "other".into(),
        prompt: "other".into(),
        registration: Registration {
            id: "other-reg".into(),
            task_id: "other".into(),
            source_id: "peer".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    f.apply(Operation::Yield {
        task: "other".into(),
        prompt: "other".into(),
        registrations: vec!["other-reg".into()],
        cursor: 0,
        deadline: Some(60_000),
        reason: "peer".into(),
        now: 2,
    });
    f.settle("other", true);
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "result",
        "source_completed",
        serde_json::json!({"task_id":"other"}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        prompt: "wake".into(),
        target: None,
        run: None,
        now: 3,
        work: None,
        through: 0,
    });
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    assert_eq!(tasks[0].state, ExecutionState::Waiting);
    assert_eq!(tasks[1].pending_prompt_id.as_deref(), Some("wake"));
}
#[test]
fn a02_unsubscribe_wakes_retained_wait_and_stale_turn_is_denied() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    assert!(f
        .store
        .agent_lifecycle(Operation::Unsubscribe {
            task: "p".into(),
            prompt: "stale".into(),
            registration: "reg".into()
        })
        .is_err());
    f.apply(Operation::Unsubscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: "reg".into(),
    });
    assert!(!f.store.agent_registrations("p").unwrap()[0].live);
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].kind,
        "source_lost"
    );
}

#[test]
fn a02_payload_redaction_precedes_persistence_and_deduplication() {
    let f = Fixture::new();
    f.begin("p");
    let e = occurrence(
        "room",
        "parent",
        "peer",
        "redaction",
        "message",
        serde_json::json!({"password":"synthetic-sensitive-value","nested":{"access_token":"synthetic-sensitive-value"},"safe":"public result"}),
    );
    let Outcome::Event(first) = f.apply(Operation::Occur(e.clone())) else {
        panic!()
    };
    let Outcome::Event(second) = f.apply(Operation::Occur(e)) else {
        panic!()
    };
    assert_eq!(first.sequence, second.sequence);
    assert!(!encode(&first)
        .unwrap()
        .contains("synthetic-sensitive-value"));
    assert_eq!(first.payload["safe"], "public result");
    assert!(!encode(&f.store.agent_inbox("room", "parent", 0).unwrap())
        .unwrap()
        .contains("synthetic-sensitive-value"));
}
#[test]
fn a02_clock_rollback_wakes_after_a_persisted_sweep() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    f.apply(Operation::Sweep {
        now: 20,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    f.apply(Operation::Sweep {
        now: 10,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, "deadline_reached");
}

#[test]
fn a02_superseded_native_settlement_cannot_replace_a_corrected_task() {
    let f = Fixture::new();
    f.begin("p");
    f.register_owed();
    let Outcome::Settled { task, .. } = f.settle("p", true) else {
        panic!()
    };
    let correction = task.pending_prompt_id.unwrap();
    f.begin(&correction);
    let before = f.task();
    assert!(f
        .store
        .agent_lifecycle(Operation::Settle {
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: 4
        })
        .is_err());
    assert!(f
        .store
        .agent_lifecycle(Operation::Begin {
            owner: "foreign".into(),
            room: "foreign".into(),
            agent: "peer".into(),
            prompt: "p".into(),
            run: None,
            now: 4
        })
        .is_err());
    assert_eq!(f.task(), before);
}

#[test]
fn a02_first_delegate_task_binding_is_not_replaced_by_independent_work() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    // Explicit subscriptions and the automatic completion subscription bind together.
    f.subscribe();
    for prompt in ["first-child-task", "independent-child-task"] {
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: prompt.into(),
            run: Some("child-run".into()),
            now: 2,
        });
        f.apply(Operation::BindDelegate {
            parent_task: "p".into(),
            child_task: prompt.into(),
        });
    }
    assert_eq!(
        f.task().obligations[0].completion_task_id.as_deref(),
        Some("first-child-task")
    );
    let registrations = f.store.agent_registrations("p").unwrap();
    assert_eq!(registrations.len(), 2);
    assert!(registrations
        .iter()
        .all(|registration| registration.source_id == "first-child-task"));
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "independent-child-task".into(),
        occurrence: "other-result".into(),
        success: true,
    });
    assert_eq!(f.task().obligations[0].status, "open");
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "first-child-task".into(),
        occurrence: "result".into(),
        success: true,
    });
    assert_eq!(f.task().obligations[0].status, "settling");
}
#[test]
fn a02_owner_cancel_closes_sources_without_faking_physical_completion() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    assert_eq!(f.task().state, ExecutionState::Cancelled);
    assert_eq!(f.task().obligations[0].status, "open");
    assert_eq!(f.task().obligations[0].dispatch_state, "cancel_requested");
    assert!(!f.store.agent_registrations("p").unwrap()[0].live);
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "child".into(),
        occurrence: "physical-cancellation".into(),
        success: false,
    });
    assert_eq!(f.task().obligations[0].status, "cancelled");
    assert_eq!(f.task().state, ExecutionState::Cancelled);
}
#[test]
fn a02_default_message_does_not_replace_an_independent_wait() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "new-task",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        prompt: "message-task".into(),
        target: None,
        run: None,
        now: 4,
        work: None,
        through: 0,
    });
    assert_eq!(f.task().state, ExecutionState::Waiting);
}

#[test]
fn a02_one_source_occurrence_reaches_multiple_tasks_without_conflict() {
    let f = Fixture::new();
    for (prompt, id) in [("p", "first"), ("second", "second")] {
        f.begin(prompt);
        f.apply(Operation::Subscribe {
            task: prompt.into(),
            prompt: prompt.into(),
            registration: Registration {
                id: id.into(),
                task_id: prompt.into(),
                source_id: "peer".into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
    }
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "peer".into(),
        occurrence: "one-result".into(),
        success: true,
    });
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(
        inbox[0].payload["task_ids"],
        serde_json::json!(["p", "second"])
    );
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "peer".into(),
        occurrence: "one-result".into(),
        success: true,
    });
    assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
}

#[test]
fn a02_artifact_receipt_advances_clock_once_and_survives_restart() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    let Outcome::Event(event) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "timer",
        "tick",
        "wait_recheck",
        serde_json::json!({"task_id":"p"}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: event.sequence,
        prompt: "wake".into(),
        target: None,
        run: None,
        now: 10,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: event.sequence,
        state: "accepted".into(),
        now: 11,
    });
    f.begin("wake");
    assert!(f
        .store
        .agent_lifecycle(Operation::Progress {
            task: "p".into(),
            prompt: "p".into(),
            receipt: "artifact-1".into(),
            now: 11,
        })
        .is_err());
    f.apply(Operation::Progress {
        task: "p".into(),
        prompt: "wake".into(),
        receipt: "artifact-1".into(),
        now: 12,
    });
    let recorded = f.task();
    assert_eq!(recorded.last_progress_at_ms, 12);
    let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
    reopened
        .agent_lifecycle(Operation::Progress {
            task: "p".into(),
            prompt: "wake".into(),
            receipt: "artifact-1".into(),
            now: 999,
        })
        .unwrap();
    assert_eq!(
        reopened.agent_tasks(Some("room"), Some("parent")).unwrap()[0],
        recorded
    );
}

#[test]
fn a02_corrupt_source_is_quarantined_without_poisoning_other_tasks() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    f.begin("independent");
    f.apply(Operation::Subscribe {
        task: "independent".into(),
        prompt: "independent".into(),
        registration: Registration {
            id: "other-reg".into(),
            task_id: "independent".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE agent_registrations SET payload='broken' WHERE id='reg'",
        [],
    )
    .unwrap();
    f.apply(Operation::SourceOutcome {
        now: 6,
        public_answer: None,
        room: "room".into(),
        source: "child".into(),
        occurrence: "terminal".into(),
        success: true,
    });
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    let blocked = tasks.iter().find(|t| t.task_id == "p").unwrap();
    assert_eq!(blocked.state, ExecutionState::Blocked);
    assert_eq!(
        tasks
            .iter()
            .find(|t| t.task_id == "independent")
            .unwrap()
            .state,
        ExecutionState::Working
    );
    assert!(f
        .store
        .agent_inbox("room", "parent", 0)
        .unwrap()
        .iter()
        .any(|e| e.kind == "source_completed" && e.payload["task_id"] == "independent"));
    let retained: i64 = db
        .query_row(
            "SELECT count(*) FROM agent_lifecycle_quarantine WHERE kind='registration'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retained, 1);
    assert!(f
        .store
        .agent_lifecycle(Operation::OwnerResponse {
            task: "p".into(),
            revision: blocked.blocked_revision,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: 20,
        })
        .is_err());
    f.apply(Operation::OwnerResponse {
        task: "p".into(),
        revision: blocked.blocked_revision,
        resume: false,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
        now: 20,
    });
    assert_eq!(
        f.store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .iter()
            .find(|t| t.task_id == "p")
            .unwrap()
            .state,
        ExecutionState::Cancelled
    );
}

#[test]
fn a02_urgent_steers_past_nonurgent_queue_but_never_uncertain_receipts() {
    let f = Fixture::new();
    let Outcome::Event(normal) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "normal",
        "peer_event",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    let mut urgent = occurrence(
        "room",
        "parent",
        "sender",
        "urgent",
        "message",
        serde_json::json!({}),
    );
    urgent.urgent = true;
    let Outcome::Event(urgent) = f.apply(Operation::Occur(urgent)) else {
        panic!()
    };
    assert_eq!(
        f.store
            .agent_delivery_front("room", "parent")
            .unwrap()
            .unwrap()
            .sequence,
        normal.sequence
    );
    assert_eq!(
        f.store
            .agent_urgent_delivery_front("room", "parent")
            .unwrap()
            .unwrap()
            .sequence,
        urgent.sequence
    );
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: urgent.sequence,
        prompt: "steer".into(),
        target: Some("running".into()),
        run: Some("run".into()),
        now: 1,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: urgent.sequence,
        state: "uncertain".into(),
        now: 1,
    });
    let mut later = occurrence(
        "room",
        "parent",
        "sender",
        "later",
        "message",
        serde_json::json!({}),
    );
    later.urgent = true;
    let Outcome::Event(later) = f.apply(Operation::Occur(later)) else {
        panic!()
    };
    assert_eq!(
        f.store
            .agent_urgent_delivery_front("room", "parent")
            .unwrap()
            .unwrap()
            .sequence,
        urgent.sequence
    );
    assert!(f
        .store
        .agent_lifecycle(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: later.sequence,
            prompt: "later".into(),
            target: Some("running".into()),
            run: Some("run".into()),
            now: 2,
            work: None,
            through: 0,
        })
        .is_err());
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: urgent.sequence,
        state: "accepted".into(),
        now: 2,
    });
    assert_eq!(
        f.store
            .agent_delivery_front("room", "parent")
            .unwrap()
            .unwrap()
            .sequence,
        normal.sequence
    );
    assert_eq!(
        f.store
            .agent_urgent_delivery_front("room", "parent")
            .unwrap()
            .unwrap()
            .sequence,
        later.sequence
    );
}

#[test]
fn a02_steered_request_settles_once_after_late_exact_acceptance() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "child".into(),
        prompt: "q".into(),
        run: Some("child-run".into()),
        now: 1,
    });
    let mut event = occurrence(
        "room",
        "child",
        "parent",
        "request",
        "message",
        serde_json::json!({"message":"a real answer is requested"}),
    );
    event.reply_requested = true;
    event.urgent = true;
    let Outcome::Event(event) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event,
    }) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "child".into(),
        sequence: event.sequence,
        prompt: format!("agent-event-child-{}", event.sequence),
        target: Some("q".into()),
        run: Some("child-run".into()),
        now: 2,
        work: None,
        through: 0,
    });
    f.apply(Operation::MarkShown {
        room: "room".into(),
        agent: "child".into(),
        sequences: vec![event.sequence],
        reader: None,
    });
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "child".into(),
        prompt: "q".into(),
        run: "child-run".into(),
        has_answer: true,
        cancelled: false,
        now: 5,
    });
    f.apply(Operation::SourceOutcome {
        now: 6,
        room: "room".into(),
        source: "q".into(),
        occurrence: "task-terminal-q".into(),
        success: true,
        public_answer: Some(serde_json::json!({"excerpt":"verified result"})),
    });
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
    f.begin("independent");
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "child".into(),
        sequence: event.sequence,
        state: "accepted".into(),
        now: 6,
    });
    let reply = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(reply.len(), 1);
    assert_eq!(reply[0].kind, "source_lost");
    assert_eq!(
        reply[0].payload["public_answer"],
        ReplyOutcome::no_answer("child")
    );
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "parent".into(),
        sequence: reply[0].sequence,
        handled: true,
        now: 7,
        reader: None,
    });
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    let sender = tasks.iter().find(|t| t.task_id == "p").unwrap();
    assert_eq!(sender.obligations[0].status, "satisfied");
    f.apply(Operation::SourceOutcome {
        now: 6,
        room: "room".into(),
        source: "q".into(),
        occurrence: "task-terminal-q".into(),
        success: true,
        public_answer: None,
    });
    assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
}

#[test]
fn a02_every_delivery_receipt_has_client_visible_text() {
    let f = Fixture::new();
    let receipt = |sequence: u64, state: &str| {
        let Outcome::Event(event) = f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "parent".into(),
            sequence,
            state: state.into(),
            now: 1,
        }) else {
            panic!()
        };
        receipt_notice(&event)
    };
    let attempt = |sequence: u64, target: Option<&str>, prompt: &str| {
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence,
            prompt: prompt.into(),
            target: target.map(Into::into),
            run: Some("run".into()),
            now: 1,
            work: None,
            through: 0,
        });
    };
    let mut steer = occurrence(
        "room",
        "parent",
        "sender",
        "steer",
        "message",
        serde_json::json!({}),
    );
    steer.urgent = true;
    let Outcome::Event(steer) = f.apply(Operation::Occur(steer)) else {
        panic!()
    };
    attempt(steer.sequence, Some("running"), "steer");
    assert_eq!(
        receipt(steer.sequence, "accepted"),
        format!(
            "Agent inbox: event {} accepted into the running turn",
            steer.sequence
        )
    );
    let Outcome::Event(queued) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "queued",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    attempt(queued.sequence, None, "first");
    assert!(receipt(queued.sequence, "rejected").contains("retained for the next turn"));
    attempt(queued.sequence, None, "second");
    assert!(receipt(queued.sequence, "uncertain").contains("delivery uncertain"));
    assert!(receipt(queued.sequence, "accepted").ends_with("accepted as a new turn"));
}

#[test]
fn row2174_finish_provider_event_submit_classifies_receipt_notice_kind() {
    let f = Fixture::new();
    let Outcome::Event(ev_ok) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "ok-turn",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_ok.sequence,
        prompt: "p-ok".into(),
        target: None,
        run: Some("run-1".into()),
        now: 1,
        work: None,
        through: 0,
    });
    f.apply(Operation::BindSubmission {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_ok.sequence,
        prompt: "p-ok".into(),
        target: None,
        run: "run-1".into(),
        submit_epoch: 1,
        before_send: true,
        now: 2,
    });
    let accepted = finish_provider_event_submit(
        &f.store,
        1,
        &crate::provider::FinishedProviderPromptSubmitJob {
            session_id: "room".into(),
            agent_id: "parent".into(),
            provider_run_id: "run-1".into(),
            prompt_id: "p-ok".into(),
            result: Ok(crate::provider::ProviderPromptSubmitAcknowledgement {
                resume_state: crate::provider::ProviderResumeState::default(),
            }),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        accepted.notice_kind,
        Some(crate::history::RuntimeNoticeKind::Internal)
    );

    let Outcome::Event(ev_conflict) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "conflict",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_conflict.sequence,
        prompt: "p-conflict".into(),
        target: Some("running".into()),
        run: Some("run-1".into()),
        now: 2,
        work: None,
        through: 0,
    });
    f.apply(Operation::BindSubmission {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_conflict.sequence,
        prompt: "p-conflict".into(),
        target: Some("running".into()),
        run: "run-1".into(),
        submit_epoch: 1,
        before_send: true,
        now: 3,
    });
    let conflict = finish_provider_event_submit(
        &f.store,
        1,
        &crate::provider::FinishedProviderPromptSubmitJob {
            session_id: "room".into(),
            agent_id: "parent".into(),
            provider_run_id: "run-1".into(),
            prompt_id: "p-conflict".into(),
            result: Err(DaemonError::OpenCodeSteerConflict),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        conflict.notice_kind,
        Some(crate::history::RuntimeNoticeKind::Internal)
    );
}

#[test]
fn a02_rejected_submission_withdraws_only_untouched_admission() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::Withdraw { task: "p".into() });
    assert!(f
        .store
        .agent_tasks(Some("room"), Some("parent"))
        .unwrap()
        .is_empty());
    f.begin("p2");
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p2".into(),
        run: Some("run".into()),
        id: "obligation".into(),
        kind: "delegate".into(),
        resource: Some("child".into()),
        now: 1,
    });
    assert!(f
        .store
        .agent_lifecycle(Operation::Withdraw { task: "p2".into() })
        .is_err());
    assert_eq!(f.task().obligations.len(), 1);
}

// MP-08/MP-09/MP-10/MP-11 #914 review regressions.
fn waiting_with_deadline_wake(f: &Fixture) -> InboxEvent {
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "p",
        "deadline",
        "deadline_reached",
        serde_json::json!({"task_id":"p"}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        prompt: "wake".into(),
        target: None,
        run: None,
        now: 4,
        work: None,
        through: 0,
    });
    assert_eq!(f.task().state, ExecutionState::Working);
    e
}

#[test]
fn a02_review_rejected_wake_returns_the_task_to_its_wait() {
    // Rejected before admission, and after admission but before provider I/O.
    for admission in [None, Some(None), Some(Some("run"))] {
        let f = Fixture::new();
        let e = waiting_with_deadline_wake(&f);
        if let Some(run) = admission {
            f.apply(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: "parent".into(),
                prompt: "wake".into(),
                run: run.map(str::to_owned),
                now: 5,
            });
        }
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            state: "rejected".into(),
            now: 5,
        });
        let t = f.task();
        assert_eq!(t.state, ExecutionState::Waiting, "admission={admission:?}");
        assert!(t.wait.is_some());
        assert_eq!(t.pending_prompt_id, None);
    }
}

#[test]
fn a02_review_wake_wait_is_consumed_at_provider_io() {
    let f = Fixture::new();
    let event = waiting_with_deadline_wake(&f);
    let wait = f.task().wait.unwrap();
    f.begin("wake");
    assert_eq!(f.task().wait.as_ref(), Some(&wait));
    let bind = || Operation::BindSubmission {
        room: "room".into(),
        agent: "parent".into(),
        sequence: event.sequence,
        prompt: "wake".into(),
        target: None,
        run: "run".into(),
        submit_epoch: 1,
        before_send: true,
        now: 6,
    };
    f.apply(bind());
    assert!(f.task().wait.is_none());
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: event.sequence,
        state: "accepted".into(),
        now: 7,
    });
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "wake".into(),
        registrations: vec!["reg".into()],
        cursor: event.sequence,
        deadline: Some(80_000),
        reason: "next result".into(),
        now: 8,
    });
    // Reconciliation of the same submission cannot consume a new wait.
    let next_wait = f.task().wait;
    f.apply(bind());
    assert_eq!(f.task().wait, next_wait);
    f.settle("wake", true);
    assert_eq!(f.task().state, ExecutionState::Waiting);
}

#[test]
fn a02_review_failed_turn_on_blocked_task_does_not_abort_settlement() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "owner must choose".into(),
    });
    let before = f.task();
    end_failed_turn(&f.store, &before, "Provider run failed".into())
        .expect("an already blocked task keeps its owner action");
    assert_eq!(f.task(), before);
}

#[test]
fn spawn_receipt_quarantines_an_unreadable_historical_task() {
    let f = Fixture::new();
    f.begin("old");
    f.settle("old", true);
    f.begin("p");
    f.register();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    let raw: String = db
        .query_row(
            "UPDATE agent_tasks SET payload=json_set(payload,'$.state','cancelled','$.owner_action','browser_access') WHERE task_id='old' RETURNING payload",
            [],
            |row| row.get(0),
        )
        .unwrap();

    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    let historical = tasks.iter().find(|task| task.task_id == "old").unwrap();
    let spawning = tasks.iter().find(|task| task.task_id == "p").unwrap();
    assert_eq!(historical.state, ExecutionState::Blocked);
    assert!(historical.reason.contains("agent_tasks"));
    assert!(historical.reason.contains("old"));
    assert_eq!(spawning.obligations[0].dispatch_state, "accepted");
    let retained: String = db
        .query_row(
            "SELECT payload FROM agent_lifecycle_quarantine WHERE kind='task' AND id='old'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained, raw);
}

#[test]
fn a02_review_late_rejected_dispatch_receipt_cannot_corrupt_done_task() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::RegisterObligation {
        owner: "owner".into(),
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p".into(),
        run: Some("run".into()),
        id: "message".into(),
        kind: "message".into(),
        resource: Some("peer".into()),
        now: 1,
    });
    let receipt = |accepted| {
        f.store.agent_lifecycle(Operation::DispatchReceipt {
            id: "message".into(),
            accepted,
            resource: Some("peer".into()),
        })
    };
    receipt(true).unwrap();
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Done);
    let _ = receipt(false);
    let _ = receipt(true);
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    assert_eq!(tasks.len(), 1, "no quarantine task: {tasks:?}");
    assert_eq!(tasks[0].state, ExecutionState::Done);
    assert_eq!(tasks[0].obligations[0].status, "satisfied");
}

#[test]
fn a02_review_two_parents_delegating_to_one_child_bind_distinct_child_tasks() {
    let f = Fixture::new();
    for parent in ["parent", "parent2"] {
        let prompt = format!("{parent}-turn");
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: parent.into(),
            prompt: prompt.clone(),
            run: Some(format!("{parent}-run")),
            now: 1,
        });
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: parent.into(),
            prompt,
            run: Some(format!("{parent}-run")),
            id: format!("{parent}-delegation"),
            kind: "delegate".into(),
            resource: Some("child".into()),
            now: 1,
        });
        f.apply(Operation::DispatchReceipt {
            id: format!("{parent}-delegation"),
            accepted: true,
            resource: Some("child".into()),
        });
    }
    for (parent, prompt) in [("parent", "child-task-1"), ("parent2", "child-task-2")] {
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: prompt.into(),
            run: Some("child-run".into()),
            now: 2,
        });
        f.apply(Operation::BindDelegate {
            parent_task: format!("{parent}-turn"),
            child_task: prompt.into(),
        });
    }
    let bound = |agent: &str| {
        f.store.agent_tasks(Some("room"), Some(agent)).unwrap()[0].obligations[0]
            .completion_task_id
            .clone()
    };
    assert_eq!(bound("parent").as_deref(), Some("child-task-1"));
    assert_eq!(bound("parent2").as_deref(), Some("child-task-2"));
}

// MP-08/MP-10/MP-11 #914 round 3: task creation is not delegation order.
#[test]
fn a02_r3_reverse_parent_creation_binds_in_delegation_order() {
    let f = Fixture::new();
    for parent in ["older", "newer"] {
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: parent.into(),
            prompt: format!("{parent}-turn"),
            run: Some(format!("{parent}-run")),
            now: 1,
        });
    }
    for parent in ["newer", "older"] {
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: parent.into(),
            prompt: format!("{parent}-turn"),
            run: Some(format!("{parent}-run")),
            id: format!("{parent}-delegate"),
            kind: "delegate".into(),
            resource: Some("child".into()),
            now: 2,
        });
        f.apply(Operation::DispatchReceipt {
            id: format!("{parent}-delegate"),
            accepted: true,
            resource: Some("child".into()),
        });
    }
    for (parent, prompt) in [("newer", "first-child"), ("older", "second-child")] {
        // Repeat Begin just as admission and dispatch do: never consume two parents.
        for _ in 0..2 {
            f.apply(Operation::Begin {
                owner: "owner".into(),
                room: "room".into(),
                agent: "child".into(),
                prompt: prompt.into(),
                run: Some("child-run".into()),
                now: 3,
            });
            f.apply(Operation::BindDelegate {
                parent_task: format!("{parent}-turn"),
                child_task: prompt.into(),
            });
        }
    }
    for (parent, prompt) in [("newer", "first-child"), ("older", "second-child")] {
        let t = f
            .store
            .agent_tasks(Some("room"), Some(parent))
            .unwrap()
            .remove(0);
        assert_eq!(t.obligations[0].completion_task_id.as_deref(), Some(prompt));
        assert_eq!(
            f.store.agent_registrations(&t.task_id).unwrap()[0].source_id,
            prompt
        );
    }
}

// MP-08/MP-10/MP-11: rejected attempts must not renew their timeout indefinitely.
#[test]
fn a02_r3_rejected_first_message_settles_without_task_rows() {
    let f = Fixture::new();
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "child",
        "parent",
        "first-message",
        "message",
        serde_json::json!({"message":"work"}),
    ))) else {
        panic!()
    };
    for now in [10, 10 + SWEEP_MS, 10 + DELIVERY_TIMEOUT_MS - 1] {
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "child".into(),
            sequence: e.sequence,
            prompt: "rejected".into(),
            target: None,
            run: None,
            now,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "child".into(),
            sequence: e.sequence,
            state: "rejected".into(),
            now,
        });
        assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
        let Outcome::Swept(changed) = f.apply(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        }) else {
            panic!()
        };
        assert!(changed.is_empty());
    }
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: 10 + DELIVERY_TIMEOUT_MS,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!()
    };
    assert!(
        changed.is_empty(),
        "a failed start cannot create an owner decision"
    );
    assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
    assert_eq!(
        f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
        "failed",
        "a refusal before any provider I/O ends as failed and fences nothing"
    );
    assert!(f
        .store
        .agent_delivery_front("room", "child")
        .unwrap()
        .is_none());
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: 10 + DELIVERY_TIMEOUT_MS + SWEEP_MS,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!()
    };
    assert!(
        changed.is_empty(),
        "the terminal delivery does not emit an owner transition"
    );
}

#[test]
fn a02_review_timed_out_delivery_leaves_every_task_alone() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "peer",
        "unrelated-message",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        prompt: "message-turn".into(),
        target: None,
        run: Some("run".into()),
        now: 10,
        work: None,
        through: 0,
    });
    f.apply(Operation::Sweep {
        now: 10 + DELIVERY_TIMEOUT_MS,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let tasks = f.store.agent_tasks(Some("room"), Some("parent")).unwrap();
    let waiting = tasks.iter().find(|t| t.task_id == "p").unwrap();
    assert_eq!(waiting.state, ExecutionState::Waiting);
    assert!(
        tasks.iter().all(|t| !t.task_id.starts_with("delivery-")),
        "the kernel settles the delivery; no card asks the owner"
    );
}

#[test]
fn a02_review_queued_working_task_is_not_a_missing_executor() {
    let f = Fixture::new();
    f.begin("p");
    let t = f.task();
    let late = t.last_progress_at_ms + DELIVERY_TIMEOUT_MS;
    assert!(lacks_live_executor(&t, late, false, false));
    assert!(!lacks_live_executor(&t, late, true, false));
    assert!(!lacks_live_executor(&t, late, false, true));
}

#[test]
fn a02_review_delivery_receipt_classification() {
    let busy = Err(error("target agent is busy"));
    // A non-structured adapter write is its only acceptance receipt.
    assert_eq!(delivery_receipt_state(Some(&Ok(true)), false), "accepted");
    assert_eq!(delivery_receipt_state(Some(&Ok(true)), true), "submitting");
    assert_eq!(delivery_receipt_state(Some(&Ok(false)), true), "rejected");
    assert_eq!(delivery_receipt_state(Some(&busy), true), "uncertain");
    // Nothing reached the provider: retain for a later wake, never uncertain.
    assert_eq!(delivery_receipt_state(None, true), "rejected");
}

#[test]
fn a02_r4_inflight_after_refusal_gets_full_delivery_timeout() {
    // MP-08/MP-10/MP-11: a refusal cannot shorten a later admitted attempt.
    eprintln!("case a02_r4_submitting_after_refusal_gets_full_delivery_timeout");
    a02_r4_admission_after_refusal_gets_full_delivery_timeout("submitting");
    eprintln!("case a02_r4_uncertain_after_refusal_gets_full_delivery_timeout");
    a02_r4_admission_after_refusal_gets_full_delivery_timeout("uncertain");
}

fn a02_r4_admission_after_refusal_gets_full_delivery_timeout(receipt: &str) {
    let f = Fixture::new();
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "child",
        "parent",
        "retry",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    for now in [10, 90_010] {
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "child".into(),
            sequence: e.sequence,
            prompt: "delivery".into(),
            target: None,
            run: None,
            now,
            work: None,
            through: 0,
        });
        if now == 10 || receipt == "uncertain" {
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "child".into(),
                sequence: e.sequence,
                state: if now == 10 { "rejected" } else { receipt }.into(),
                now,
            });
        }
    }
    f.apply(Operation::Sweep {
        now: 120_010,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    let event = f
        .store
        .agent_delivery_front("room", "child")
        .unwrap()
        .unwrap();
    assert_eq!(
        event.state, receipt,
        "a refusal must not consume in-flight time"
    );
    assert_eq!(event.attempted_at_ms, Some(90_010));
    f.apply(Operation::Sweep {
        now: 90_010 + DELIVERY_TIMEOUT_MS - 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
    // The kernel settles an attempt only once a full delivery window has passed since it began.
    let settled = |now: u64| {
        f.store
            .agent_interrupted_deliveries(now.saturating_sub(DELIVERY_TIMEOUT_MS))
            .unwrap()
            .len()
    };
    assert_eq!(settled(90_010 + DELIVERY_TIMEOUT_MS), 0);
    assert_eq!(settled(90_010 + DELIVERY_TIMEOUT_MS + 1), 1);
    f.apply(Operation::Sweep {
        now: 90_010 + DELIVERY_TIMEOUT_MS + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
}

#[test]
fn a02_r5_late_steer_rejection_retries_idle_before_or_after_timeout() {
    // MP-08/MP-10: late busy refusals must leave an idle delivery opportunity.
    eprintln!("case a02_r5_late_steer_rejection_before_timeout_retries_idle");
    late_steer_rejection_retries_idle(false);
    eprintln!("case a02_r5_late_steer_rejection_after_timeout_retries_idle");
    late_steer_rejection_retries_idle(true);
}

fn late_steer_rejection_retries_idle(timed_out: bool) {
    let f = Fixture::new();
    let attempted_at = crate::session::unix_epoch_ms() - if timed_out { 130_000 } else { 100_000 };
    let idle_at = attempted_at
        + if timed_out {
            150_000
        } else {
            DELIVERY_TIMEOUT_MS
        };
    let mut e = occurrence(
        "room",
        "child",
        "parent",
        "late-steer",
        "message",
        serde_json::json!({}),
    );
    e.urgent = true;
    let Outcome::Event(e) = f.apply(Operation::Occur(e)) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        prompt: "steer".into(),
        target: Some("ending-turn".into()),
        run: Some("run".into()),
        now: attempted_at,
        work: None,
        through: 0,
    });
    f.apply(Operation::BindSubmission {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        prompt: "steer".into(),
        target: Some("ending-turn".into()),
        run: "run".into(),
        submit_epoch: 7,
        before_send: true,
        now: attempted_at,
    });
    if timed_out {
        f.apply(Operation::Sweep {
            now: attempted_at + DELIVERY_TIMEOUT_MS,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        });
        assert_eq!(
            f.store
                .agent_delivery_front("room", "child")
                .unwrap()
                .unwrap()
                .state,
            "submitting",
            "the sweep asks no owner and leaves the attempt to the kernel's settlement"
        );
    }
    // Exercise the real structured-submit reconciliation seam, including its
    // exact run/epoch binding and a receipt that arrives after the delivery window.
    let finished = crate::provider::FinishedProviderPromptSubmitJob {
        session_id: "room".into(),
        agent_id: "child".into(),
        prompt_id: "steer".into(),
        provider_run_id: "run".into(),
        result: Err(crate::error::DaemonError::ProviderPromptSteerRejected {
            source: Box::new(error("target turn ended")),
        }),
        settlement_retry_attempt: 0,
        failure: crate::provider::DeliveryFailureReport::Unreported,
    };
    let receipt = finish_provider_event_submit(&f.store, 7, &finished)
        .unwrap()
        .unwrap();
    assert!(
        f.store
            .agent_tasks(None, None)
            .unwrap()
            .iter()
            .all(|t| t.state != ExecutionState::Blocked),
        "an exact late receipt must close the synthetic delivery task"
    );
    assert!(receipt.steered);
    assert!(receipt
        .notice
        .unwrap()
        .contains("retained for the next turn"));
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: idle_at,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!()
    };
    assert!(
        changed.is_empty(),
        "a busy refusal cannot consume the idle retry"
    );
    assert_eq!(
        f.store
            .agent_delivery_front("room", "child")
            .unwrap()
            .unwrap()
            .state,
        "pending"
    );
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        prompt: "idle-retry".into(),
        target: None,
        run: Some("next-run".into()),
        now: idle_at,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        state: "accepted".into(),
        now: idle_at,
    });
    assert_eq!(
        f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
        "accepted"
    );
}

#[test]
fn a02_r5_idle_refusal_clock_starts_at_receipt() {
    let f = Fixture::new();
    let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
        "room",
        "child",
        "parent",
        "idle-refusal",
        "peer_event",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    let now = crate::session::unix_epoch_ms();
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        prompt: "idle".into(),
        target: None,
        run: None,
        now: now - 100_000,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        state: "rejected".into(),
        now: crate::session::unix_epoch_ms(),
    });
    // Only the refusal budget is under test, rather than the attempt window.
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let at: i64 = db
        .query_row(
            "SELECT first_refused_at_ms FROM agent_inbox_refusals WHERE sequence=?1",
            [sql_integer(e.sequence).unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        at as u64 >= now,
        "receipt time must start the idle-refusal clock"
    );
    f.apply(Operation::Sweep {
        now: now + 30_000,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert_eq!(
        f.store
            .agent_delivery_front("room", "child")
            .unwrap()
            .unwrap()
            .state,
        "pending"
    );
    f.apply(Operation::Sweep {
        now: at as u64 + DELIVERY_TIMEOUT_MS,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert_eq!(
        f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
        "failed"
    );
}

#[test]
fn a02_r5_damaged_refusal_clock_is_quarantined_without_aborting_sweep() {
    // MP-08/MP-10: isolate damaged clocks while supervising other Rooms normally.
    eprintln!("case a02_r5_text_refusal_clock_is_quarantined_without_aborting_sweep");
    damaged_refusal_clock_is_quarantined(rusqlite::types::Value::Text("damaged".into()));
    eprintln!("case a02_r5_negative_refusal_clock_is_quarantined_without_aborting_sweep");
    damaged_refusal_clock_is_quarantined(rusqlite::types::Value::Integer(-1));
}

fn damaged_refusal_clock_is_quarantined(clock: rusqlite::types::Value) {
    let f = Fixture::new();
    let mut sequences = Vec::new();
    for room in ["damaged-room", "healthy-room"] {
        let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
            room,
            "child",
            "parent",
            "refused",
            "message",
            serde_json::json!({}),
        ))) else {
            panic!()
        };
        f.apply(Operation::Attempt {
            room: room.into(),
            agent: "child".into(),
            sequence: e.sequence,
            prompt: room.into(),
            target: None,
            run: None,
            now: 10,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: room.into(),
            agent: "child".into(),
            sequence: e.sequence,
            state: "rejected".into(),
            now: 10,
        });
        sequences.push(e.sequence);
    }
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE agent_inbox_refusals SET first_refused_at_ms=?2 WHERE sequence=?1",
        params![sql_integer(sequences[0]).unwrap(), clock],
    )
    .unwrap();
    let expected_raw: String = db.query_row(
        "SELECT typeof(first_refused_at_ms) || ':' || hex(CAST(first_refused_at_ms AS BLOB)) FROM agent_inbox_refusals WHERE sequence=?1",
        [sql_integer(sequences[0]).unwrap()], |r| r.get(0),
    ).unwrap();
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: 120_010,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!()
    };
    assert_eq!(
        changed.len(),
        1,
        "only the damaged delivery requires an owner transition"
    );
    let damaged = changed
        .iter()
        .find(|t| t.room_id == "damaged-room")
        .unwrap();
    assert_eq!(damaged.state, ExecutionState::Blocked);
    assert!(
        damaged.reason.contains("quarantined"),
        "owner must see the damaged clock"
    );
    assert_eq!(
        f.store.agent_inbox("healthy-room", "child", 0).unwrap()[0].state,
        "failed"
    );
    let retained: String = db
        .query_row(
            "SELECT payload FROM agent_lifecycle_quarantine WHERE kind='refusal-clock' AND id=?1",
            [sequences[0].to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        retained, expected_raw,
        "retain the damaged clock for owner reconciliation"
    );
    let remaining: i64 = db
        .query_row("SELECT count(*) FROM agent_inbox_refusals", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(remaining, 0);
    let Outcome::Swept(changed) = f.apply(Operation::Sweep {
        now: 150_010,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    }) else {
        panic!()
    };
    assert!(
        changed.is_empty(),
        "quarantine must project one owner transition"
    );
}

// MP-08/MP-10/MP-11: pre-work can receive a refusal after Sweep captured now.
#[test]
fn a02_r6_delivery_clocks_tolerate_sweep_receipt_race() {
    for receipt in ["rejected", "uncertain", "submitting"] {
        for ahead in [1, DELIVERY_TIMEOUT_MS, DELIVERY_TIMEOUT_MS + 1] {
            let f = Fixture::new();
            let now = 10;
            let at = now + ahead;
            let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
                "room",
                "child",
                "parent",
                "sweep-race",
                "peer_event",
                serde_json::json!({}),
            ))) else {
                panic!()
            };
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "child".into(),
                sequence: e.sequence,
                prompt: "delivery".into(),
                target: None,
                run: None,
                now: if receipt == "rejected" { now } else { at },
                work: None,
                through: 0,
            });
            if receipt != "submitting" {
                f.apply(Operation::Receipt {
                    room: "room".into(),
                    agent: "child".into(),
                    sequence: e.sequence,
                    state: receipt.into(),
                    now: at,
                });
            }
            f.apply(Operation::Sweep {
                now,
                vault_wait_recipients: Vec::new(),
                busy_recipients: Vec::new(),
                held_work: Vec::new(),
            });
            let expected = if ahead > DELIVERY_TIMEOUT_MS && receipt == "rejected" {
                "failed"
            } else if receipt == "rejected" {
                "pending"
            } else {
                receipt
            };
            assert_eq!(
                f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
                expected,
                "receipt={receipt}, ahead={ahead}"
            );
            if ahead <= DELIVERY_TIMEOUT_MS {
                assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
                f.apply(Operation::Sweep {
                    now: at + DELIVERY_TIMEOUT_MS - 1,
                    vault_wait_recipients: Vec::new(),
                    busy_recipients: Vec::new(),
                    held_work: Vec::new(),
                });
                assert!(f.store.agent_tasks(None, None).unwrap().is_empty());
                f.apply(Operation::Sweep {
                    now: at + DELIVERY_TIMEOUT_MS,
                    vault_wait_recipients: Vec::new(),
                    busy_recipients: Vec::new(),
                    held_work: Vec::new(),
                });
                // A refusal before any provider I/O ends as failed; an unconfirmed attempt is
                // left to the kernel's settlement, never to an owner card.
                assert_eq!(
                    f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
                    if receipt == "rejected" {
                        "failed"
                    } else {
                        receipt
                    }
                );
            }
        }
    }
}

// A late exact receipt settles the delivery, and an unrelated blocked task stays as it was.
#[test]
fn a02_r6_late_receipts_leave_unrelated_blocked_tasks_alone() {
    for receipt in ["accepted", "uncertain", "rejected"] {
        let f = Fixture::new();
        f.begin("real-task");
        f.apply(Operation::Block {
            task: "real-task".into(),
            prompt: "real-task".into(),
            reason: "unrelated owner action".into(),
        });
        let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "peer",
            "late-receipt",
            "message",
            serde_json::json!({}),
        ))) else {
            panic!()
        };
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            prompt: "delivery".into(),
            target: None,
            run: None,
            now: 10,
            work: None,
            through: 0,
        });
        f.apply(Operation::Sweep {
            now: 10 + DELIVERY_TIMEOUT_MS,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            state: receipt.into(),
            now: 10 + DELIVERY_TIMEOUT_MS,
        });
        let tasks = f.store.agent_tasks(None, None).unwrap();
        assert!(tasks.iter().all(|t| !t.task_id.starts_with("delivery-")));
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.task_id == "real-task")
                .unwrap()
                .state,
            ExecutionState::Blocked
        );
    }
}

// MP-08/MP-10/MP-11 security F1: admission pressure is recipient-local.
fn security_fill_inbox(f: &Fixture, agent: &str, state: &str) {
    let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let tx = db.transaction().unwrap();
    for n in 0..1024 {
        let mut e = occurrence(
            "room",
            agent,
            "sender",
            &format!("fill-{n}"),
            "message",
            serde_json::json!({}),
        );
        tx.execute("INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,?2,?3,?4,'{}')", params![e.room_id,e.agent_id,e.source_id,e.occurrence_id]).unwrap();
        e.sequence = tx.last_insert_rowid() as u64;
        e.state = state.into();
        tx.execute(
            "UPDATE agent_inbox SET payload=?2 WHERE sequence=?1",
            params![sql_integer(e.sequence).unwrap(), encode(&e).unwrap()],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}
#[test]
fn a02_security_f1_full_recipient_cannot_abort_source_outcome() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "healthy".into(),
        prompt: "healthy-task".into(),
        run: None,
        now: 1,
    });
    f.apply(Operation::Subscribe {
        task: "healthy-task".into(),
        prompt: "healthy-task".into(),
        registration: Registration {
            id: "healthy-reg".into(),
            task_id: "healthy-task".into(),
            source_id: "child".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    security_fill_inbox(&f, "parent", "pending");
    f.apply(Operation::SourceOutcome {
        now: 6,
        room: "room".into(),
        source: "child".into(),
        occurrence: "completion".into(),
        success: true,
        public_answer: None,
    });
    assert_eq!(f.store.agent_inbox("room", "healthy", 0).unwrap().len(), 1);
    assert!(f
        .store
        .agent_inbox("room", "parent", 1024)
        .unwrap()
        .iter()
        .any(|e| e.kind == "source_completed"));
    assert!(!f.store.agent_registrations("p").unwrap()[0].live);
}
#[test]
fn a02_security_f1_full_recipient_cannot_abort_deadline_sweep() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", true);
    security_fill_inbox(&f, "parent", "pending");
    f.apply(Operation::Sweep {
        now: LATER_SWEEP_MS + 1,
        vault_wait_recipients: Vec::new(),
        busy_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    assert!(f
        .store
        .agent_inbox("room", "parent", 1024)
        .unwrap()
        .iter()
        .any(|e| e.kind == "deadline_reached"));
}
#[test]
fn a02_security_f1_accepted_history_does_not_exhaust_admission() {
    let f = Fixture::new();
    security_fill_inbox(&f, "parent", "accepted");
    let Outcome::Event(fresh) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "fresh",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    assert_eq!(fresh.state, "pending");
    // Row 780: the delivered window ages where a message enters it (`save_event`), not at
    // admission, which only adds pending rows. Accept the fresh message and never acknowledge it.
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: fresh.sequence,
        prompt: "fresh".into(),
        target: None,
        run: None,
        now: 10,
        work: None,
        through: 0,
    });
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: fresh.sequence,
        state: "accepted".into(),
        now: 11,
    });
    assert_eq!(security_delivered_messages(&f, "parent"), 256);
    let kept: String = Connection::open(f.root.join("state.sqlite"))
        .unwrap()
        .query_row(
            "SELECT json_extract(payload,'$.state') FROM agent_inbox WHERE sequence=?1",
            [sql_integer(fresh.sequence).unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "accepted");
}
#[test]
fn a02_security_f1_never_acknowledged_flood_keeps_delivered_window_bounded() {
    let f = Fixture::new();
    for n in 0..300u64 {
        let Outcome::Event(e) = f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "sender",
            &format!("flood-{n}"),
            "message",
            serde_json::json!({}),
        ))) else {
            panic!()
        };
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            prompt: format!("flood-{n}"),
            target: None,
            run: None,
            now: 10 + n,
            work: None,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: e.sequence,
            state: "accepted".into(),
            now: 10 + n,
        });
        let delivered = security_delivered_messages(&f, "parent");
        assert_eq!(delivered, (n + 1).min(256) as i64, "after message {n}");
    }
    assert!(matches!(
        f.apply(Operation::Occur(occurrence(
            "room",
            "parent",
            "sender",
            "after-flood",
            "message",
            serde_json::json!({}),
        ))),
        Outcome::Event(ref e) if e.state == "pending"
    ));
}
/// Accepted and acknowledged messages of `agent`: the delivered window `age_delivered_events` bounds.
fn security_delivered_messages(f: &Fixture, agent: &str) -> i64 {
    Connection::open(f.root.join("state.sqlite"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM agent_inbox WHERE agent_id=?1 AND json_extract(payload,'$.kind')='message' AND json_extract(payload,'$.state') IN ('accepted','acknowledged')",
            [agent],
            |r| r.get(0),
        )
        .unwrap()
}
#[test]
fn a02_security_f1_done_task_closes_registrations() {
    let f = Fixture::new();
    f.begin("p");
    f.apply(Operation::Subscribe {
        task: "p".into(),
        prompt: "p".into(),
        registration: Registration {
            id: "passive".into(),
            task_id: "p".into(),
            source_id: "peer".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: false,
        },
    });
    f.settle("p", true);
    assert_eq!(f.task().state, ExecutionState::Done);
    assert!(!f.store.agent_registrations("p").unwrap()[0].live);
}
#[test]
fn a02_security_f2_reused_child_id_cannot_recover_old_answer() {
    let f = Fixture::new();
    f.apply(Operation::SourceOutcome {
        now: 6,
        room: "room".into(),
        source: "child".into(),
        occurrence: "deleted-child-result".into(),
        success: true,
        public_answer: Some(serde_json::json!("old answer")),
    });
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    assert_eq!(f.task().obligations[0].status, "open");
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
}
#[test]
fn a02_security_f4_unattributed_child_task_cannot_bind_delegation() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "child".into(),
        prompt: "peer-request".into(),
        run: Some("child-run".into()),
        now: 2,
    });
    assert!(f.task().obligations[0].completion_task_id.is_none());
    f.apply(Operation::SourceOutcome {
        now: 6,
        room: "room".into(),
        source: "peer-request".into(),
        occurrence: "peer-answer".into(),
        success: true,
        public_answer: Some(serde_json::json!("peer-controlled")),
    });
    assert_eq!(f.task().obligations[0].status, "open");
    assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
}

// MP-08/MP-10/MP-11 F4: exact accepted task recovery covers a fast child.
#[test]
fn a02_security_f4_parent_task_binds_after_peer_task_and_fast_completion() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    for prompt in ["peer-first", "parent-request"] {
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: prompt.into(),
            run: None,
            now: 2,
        });
        f.apply(Operation::SourceOutcome {
            now: 6,
            room: "room".into(),
            source: prompt.into(),
            occurrence: format!("{prompt}-result"),
            success: true,
            public_answer: Some(serde_json::json!(prompt)),
        });
        f.apply(Operation::SourceOutcome {
            now: 6,
            room: "room".into(),
            source: "child".into(),
            occurrence: format!("{prompt}-agent-result"),
            success: true,
            public_answer: Some(serde_json::json!(prompt)),
        });
    }
    assert_eq!(f.task().obligations[0].status, "open");
    f.apply(Operation::BindDelegate {
        parent_task: "p".into(),
        child_task: "parent-request".into(),
    });
    assert_eq!(
        f.task().obligations[0].completion_task_id.as_deref(),
        Some("parent-request")
    );
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].payload["public_answer"], "parent-request");
}
#[test]
fn a02_security_f4_accepted_parent_message_binds_exact_task() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    let Outcome::Event(e) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: occurrence(
            "room",
            "child",
            "parent",
            "work-message",
            "message",
            serde_json::json!({"message":"do the delegated work"}),
        ),
    }) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        prompt: "child-message-task".into(),
        target: None,
        run: None,
        now: 2,
        work: None,
        through: 0,
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "child".into(),
        prompt: "child-message-task".into(),
        run: None,
        now: 2,
    });
    assert!(f.task().obligations[0].completion_task_id.is_none());
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "child".into(),
        sequence: e.sequence,
        state: "accepted".into(),
        now: 3,
    });
    assert_eq!(
        f.task().obligations[0].completion_task_id.as_deref(),
        Some("child-message-task")
    );
}

// MP-08/MP-10/MP-11 F4: cancellation after admission cannot reject an accepted prompt.
#[test]
fn a02_security_f4_cancelled_parent_does_not_bind_or_reject_accepted_child() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: Some("child".into()),
    });
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "child".into(),
        prompt: "child-task".into(),
        run: None,
        now: 2,
    });
    f.apply(Operation::CancelTask {
        task: "p".into(),
        owner: "owner".into(),
        revision: f.task().revision,
    });
    f.apply(Operation::BindDelegate {
        parent_task: "p".into(),
        child_task: "child-task".into(),
    });
    assert_eq!(f.task().state, ExecutionState::Cancelled);
    assert!(f.task().obligations[0].completion_task_id.is_none());
}

#[test]
fn a02_security_g11_workflow_run_receipt_reconciles_fast_and_late_completion() {
    for early in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "workflow-obligation".into(),
            kind: "workflow_run".into(),
            resource: Some("workflow-ref".into()),
            now: 1,
        });
        let completed = || Operation::SourceOutcome {
            now: 6,
            public_answer: None,
            room: "room".into(),
            source: "completed-run".into(),
            occurrence: "terminal-run".into(),
            success: true,
        };
        if early {
            f.apply(completed());
        }
        f.apply(Operation::DispatchReceipt {
            id: "workflow-obligation".into(),
            accepted: true,
            resource: Some("completed-run".into()),
        });
        let regs = f.store.agent_registrations("p").unwrap();
        assert_eq!(
            regs.len(),
            1,
            "MP-08 / MP-10 / MP-11 G11: actual workflow_run kind needs completion registration"
        );
        assert_eq!(regs[0].source_id, "completed-run");
        if !early {
            f.apply(completed());
        }
        assert_eq!(f.task().obligations[0].status, "settling");
        let event = f
            .store
            .agent_inbox("room", "parent", 0)
            .unwrap()
            .pop()
            .unwrap();
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
            handled: true,
            now: 3,
            reader: None,
        });
        f.settle("p", true);
        assert_eq!(f.task().state, ExecutionState::Done);
        assert!(f.task().obligations.iter().all(|o| o.status == "satisfied"));
    }
}

#[test]
fn mp08_mp10_mp11_a07_handoff_completion_registers_durable_wake_and_deduplicates_races() {
    for early in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "handoff-obligation".into(),
            kind: "hand_off".into(),
            resource: None,
            now: 1,
        });
        let completed = || Operation::SourceOutcome {
            public_answer: Some(
                serde_json::json!({"status":"completed","next":"Re-read the actual rules and verify the intended diff"}),
            ),
            room: "room".into(),
            source: "handoff-handoff-obligation".into(),
            occurrence: "owner-completed".into(),
            success: true,
            now: 2,
        };
        if early {
            f.apply(completed());
        }
        f.apply(Operation::DispatchReceipt {
            id: "handoff-obligation".into(),
            accepted: true,
            resource: Some("handoff-handoff-obligation".into()),
        });
        let regs = f.store.agent_registrations("p").unwrap();
        assert_eq!(
            regs.len(),
            1,
            "MP-08/MP-10/MP-11 A07 S01/S02: owner completion must be a kernel-owned durable wake"
        );
        assert_eq!(regs[0].id, "completion-handoff-obligation");
        assert_eq!(regs[0].source_id, "handoff-handoff-obligation");
        f.apply(completed());
        f.apply(completed());
        assert_eq!(f.task().obligations[0].status, "settling");
        let events = f.store.agent_inbox("room", "parent", 0).unwrap();
        assert_eq!(
            events.len(),
            1,
            "duplicate owner outcomes cannot wake twice"
        );
        assert_eq!(events[0].payload["public_answer"]["status"], "completed");
        let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
        assert_eq!(reopened.agent_inbox("room", "parent", 0).unwrap().len(), 1);
        assert_eq!(reopened.agent_registrations("p").unwrap().len(), 1);
    }
}

// MP-08/MP-10/MP-11 R947-1: transport attempt IDs must not strand a reply.
#[test]
fn a02_requested_reply_survives_deferred_and_rejected_idle_delivery() {
    for rejected in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        let mut request = occurrence(
            "room",
            "child",
            "parent",
            "request",
            "message",
            serde_json::json!({"message": "return the verified result"}),
        );
        request.reply_requested = true;
        let Outcome::Event(event) = f.apply(Operation::Send {
            task: "p".into(),
            prompt: "p".into(),
            event: request,
        }) else {
            panic!()
        };
        let logical = format!("agent-event-child-{}", event.sequence);
        if rejected {
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "child".into(),
                sequence: event.sequence,
                prompt: logical.clone(),
                target: None,
                run: None,
                now: 2,
                work: None,
                through: 0,
            });
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "child".into(),
                sequence: event.sequence,
                state: "rejected".into(),
                now: 3,
            });
        } else {
            // Sudo defers an unrelated requested reply before its first admission.
            f.apply(Operation::Defer {
                room: "room".into(),
                agent: "child".into(),
                sequence: event.sequence,
                now: 2,
            });
        }
        let attempt = format!("{logical}-2");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "child".into(),
            sequence: event.sequence,
            prompt: attempt.clone(),
            target: None,
            run: None,
            now: 4,
            work: None,
            through: 0,
        });
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: attempt.clone(),
            run: Some("child-run".into()),
            now: 5,
        });
        f.apply(Operation::Settle {
            room: "room".into(),
            agent: "child".into(),
            prompt: attempt.clone(),
            run: "child-run".into(),
            has_answer: true,
            cancelled: false,
            now: 6,
        });
        f.apply(Operation::SourceOutcome {
            room: "room".into(),
            source: attempt.clone(),
            occurrence: format!("task-terminal-{attempt}"),
            success: true,
            public_answer: Some(serde_json::json!({"excerpt": "verified retry result"})),
            now: 7,
        });
        // Even an exact terminal outcome must wait for provider acceptance.
        assert!(f.store.agent_inbox("room", "parent", 0).unwrap().is_empty());
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "child".into(),
            sequence: event.sequence,
            state: "accepted".into(),
            now: 8,
        });
        let replies = f.store.agent_inbox("room", "parent", 0).unwrap();
        assert_eq!(
            replies.len(),
            1,
            "requested reply lost after rejected={rejected}"
        );
        assert_eq!(replies[0].source_id, logical);
        assert_eq!(
            replies[0].payload["public_answer"]["excerpt"],
            "verified retry result"
        );
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "parent".into(),
            sequence: replies[0].sequence,
            handled: true,
            now: 9,
            reader: None,
        });
        assert_eq!(f.task().obligations[0].status, "satisfied");
        f.apply(Operation::SourceOutcome {
            room: "room".into(),
            source: attempt.clone(),
            occurrence: format!("task-terminal-{attempt}"),
            success: true,
            public_answer: None,
            now: 10,
        });
        assert_eq!(f.store.agent_inbox("room", "parent", 0).unwrap().len(), 1);
    }
}

// MP-08/MP-10/MP-11 G02: a pre-I/O admission failure retains a retryable wait.
#[test]
fn a02_g02_pre_io_failure_does_not_fabricate_uncertain_delivery() {
    let f = Fixture::new();
    let e = waiting_with_deadline_wake(&f);
    let failure = Err(error("provider run ended before enqueue"));
    let state = delivery_attempt_receipt_state(false, &failure, true);
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        state: state.into(),
        now: 6,
    });
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].state,
        "pending"
    );
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(
        delivery_attempt_receipt_state(true, &failure, true),
        "uncertain",
        "an admitted I/O boundary still forbids replay"
    );
}

// A provider that could not be started wrote nothing: the submit job's failure
// returns the bound delivery to pending, not to uncertain and then blocked.
#[test]
fn a02_g02_provider_start_failure_after_the_fence_is_a_refusal() {
    for (operation, state) in [
        ("claude_restart_for_selection_change", "pending"),
        ("claude_write_prompt", "uncertain"),
    ] {
        let f = Fixture::new();
        let mut e = occurrence(
            "room",
            "child",
            "parent",
            "start",
            "message",
            serde_json::json!({}),
        );
        e.urgent = true;
        let Outcome::Event(e) = f.apply(Operation::Occur(e)) else {
            panic!()
        };
        let now = crate::session::unix_epoch_ms();
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "child".into(),
            sequence: e.sequence,
            prompt: "p".into(),
            target: None,
            run: Some("run".into()),
            now,
            work: None,
            through: 0,
        });
        f.apply(Operation::BindSubmission {
            room: "room".into(),
            agent: "child".into(),
            sequence: e.sequence,
            prompt: "p".into(),
            target: None,
            run: "run".into(),
            submit_epoch: 7,
            before_send: true,
            now,
        });
        let finished = crate::provider::FinishedProviderPromptSubmitJob {
            session_id: "room".into(),
            agent_id: "child".into(),
            prompt_id: "p".into(),
            provider_run_id: "run".into(),
            result: Err(crate::error::DaemonError::LocalTransport {
                operation,
                message: "failed to start Claude Code: No such file or directory".into(),
            }),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        };
        finish_provider_event_submit(&f.store, 7, &finished).unwrap();
        assert_eq!(
            f.store.agent_inbox("room", "child", 0).unwrap()[0].state,
            state,
            "{operation}"
        );
    }
}

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: retiring an automatic wake must not discard its resource outcome.
#[test]
fn a12_expired_completion_receipt_can_settle_matching_goal_after_pause() {
    for pause in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        f.apply(Operation::StartGoal {
            task: "p".into(),
            owner: "owner".into(),
            objective: "Verify real peer artifacts".into(),
            minutes: 1,
            now: 2,
        });
        f.register();
        f.subscribe();
        if pause {
            f.apply(Operation::ControlGoal {
                task: "p".into(),
                owner: "owner".into(),
                revision: f.task().revision,
                action: "pause".into(),
                value: None,
                now: 3,
            });
        }
        f.apply(Operation::SourceOutcome {
            room: "room".into(),
            source: "child".into(),
            occurrence: "verified-result".into(),
            success: true,
            public_answer: None,
            now: 4,
        });
        let event = f
            .store
            .agent_work_inbox("room", "parent", 0, Some("p"))
            .unwrap()
            .remove(0);
        f.apply(Operation::Expire {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
        });
        assert!(
            f.store
                .agent_delivery_front("room", "parent")
                .unwrap()
                .is_none(),
            "expired wake cannot dispatch itself"
        );
        let before = f.task();
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
            handled: true,
            now: 5,
            reader: None,
        });
        let after = f.task();
        assert_eq!(
            after.obligations[0].status, "satisfied",
            "explicit handling must retain the exact source outcome"
        );
        assert_eq!(
            after.state, before.state,
            "handling must not resume a paused/blocked goal"
        );
        assert_eq!(after.goal.as_ref().unwrap().paused, pause);
        if pause {
            assert_eq!(after.blocked_revision, before.blocked_revision);
        }
        assert_eq!(
            f.store
                .agent_work_inbox("room", "parent", 0, Some("p"))
                .unwrap()[0]
                .state,
            "handled"
        );
    }
}
#[test]
fn a12_expired_message_or_unhandled_ack_never_revives_delivery() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    let Outcome::Event(event) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "child",
        "message-expired",
        "message",
        serde_json::json!({}),
    ))) else {
        panic!()
    };
    f.apply(Operation::Expire {
        room: "room".into(),
        agent: "parent".into(),
        sequence: event.sequence,
    });
    let before = f.task();
    for handled in [false, true] {
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "parent".into(),
            sequence: event.sequence,
            handled,
            now: 5,
            reader: None,
        });
    }
    assert_eq!(f.task(), before);
    assert_eq!(
        f.store.agent_inbox("room", "parent", 0).unwrap()[0].state,
        "expired"
    );
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source: "child".into(),
        occurrence: "completed-expired".into(),
        success: true,
        public_answer: None,
        now: 6,
    });
    let e = f
        .store
        .agent_work_inbox("room", "parent", 0, Some("p"))
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "source_completed")
        .unwrap();
    f.apply(Operation::Expire {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
    });
    f.apply(Operation::Ack {
        room: "room".into(),
        agent: "parent".into(),
        sequence: e.sequence,
        handled: false,
        now: 7,
        reader: None,
    });
    assert_eq!(f.task().obligations[0].status, "settling");
}
// MP-08 / MP-10 / MP-11: with every obligation resolved, an empty yield is told to
// answer rather than to name live sources that cannot exist.
#[test]
fn yield_without_open_obligation_points_to_the_final_answer() {
    let f = Fixture::new();
    f.begin("p");
    let error = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec![],
            cursor: 0,
            deadline: Some(60_000),
            reason: "nothing".into(),
            now: 2,
        })
        .unwrap_err();
    assert!(error.to_string().contains("final answer"), "{error}");
}

// MP-08/MP-09/MP-10/MP-11 F03: an accepted finite wait cannot disappear
// because native turn settlement arrives after its deadline.
#[test]
fn a02_late_native_settlement_delivers_the_original_deadline_once() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    let Outcome::Settled { task, correction } = f.apply(Operation::Settle {
        room: "room".into(),
        agent: "parent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: false,
        cancelled: false,
        now: 60_001,
    }) else {
        panic!()
    };
    assert_eq!(task.state, ExecutionState::Waiting);
    assert!(!correction);
    for now in [60_002, 60_003] {
        f.apply(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: vec![],
            held_work: vec![],
        });
    }
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, "deadline_reached");
    assert_eq!(f.task().wait.unwrap().deadline_ms, Some(60_000));
}

// MP-08/MP-09/MP-10/MP-11 F03: continued native polling cannot replace a
// previously accepted deadline with a new one before native settlement.
#[test]
fn a02_accepted_wait_rejects_repeated_yield_without_extending_deadline() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    assert!(f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec!["reg".into()],
            cursor: 0,
            deadline: Some(120_000),
            reason: "polling".into(),
            now: 3,
        })
        .is_err());
    assert_eq!(f.task().wait.unwrap().deadline_ms, Some(60_000));
}

// MP-08/MP-10/MP-11 F04: a delivered message remains satisfied while the
// parent observes THIS child task, including completion-before-subscribe.
#[test]
fn a02_existing_child_subscription_uses_the_submitted_task_not_prior_agent_result() {
    for fast in [false, true] {
        let f = Fixture::new();
        f.begin("p");
        f.apply(Operation::RegisterObligation {
            owner: "owner".into(),
            room: "room".into(),
            agent: "parent".into(),
            prompt: "p".into(),
            run: Some("run".into()),
            id: "message".into(),
            kind: "message".into(),
            resource: Some("child-prompt".into()),
            now: 1,
        });
        f.apply(Operation::DispatchReceipt {
            id: "message".into(),
            accepted: true,
            resource: Some("child-prompt".into()),
        });
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: "child-prompt".into(),
            run: Some("child-run".into()),
            now: 2,
        });
        f.apply(Operation::SourceOutcome {
            room: "room".into(),
            source: "child".into(),
            occurrence: "old-task".into(),
            success: true,
            public_answer: None,
            now: 3,
        });
        if fast {
            f.apply(Operation::SourceOutcome {
                room: "room".into(),
                source: "child-prompt".into(),
                occurrence: "this-task".into(),
                success: true,
                public_answer: None,
                now: 4,
            });
        }
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "this-task-subscription".into(),
                task_id: "p".into(),
                source_id: "child".into(),
                obligation_id: Some("message".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
        let reg = f.store.agent_registrations("p").unwrap().remove(0);
        assert_eq!(reg.source_id, "child-prompt");
        assert_eq!(reg.obligation_id, None);
        assert_eq!(reg.live, !fast);
        let events = f.store.agent_inbox("room", "parent", 0).unwrap();
        assert_eq!(events.len(), usize::from(fast));
        if fast {
            assert_eq!(events[0].occurrence_id, "this-task");
        }
        assert_eq!(f.task().obligations[0].status, "satisfied");
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec![reg.id],
            cursor: 0,
            deadline: Some(60_000),
            reason: "child completion".into(),
            now: 5,
        });
        let Outcome::Settled { task, correction } = f.settle("p", false) else {
            panic!()
        };
        assert_eq!(task.state, ExecutionState::Waiting);
        assert!(!correction);
    }
}

// MP-08/MP-10/MP-11 F04: the same child task may have a pending
// delegate completion and an already delivered message. Automatic binding
// must cover the completion obligation instead of observing delivery alone.
#[test]
fn a02_child_subscription_prefers_unresolved_completion_to_delivered_message() {
    for source in ["child", "child-prompt"] {
        let f = Fixture::new();
        f.begin("p");
        for (id, kind, resource) in [
            ("delegate", "delegate", "child"),
            ("message", "message", "child-prompt"),
        ] {
            f.apply(Operation::RegisterObligation {
                owner: "owner".into(),
                room: "room".into(),
                agent: "parent".into(),
                prompt: "p".into(),
                run: Some("run".into()),
                id: id.into(),
                kind: kind.into(),
                resource: Some(resource.into()),
                now: 1,
            });
            f.apply(Operation::DispatchReceipt {
                id: id.into(),
                accepted: true,
                resource: Some(resource.into()),
            });
        }
        f.apply(Operation::Begin {
            owner: "owner".into(),
            room: "room".into(),
            agent: "child".into(),
            prompt: "child-prompt".into(),
            run: Some("child-run".into()),
            now: 2,
        });
        f.apply(Operation::BindDelegate {
            parent_task: "p".into(),
            child_task: "child-prompt".into(),
        });
        f.apply(Operation::Subscribe {
            task: "p".into(),
            prompt: "p".into(),
            registration: Registration {
                id: "completion".into(),
                task_id: "p".into(),
                source_id: source.into(),
                obligation_id: None,
                source_cursor: 0,
                live: true,
                peer: false,
            },
        });
        let reg = f
            .store
            .agent_registrations("p")
            .unwrap()
            .into_iter()
            .find(|r| r.id == "completion")
            .unwrap();
        assert_eq!(reg.source_id, "child-prompt");
        assert_eq!(reg.obligation_id.as_deref(), Some("delegate"));
        assert_eq!(
            f.task()
                .obligations
                .iter()
                .find(|o| o.id == "message")
                .unwrap()
                .status,
            "satisfied"
        );
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: vec![reg.id],
            cursor: 0,
            deadline: Some(60_000),
            reason: "actual child completion".into(),
            now: 3,
        });
    }
}

// A model that reuses an earlier turn's ids is told which ids to use, not just refused.
#[test]
fn a_stale_origin_prompt_error_names_the_turn_context_to_use() {
    let f = Fixture::new();
    f.begin("p");
    let error = f
        .store
        .agent_lifecycle(Operation::Unsubscribe {
            task: "p".into(),
            prompt: "older-turn".into(),
            registration: "r".into(),
        })
        .unwrap_err();
    assert!(
        error.to_string().contains("<chariox-work-context>"),
        "{error}"
    );
}

/// A02-S02 (accam r5, amcore r1 live): a message wakes a yielded agent in a
/// new turn; yielding that turn on the earlier task's registration says the
/// earlier wait continues and this turn only has to end.
#[test]
fn a02_message_turn_yielding_on_the_earlier_wait_is_told_to_finish() {
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.yield_now();
    f.settle("p", false);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    f.begin("message-turn");
    let error = f
        .store
        .agent_lifecycle(Operation::Yield {
            task: "message-turn".into(),
            prompt: "message-turn".into(),
            registrations: vec!["reg".into()],
            cursor: 0,
            deadline: Some(120_000),
            reason: "back to the child result".into(),
            now: 4,
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("earlier turn is still waiting"), "{error}");
    assert_eq!(
        f.task().state,
        ExecutionState::Waiting,
        "the earlier wait is untouched"
    );
}

// MP-08 / MP-10 / MP-11: dispatch failure before receiver admission must not strand the sender.
#[test]
fn deleted_child_settles_reply_without_an_admitted_receiver_task() {
    let f = Fixture::new();
    f.begin("p");
    let mut message = occurrence(
        "room",
        "child",
        "parent",
        "reply-before-launch",
        "message",
        serde_json::json!({"message":"review"}),
    );
    message.reply_requested = true;
    let Outcome::Event(event) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: message,
    }) else {
        panic!("message not admitted")
    };
    assert_eq!(f.task().obligations[0].status, "open");
    f.apply(Operation::RetireWakes {
        room: "room".into(),
        agent: Some("child".into()),
        now: 10,
        deadline: false,
    });
    assert_eq!(
        f.task().obligations[0].status,
        "failed",
        "the deleted recipient cannot ever answer reply-{}",
        event.sequence
    );
    assert!(!f.store.agent_registrations("p").unwrap()[0].live);
}

#[test]
fn requested_reply_fails_when_recipient_is_removed_before_or_after_admission() {
    for admitted in ["pending", "accepted", "running"] {
        let f = Fixture::new();
        f.begin("p");
        let mut request = occurrence(
            "room",
            "child",
            "parent",
            "request",
            "message",
            serde_json::json!({"message": "return the result"}),
        );
        request.reply_requested = true;
        let Outcome::Event(event) = f.apply(Operation::Send {
            task: "p".into(),
            prompt: "p".into(),
            event: request,
        }) else {
            panic!()
        };
        if admitted != "pending" {
            let prompt = format!("agent-event-child-{}", event.sequence);
            f.apply(Operation::Attempt {
                room: "room".into(),
                agent: "child".into(),
                sequence: event.sequence,
                prompt: prompt.clone(),
                target: None,
                run: None,
                now: 2,
                work: None,
                through: 0,
            });
            f.apply(Operation::Receipt {
                room: "room".into(),
                agent: "child".into(),
                sequence: event.sequence,
                state: "accepted".into(),
                now: 3,
            });
            if admitted == "running" {
                f.apply(Operation::Begin {
                    owner: "owner".into(),
                    room: "room".into(),
                    agent: "child".into(),
                    prompt,
                    run: Some("child-run".into()),
                    now: 4,
                });
            }
        }
        for now in [5, 6] {
            f.apply(Operation::RetireWakes {
                room: "room".into(),
                agent: Some("child".into()),
                now,
                deadline: false,
            });
        }
        let reply = f
            .task()
            .obligations
            .into_iter()
            .find(|o| o.kind == "reply")
            .unwrap();
        assert_eq!(reply.status, "failed", "admitted={admitted}");
        let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
        assert_eq!(inbox.len(), 1, "retirement must publish one failure");
        assert_eq!(inbox[0].kind, "source_lost");
        assert_eq!(
            inbox[0].source_id,
            format!("agent-event-child-{}", event.sequence)
        );
    }
}

#[test]
fn removed_recipient_preserves_an_already_completed_requested_reply() {
    let f = Fixture::new();
    f.begin("p");
    let mut request = occurrence(
        "room",
        "child",
        "parent",
        "request",
        "message",
        serde_json::json!({"message": "answer"}),
    );
    request.reply_requested = true;
    let Outcome::Event(event) = f.apply(Operation::Send {
        task: "p".into(),
        prompt: "p".into(),
        event: request,
    }) else {
        panic!()
    };
    let source = format!("agent-event-child-{}", event.sequence);
    f.apply(Operation::SourceOutcome {
        room: "room".into(),
        source,
        occurrence: "completed".into(),
        success: true,
        public_answer: Some(serde_json::json!({"excerpt": "answer"})),
        now: 2,
    });
    f.apply(Operation::RetireWakes {
        room: "room".into(),
        agent: Some("child".into()),
        now: 3,
        deadline: false,
    });
    let reply = f
        .task()
        .obligations
        .into_iter()
        .find(|o| o.kind == "reply")
        .unwrap();
    assert_eq!(reply.status, "settling");
    let inbox = f.store.agent_inbox("room", "parent", 0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, "source_completed");
}

// MP-08 / MP-09 / MP-10 / MP-11: a snapshot reads every unfinished task and only the most
// recent finished ones, so a room with a long history costs a read no more.
#[test]
fn visible_tasks_are_unfinished_and_recent_finished_ones_in_ledger_order() {
    let f = Fixture::new();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let insert = |id: &str, room: &str, state: &str| {
        let payload = serde_json::json!({"task_id":id,"room_id":room,"agent_id":"a","prompt_id":id,"provider_run_id":null,"revision":1,"state":state,"reason":"","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,'a',?1,?3)",
            params![id, room, payload.to_string()],
        )
        .unwrap();
    };
    insert("t0", "r", "waiting");
    for index in 1..40 {
        insert(&format!("t{index}"), "r", "done");
    }
    db.execute(
        "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES('broken','r','a','broken','{')",
        [],
    )
    .unwrap();
    insert("other", "elsewhere", "working");
    let ids: Vec<_> = f
        .store
        .visible_agent_tasks("r", 32)
        .unwrap()
        .into_iter()
        .map(|task| task.task_id)
        .collect();
    assert_eq!(ids.len(), 34);
    assert_eq!((ids[0].as_str(), ids[1].as_str()), ("t0", "t8"));
    assert_eq!((ids[32].as_str(), ids[33].as_str()), ("t39", "broken"));
}

#[test]
fn finished_room_tasks_continue_before_the_last_visible_task() {
    let f = Fixture::new();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let insert = |id: &str, room: &str, agent: &str, state: &str| {
        let payload = serde_json::json!({"task_id":id,"room_id":room,"agent_id":agent,"prompt_id":id,"provider_run_id":null,"revision":1,"state":state,"reason":"","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,?3,?1,?4)",
            params![id, room, agent, payload.to_string()],
        )
        .unwrap();
    };
    for index in 0..70 {
        insert(
            &format!("t{index}"),
            "room",
            "a",
            if index % 2 == 0 { "done" } else { "cancelled" },
        );
        insert(&format!("private{index}"), "room", "b", "done");
    }
    insert("working", "room", "a", "working");
    insert("another-room", "other", "a", "done");
    let (first, next) = f.store.finished_room_tasks("room", &["a"], None).unwrap();
    assert_eq!(first.len(), 32);
    insert("new-task", "room", "a", "done");
    let (second, next) = f
        .store
        .finished_room_tasks("room", &["a"], Some(next.unwrap()))
        .unwrap();
    assert_eq!(second.len(), 32);
    let (last, next) = f
        .store
        .finished_room_tasks("room", &["a"], Some(next.unwrap()))
        .unwrap();
    assert_eq!(next, None);
    assert_eq!(
        first
            .into_iter()
            .chain(second)
            .chain(last)
            .map(|task| task.task_id)
            .collect::<Vec<_>>(),
        (0..70)
            .rev()
            .map(|index| format!("t{index}"))
            .collect::<Vec<_>>()
    );
}

/// Virtual machine steps one snapshot read takes in a room with `done` finished tasks and one waiting.
fn visible_read_steps(done: usize) -> i32 {
    let f = Fixture::new();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let insert = |id: &str, state: &str| {
        let payload = serde_json::json!({"task_id":id,"room_id":"r","agent_id":"a","prompt_id":id,"provider_run_id":null,"revision":1,"state":state,"reason":"","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
        db.execute(
            "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,'r','a',?1,?2)",
            params![id, payload.to_string()],
        )
        .unwrap();
    };
    insert("waiting", "waiting");
    for index in 0..done {
        insert(
            &format!("done-{index}"),
            if index % 2 == 0 { "done" } else { "cancelled" },
        );
    }
    let visible = f.store.visible_agent_tasks("r", 4).unwrap();
    assert_eq!(visible.len(), 5);
    VISIBLE_TASK_STEPS.with(|steps| steps.get())
}

// MP-08 / MP-09 / MP-10 / MP-11: a room's finished history stays in the ledger, so a snapshot
// must find its few recent finished tasks through the index and not walk the history.
#[test]
fn a_snapshot_read_does_not_walk_the_finished_history() {
    let (few, many) = (visible_read_steps(10), visible_read_steps(400));
    assert!(
        many <= few + 64,
        "a snapshot read took {few} steps after 10 finished tasks and {many} after 400"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: finished tasks and outside inbox rows stay in the ledger,
// so the lookups made on every turn and every sweep must read an index, not the history.
#[test]
fn per_turn_task_lookups_read_an_index() {
    let f = Fixture::new();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let plan = |query: &str| -> String {
        db.prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("; ")
    };
    let waiting = plan("SELECT task_id FROM agent_tasks WHERE state='waiting' OR state IS NULL");
    assert!(waiting.contains("agent_tasks_state"), "{waiting}");
    let pending = plan(
        "SELECT task_id FROM agent_tasks WHERE pending_prompt_id='p' AND room_id='r' AND agent_id='a'",
    );
    assert!(
        pending.contains("agent_tasks_pending_prompt") || pending.contains("agent_task"),
        "{pending}"
    );
    assert!(!pending.starts_with("SCAN agent_tasks"), "{pending}");
    db.execute(
        "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES('t','r','a','p','{\"state\":\"waiting\",\"pending_prompt_id\":\"next\"}')",
        [],
    )
    .unwrap();
    let indexed: (String, String) = db
        .query_row(
            "SELECT state,pending_prompt_id FROM agent_tasks WHERE task_id='t'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(indexed, ("waiting".into(), "next".into()));
}

// MP-08 / MP-09 / MP-10 / MP-11: every turn's terminal outcome reaches the room, and plain
// turns stay in the ledger, so the outcome must read only the tasks it can change.
#[test]
fn source_outcome_reads_only_the_tasks_it_can_change() {
    let outcome = |turns: usize| {
        let f = Fixture::new();
        f.begin("p");
        f.register();
        f.subscribe();
        for i in 0..turns {
            f.begin(&format!("turn-{i}"));
            if i % 2 == 0 {
                f.settle(&format!("turn-{i}"), true);
            }
        }
        let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
        let tx = db.transaction().unwrap();
        DECODED_TASKS.with(|n| n.set(0));
        apply(
            &tx,
            Operation::SourceOutcome {
                public_answer: None,
                room: "room".into(),
                source: "child".into(),
                occurrence: "child-done".into(),
                success: true,
                now: 4,
            },
        )
        .unwrap();
        let decoded = DECODED_TASKS.with(|n| n.get());
        tx.commit().unwrap();
        let task = f
            .store
            .agent_tasks(Some("room"), Some("parent"))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == "p")
            .unwrap();
        assert_eq!(task.obligations[0].status, "settling");
        assert!(!f.store.agent_registrations("p").unwrap()[0].live);
        decoded
    };
    let (few, many) = (outcome(2), outcome(40));
    assert_eq!(
        few, many,
        "a terminal outcome decoded {few} tasks with 2 other turns and {many} with 40"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 KR-06: this check runs on every turn completion.
#[test]
fn another_unfinished_task_is_found_without_walking_the_finished_history() {
    let f = Fixture::new();
    let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let mut steps = Vec::new();
    let mut next = 0;
    for count in [10, 500] {
        let tx = db.transaction().unwrap();
        while next < count {
            let id = format!("finished-{next}");
            let state = if next % 2 == 0 { "done" } else { "cancelled" };
            let payload = serde_json::json!({"state":state});
            tx.execute("INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,'r','a',?1,?2)", params![id, payload.to_string()]).unwrap();
            next += 1;
        }
        tx.commit().unwrap();
        assert!(!f
            .store
            .agent_has_other_unfinished_task("r", "a", "current")
            .unwrap());
        steps.push(UNFINISHED_TASK_STEPS.with(|n| n.get()));
    }
    assert!(
        steps[1] <= steps[0] + 64,
        "the unfinished lookup grew from {} to {} SQLite steps",
        steps[0],
        steps[1]
    );
    db.execute("INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES('broken','r','a','broken','{')", []).unwrap();
    assert!(
        f.store
            .agent_has_other_unfinished_task("r", "a", "current")
            .unwrap(),
        "an unreadable task must still count as unfinished"
    );
    assert!(
        !f.store
            .agent_has_other_unfinished_task("r", "a", "broken")
            .unwrap(),
        "the current task is excluded"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 KR-06: terminal cancellations remain as history.
#[test]
fn cancelled_history_does_not_grow_the_lifecycle_sweep() {
    let f = Fixture::new();
    f.begin("current");
    let current = f.task();
    let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
    let mut next = 0;
    let mut measured = Vec::new();
    for count in [10, 500] {
        let from = next;
        let tx = db.transaction().unwrap();
        while next < count {
            let mut old = current.clone();
            old.task_id = format!("history-task-{next}");
            old.prompt_id = format!("history-prompt-{next}");
            old.state = ExecutionState::Cancelled;
            tx.execute("INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload) VALUES(?1,?2,?3,?4,?5)",params![old.task_id,old.room_id,old.agent_id,old.prompt_id,serde_json::to_string(&old).unwrap()]).unwrap();
            next += 1;
        }
        tx.commit().unwrap();
        for n in from..next {
            let source = format!("history-task-{n}");
            f.apply(Operation::SourceOutcome {
                room: "room".into(),
                occurrence: format!("task-terminal-{source}"),
                source,
                success: false,
                public_answer: None,
                now: 2,
            });
        }
        let selected = f.store.agent_tasks_to_sweep().unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|task| &task.task_id)
                .collect::<Vec<_>>(),
            vec![&current.task_id]
        );
        measured.push(TASK_QUERY_STEPS.with(|n| n.get()));
    }
    eprintln!("sweep steps after 10/500 cancelled tasks: {measured:?}");
    assert!(
        measured[1] <= measured[0] + 64,
        "cancelled history grew the sweep from {} to {} SQLite steps",
        measured[0],
        measured[1]
    );
}

#[test]
fn only_the_matching_terminal_outcome_retires_a_cancellation() {
    let f = Fixture::new();
    f.begin("current");
    let mut task = f.task();
    task.state = ExecutionState::Cancelled;
    task.prompt_id = "continuation-prompt".into();
    let db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE agent_tasks SET prompt_id=?1,payload=?2 WHERE task_id=?3",
        params![task.prompt_id, encode(&task).unwrap(), task.task_id],
    )
    .unwrap();
    let pending = || {
        f.store
            .agent_tasks_to_sweep()
            .unwrap()
            .iter()
            .any(|t| t.task_id == task.task_id)
    };
    assert!(pending());
    f.apply(Operation::SourceOutcome {
        room: task.room_id.clone(),
        source: task.prompt_id.clone(),
        occurrence: format!("task-terminal-{}", task.task_id),
        success: false,
        public_answer: None,
        now: 2,
    });
    assert!(
        pending(),
        "a prompt's occurrence is not the task's terminal outcome"
    );
    f.apply(Operation::SourceOutcome {
        room: task.room_id.clone(),
        source: task.task_id.clone(),
        occurrence: format!("task-terminal-{}", task.task_id),
        success: false,
        public_answer: None,
        now: 3,
    });
    assert!(!pending());
    let committed = Connection::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        committed
            .query_row(
                "SELECT terminal_outcome_recorded FROM agent_tasks WHERE task_id=?1",
                [&task.task_id],
                |r| r.get::<_, i32>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn terminal_outcome_and_cancellation_projection_commit_together() {
    let f = Fixture::new();
    f.begin("current");
    let mut task = f.task();
    task.state = ExecutionState::Cancelled;
    let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE agent_tasks SET payload=?1 WHERE task_id=?2",
        params![encode(&task).unwrap(), task.task_id],
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER fail_terminal_projection BEFORE UPDATE OF terminal_outcome_recorded ON agent_tasks BEGIN SELECT RAISE(ABORT,'injected terminal projection failure'); END;").unwrap();
    let outcome = || Operation::SourceOutcome {
        room: task.room_id.clone(),
        source: task.task_id.clone(),
        occurrence: format!("task-terminal-{}", task.task_id),
        success: false,
        public_answer: None,
        now: 2,
    };
    assert!(f.store.agent_lifecycle(outcome()).is_err());
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM agent_source_occurrences WHERE room_id=?1 AND source_id=?2",
            params![task.room_id, task.task_id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(f.store.agent_tasks_to_sweep().unwrap().len(), 1);
    db.execute_batch("DROP TRIGGER fail_terminal_projection")
        .unwrap();
    f.apply(outcome());
    assert!(f.store.agent_tasks_to_sweep().unwrap().is_empty());
    db.execute_batch("DROP INDEX agent_tasks_cancelled_pending; DROP INDEX agent_tasks_done_pending; ALTER TABLE agent_tasks DROP COLUMN terminal_outcome_recorded;").unwrap();
    initialize(&mut db).unwrap();
    assert!(
        f.store.agent_tasks_to_sweep().unwrap().is_empty(),
        "recorded outcomes must be backfilled on schema initialization"
    );
}

// Review 1869: an agent's follows of one peer pile up across its turns. How it hears the peer's
// end is settled once per recipient, so one end reads each follow a bounded number of times.
#[test]
fn a_peer_end_reads_each_of_its_followers_registrations_a_bounded_number_of_times() {
    let loads = |follows: usize, answer: Option<serde_json::Value>| {
        let f = Fixture::new();
        for i in 0..follows {
            let task = format!("turn-{i}");
            f.begin(&task);
            f.apply(Operation::Subscribe {
                task: task.clone(),
                prompt: task.clone(),
                registration: Registration {
                    id: format!("follow-{i}"),
                    task_id: task,
                    source_id: "peer".into(),
                    obligation_id: None,
                    source_cursor: 0,
                    live: true,
                    peer: true,
                },
            });
        }
        let mut db = Connection::open(f.root.join("state.sqlite")).unwrap();
        let tx = db.transaction().unwrap();
        REGISTRATION_LOADS.with(|n| n.set(0));
        apply(
            &tx,
            Operation::SourceOutcome {
                public_answer: answer,
                room: "room".into(),
                source: "peer".into(),
                occurrence: "peer-turn-1".into(),
                success: true,
                now: 4,
            },
        )
        .unwrap();
        let loads = REGISTRATION_LOADS.with(|n| n.get());
        tx.commit().unwrap();
        let events = f.store.agent_inbox("room", "parent", 0).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        loads
    };
    let (answered, plain) = (
        loads(20, Some(serde_json::json!({"excerpt": "done"}))),
        loads(20, None),
    );
    assert!(answered <= 3 * 20, "20 follows were read {answered} times");
    assert!(
        plain < answered,
        "without an answer no follow is read to tell a creator: {plain} reads, {answered} with one"
    );
}

#[test]
fn a02_a_registration_another_task_holds_is_never_rewritten() {
    let f = Fixture::new();
    let follow = |task: &str| Operation::Subscribe {
        task: task.into(),
        prompt: task.into(),
        registration: Registration {
            id: "follow".into(),
            task_id: task.into(),
            source_id: "peer".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    };
    f.begin("p");
    f.apply(follow("p"));
    f.begin("second");
    let refused = f.store.agent_lifecycle(follow("second")).unwrap_err();
    assert!(
        refused.to_string().contains("belongs to another task"),
        "{refused}"
    );
    let held = f.store.agent_registrations("p").unwrap();
    assert!(held
        .iter()
        .any(|reg| reg.id == "follow" && reg.task_id == "p"));
    assert!(f.store.agent_registrations("second").unwrap().is_empty());
}
#[test]
fn a_wait_without_a_deadline_times_out_after_the_default_and_wakes() {
    // MP-08 / MP-10 / MP-11 PEEK-07: every wait ends, so a stuck agent notices.
    let f = Fixture::new();
    f.begin("p");
    f.register();
    f.subscribe();
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg".into()],
        cursor: 0,
        deadline: None,
        reason: "child result".into(),
        now: 2,
    });
    f.settle("p", true);
    assert_eq!(
        f.task().wait.unwrap().deadline_ms,
        Some(2 + DEFAULT_WAIT_TIMEOUT_MS)
    );
    let timed_out = |now| {
        f.apply(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: Vec::new(),
            held_work: Vec::new(),
        });
        f.store
            .agent_inbox("room", "parent", 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "deadline_reached")
    };
    assert!(!timed_out(1 + DEFAULT_WAIT_TIMEOUT_MS));
    assert!(timed_out(2 + DEFAULT_WAIT_TIMEOUT_MS));
}

/// Review 1868 P2 #4: a cancellation notice a kernel stored before the 1023 rename (`task_cancelled`, `cancelled_task_id`)
/// is still the passive notice of the next turn after the hot reload, under the new words, and never a wake.
#[test]
fn a_cancellation_notice_stored_before_the_rename_stays_passive_after_a_reload() {
    let f = Fixture::new();
    let mut stored = serde_json::to_value(super::occurrence(
        "room",
        "parent",
        "owner",
        "task-cancelled-old",
        "task_cancelled",
        serde_json::json!({"cancelled_task_id": "old", "reason": "stopped by the owner"}),
    ))
    .unwrap();
    stored["kind"] = "task_cancelled".into();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    // A stored row's payload names its own sequence, as the kernel writes it.
    let sequence: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0)+1 FROM agent_inbox",
            [],
            |r| r.get(0),
        )
        .unwrap();
    stored["sequence"] = sequence.into();
    db.execute(
        "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,'room','parent','owner','task-cancelled-old',?2)",
        rusqlite::params![sequence, stored.to_string()],
    )
    .unwrap();
    // Simulate a database created before the rename migration ever ran.
    db.execute(
        "DELETE FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
        rusqlite::params![INBOX_RENAME_MIGRATION_OWNER, INBOX_RENAME_MIGRATION_KEY],
    )
    .unwrap();
    drop(db);
    let reopened = DurableKernelStateStore::open(f.root.join("state.sqlite")).unwrap();
    let notices = reopened
        .agent_task_cancellation_notices("room", "parent")
        .unwrap();
    assert_eq!(
        notices.len(),
        1,
        "the old notice is still the next turn's passive notice"
    );
    assert_eq!(notices[0].kind, "work_cancelled");
    assert_eq!(notices[0].payload["cancelled_work_id"], "old");
    assert!(notices[0].payload.get("cancelled_task_id").is_none());
}

#[test]
fn row2950_inbox_receipt_notices_are_internal_while_inbox_event_stays_durable() {
    let f = Fixture::new();
    let Outcome::Event(ev_uncertain) = f.apply(Operation::Occur(occurrence(
        "room",
        "parent",
        "sender",
        "uncertain-turn",
        "message",
        serde_json::json!({ "text": "agent still gets this sentence" }),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_uncertain.sequence,
        prompt: "p-uncertain".into(),
        target: None,
        run: Some("run-1".into()),
        now: 1,
        work: None,
        through: 0,
    });
    f.apply(Operation::BindSubmission {
        room: "room".into(),
        agent: "parent".into(),
        sequence: ev_uncertain.sequence,
        prompt: "p-uncertain".into(),
        target: None,
        run: "run-1".into(),
        submit_epoch: 1,
        before_send: true,
        now: 2,
    });
    let uncertain = finish_provider_event_submit(
        &f.store,
        1,
        &crate::provider::FinishedProviderPromptSubmitJob {
            session_id: "room".into(),
            agent_id: "parent".into(),
            provider_run_id: "run-1".into(),
            prompt_id: "p-uncertain".into(),
            result: Err(DaemonError::LocalTransport {
                operation: "submit",
                message: "timeout".into(),
            }),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        uncertain.notice_kind,
        Some(crate::history::RuntimeNoticeKind::Internal),
        "uncertain inbox receipt must stay internal so it never clutters the person's conversation"
    );

    // An uncertain submission blocks further delivery to its recipient.
    // Exercise the independent steering conflict without bypassing that guard.
    let Outcome::Event(ev_conflict) = f.apply(Operation::Occur(occurrence(
        "room",
        "other-recipient",
        "sender",
        "conflict-2950",
        "message",
        serde_json::json!({ "text": "steer sentence for agent" }),
    ))) else {
        panic!()
    };
    f.apply(Operation::Attempt {
        room: "room".into(),
        agent: "other-recipient".into(),
        sequence: ev_conflict.sequence,
        prompt: "p-conflict-2950".into(),
        target: Some("running".into()),
        run: Some("run-conflict".into()),
        now: 3,
        work: None,
        through: 0,
    });
    f.apply(Operation::BindSubmission {
        room: "room".into(),
        agent: "other-recipient".into(),
        sequence: ev_conflict.sequence,
        prompt: "p-conflict-2950".into(),
        target: Some("running".into()),
        run: "run-conflict".into(),
        submit_epoch: 1,
        before_send: true,
        now: 4,
    });
    let conflict = finish_provider_event_submit(
        &f.store,
        1,
        &crate::provider::FinishedProviderPromptSubmitJob {
            session_id: "room".into(),
            agent_id: "other-recipient".into(),
            provider_run_id: "run-conflict".into(),
            prompt_id: "p-conflict-2950".into(),
            result: Err(DaemonError::OpenCodeSteerConflict),
            settlement_retry_attempt: 0,
            failure: crate::provider::DeliveryFailureReport::Unreported,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        conflict.notice_kind,
        Some(crate::history::RuntimeNoticeKind::Internal),
        "agent inbox steer conflict receipt must stay internal"
    );

    // Both events remain in their recipients’ durable inboxes.
    let inbox = f.store.agent_work_inbox("room", "parent", 0, None).unwrap();
    assert!(inbox.iter().any(|ev| ev.sequence == ev_uncertain.sequence));
    let inbox = f
        .store
        .agent_work_inbox("room", "other-recipient", 0, None)
        .unwrap();
    assert!(inbox.iter().any(|ev| ev.sequence == ev_conflict.sequence));
}

#[test]
fn try_attempt_returns_typed_outcomes_for_contended_earlier_and_deadline() {
    let f = Fixture::new();
    let mut first = occurrence(
        "room",
        "parent",
        "s",
        "try-1",
        "message",
        serde_json::json!({}),
    );
    first.urgent = true;
    let Outcome::Event(first) = f.apply(Operation::Occur(first)) else {
        panic!()
    };
    let mut second = occurrence(
        "room",
        "parent",
        "s",
        "try-2",
        "message",
        serde_json::json!({}),
    );
    second.urgent = true;
    let Outcome::Event(second) = f.apply(Operation::Occur(second)) else {
        panic!()
    };

    // Attempting the second row while the first is still pending reports EarlierMustSettle(in_flight: false).
    let Outcome::Attempt(before_first) = f.apply(Operation::TryAttempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: second.sequence,
        prompt: "p2".into(),
        target: Some("running".into()),
        run: Some("run".into()),
        now: 1,
        work: None,
        through: second.sequence,
    }) else {
        panic!("expected Attempt outcome")
    };
    assert_eq!(
        before_first,
        AttemptOutcome::EarlierMustSettle { in_flight: false }
    );

    // First row admits cleanly.
    let Outcome::Attempt(AttemptOutcome::Admitted(admitted)) = f.apply(Operation::TryAttempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: first.sequence,
        prompt: "p1".into(),
        target: Some("running".into()),
        run: Some("run".into()),
        now: 2,
        work: None,
        through: first.sequence,
    }) else {
        panic!("expected Admitted")
    };
    assert_eq!(admitted.state, "submitting");

    // Second caller racing the same row gets AlreadyAdmitted with its live state.
    let Outcome::Attempt(AttemptOutcome::AlreadyAdmitted(contended)) =
        f.apply(Operation::TryAttempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: first.sequence,
            prompt: "p1-loser".into(),
            target: Some("running".into()),
            run: Some("run".into()),
            now: 3,
            work: None,
            through: first.sequence,
        })
    else {
        panic!("expected AlreadyAdmitted")
    };
    assert_eq!(contended.sequence, first.sequence);
    assert_eq!(contended.state, "submitting");

    // Attempting the second row while the first is submitting reports EarlierMustSettle(in_flight: true).
    let Outcome::Attempt(while_in_flight) = f.apply(Operation::TryAttempt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: second.sequence,
        prompt: "p2".into(),
        target: Some("running".into()),
        run: Some("run".into()),
        now: 4,
        work: None,
        through: second.sequence,
    }) else {
        panic!("expected Attempt outcome")
    };
    assert_eq!(
        while_in_flight,
        AttemptOutcome::EarlierMustSettle { in_flight: true }
    );

    // After first accepts, a raced caller sees AlreadyAdmitted("accepted"), and a reached deadline still errors.
    f.apply(Operation::Receipt {
        room: "room".into(),
        agent: "parent".into(),
        sequence: first.sequence,
        state: "accepted".into(),
        now: 5,
    });
    let Outcome::Attempt(AttemptOutcome::AlreadyAdmitted(settled)) =
        f.apply(Operation::TryAttempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: first.sequence,
            prompt: "p1-late".into(),
            target: Some("running".into()),
            run: Some("run".into()),
            now: 6,
            work: None,
            through: first.sequence,
        })
    else {
        panic!("expected AlreadyAdmitted(accepted)")
    };
    assert_eq!(settled.state, "accepted");

    f.apply(Operation::SetDeadline {
        room: "room".into(),
        agent: "parent".into(),
        deadline: Some(1),
    });
    f.apply(Operation::BeatDeadlineClock { now: 10 });
    let err = f
        .store
        .agent_lifecycle(Operation::TryAttempt {
            room: "room".into(),
            agent: "parent".into(),
            sequence: second.sequence,
            prompt: "p2-after-deadline".into(),
            target: Some("running".into()),
            run: Some("run".into()),
            now: 11,
            work: None,
            through: second.sequence,
        })
        .expect_err("reached deadline must still return an error");
    assert!(crate::error::is_agent_deadline_refusal(&err), "{err}");
}
