//! MP-08 / MP-09 / MP-10 / MP-11: live goal waits survive check-ins and empty native ends.
use super::*;

pub(super) fn start(f: &Fixture, due: u64) {
    f.apply(Operation::StartGoal {
        task: "p".into(),
        owner: "owner".into(),
        objective: "Wait for the requested timer, then report its receipt".into(),
        minutes: 10,
        now: 1,
    });
    f.create("timer", "timer", Some(due), None);
}

pub(super) fn yield_on(f: &Fixture, prompt: &str, now: u64, deadline: u64) {
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: prompt.into(),
        registrations: vec!["completion-timer".into()],
        cursor: 0,
        deadline: Some(deadline),
        reason: "Requested timer remains armed".into(),
        now,
    });
}

pub(super) fn settle(f: &Fixture, prompt: &str, now: u64, has_answer: bool) {
    f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: "run".into(),
        has_answer,
        cancelled: false,
        now,
    });
}

pub(super) fn begin(f: &Fixture, prompt: &str, now: u64) {
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: "room".into(),
        agent: "agent".into(),
        prompt: prompt.into(),
        run: Some("run".into()),
        now,
    });
}

pub(super) fn assess_waiting(f: &Fixture, now: u64, deadline: u64) {
    let check = f.task().pending_prompt_id.unwrap();
    begin(f, &check, now);
    f.apply(Operation::EvaluateGoal {
        task: "p".into(), prompt: check,
        result: serde_json::json!({"status":"waiting","reason":"Requested timer remains armed","registration_ids":["completion-timer"],"deadline_ms":deadline}).to_string(), now: now + 1,
    });
}

#[test]
fn a12_long_timer_survives_repeated_goal_checkins() {
    let f = Fixture::new();
    let due = 55 * 60_000 + 10;
    start(&f, due);
    yield_on(&f, "p", 20, due);
    settle(&f, "p", 30, true);
    // A completion check may choose an earlier finite recheck than the live timer.
    let first_recheck = 600_031;
    assess_waiting(&f, 31, first_recheck);
    assert_eq!(f.task().state, ExecutionState::Waiting);
    assert_eq!(
        f.task().wait.as_ref().unwrap().deadline_ms,
        Some(first_recheck),
        "honour the completion check's earlier finite recheck"
    );
    for index in 0..2 {
        let now = f.task().goal.as_ref().unwrap().next_check_in_ms.unwrap();
        assert!(now < due);
        f.apply(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: vec![],
            held_work: vec![],
        });
        let event = f
            .inbox()
            .into_iter()
            .find(|e| e.state == "pending" && e.kind == "deadline_reached")
            .expect("one scheduled goal check-in");
        let prompt = format!("goal-checkin-{index}");
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            prompt: prompt.clone(),
            target: None,
            work: Some("p".into()),
            run: Some("run".into()),
            now: now + 1,
            through: 0,
        });
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            state: "accepted".into(),
            now: now + 2,
        });
        begin(&f, &prompt, now + 3);
        f.apply(Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            handled: true,
            now: now + 4,
            reader: None,
        });
        yield_on(&f, &prompt, now + 5, due);
        settle(&f, &prompt, now + 6, true);
        assess_waiting(&f, now + 7, due);
        let task = f.task();
        assert_eq!(
            task.state,
            ExecutionState::Waiting,
            "check-in {index}: {}",
            task.reason
        );
        assert!(
            task.goal.as_ref().unwrap().next_check_in_ms.unwrap() >= now + 600_000,
            "do not burst through immediate repeated continuations"
        );
    }
    assert_eq!(f.wake("timer").state, "scheduled");
}

#[test]
fn a12_refused_checkin_preserves_the_wait_after_continuation() {
    for fired_before_refusal in [false, true] {
        let f = Fixture::new();
        let due = 55 * 60_000 + 10;
        start(&f, due);
        settle(&f, "p", 30, true);
        let check = f.task().pending_prompt_id.unwrap();
        begin(&f, &check, 31);
        f.apply(Operation::EvaluateGoal {
            task: "p".into(),
            prompt: check,
            result: serde_json::json!({"status":"continue","reason":"one remaining work turn"})
                .to_string(),
            now: 32,
        });
        let work = f.task().pending_prompt_id.unwrap();
        begin(&f, &work, 40);
        yield_on(&f, &work, 41, due);
        settle(&f, &work, 42, true);
        assess_waiting(&f, 43, due);
        let now = f.task().goal.as_ref().unwrap().next_check_in_ms.unwrap();
        f.apply(Operation::Sweep {
            now,
            vault_wait_recipients: Vec::new(),
            busy_recipients: vec![],
            held_work: vec![],
        });
        let event = f
            .inbox()
            .into_iter()
            .find(|event| event.state == "pending" && event.kind == "deadline_reached")
            .unwrap();
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            prompt: "refused-goal-checkin".into(),
            target: None,
            work: Some("p".into()),
            run: Some("run".into()),
            now: now + 1,
            through: 0,
        });
        if fired_before_refusal {
            f.apply(Operation::FireWakes { now: due });
        }
        f.apply(Operation::Receipt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: event.sequence,
            state: "rejected".into(),
            now: if fired_before_refusal {
                due + 1
            } else {
                now + 2
            },
        });
        assert_eq!(f.task().state, ExecutionState::Waiting);
    }
}

/// Review of #1889 (round 9): a goal waits on its timer and its recurring check-in schedule; a
/// fire of the schedule is admitted (alone, or leading a message) and the person cancels the
/// schedule before the send. The send boundary withdraws or cuts the fire and the goal waits
/// again with the check-in it had: admission did not take it.
#[test]
fn a_goal_the_send_boundary_gives_back_its_wait_keeps_its_check_in() {
    for with_message in [false, true] {
        let f = Fixture::new();
        let due = 55 * 60_000 + 10;
        start(&f, due);
        let beat = f.create("beat", "timer", Some(120_000), Some(120_000));
        let sources = vec![
            "completion-timer".to_string(),
            "completion-beat".to_string(),
        ];
        f.apply(Operation::Yield {
            task: "p".into(),
            prompt: "p".into(),
            registrations: sources.clone(),
            cursor: 0,
            deadline: Some(due),
            reason: "Requested timer and check-in schedule remain armed".into(),
            now: 20,
        });
        settle(&f, "p", 30, true);
        let check = f.task().pending_prompt_id.unwrap();
        begin(&f, &check, 31);
        f.apply(Operation::EvaluateGoal {
            task: "p".into(),
            prompt: check,
            result:
                serde_json::json!({"status":"continue","reason":"Requested timer remains armed"})
                    .to_string(),
            now: 32,
        });
        let check_in = f.task().goal.as_ref().unwrap().next_check_in_ms.unwrap();
        assert!(check_in > 120_000 && check_in < due);
        f.apply(Operation::FireWakes { now: 120_000 });
        let fire = f
            .inbox()
            .into_iter()
            .find(|e| e.source_id == beat.id)
            .unwrap();
        let through = if with_message {
            let Outcome::Event(message) = f.apply(Operation::Occur(occurrence(
                "room",
                "agent",
                "peer",
                "short-message",
                "message",
                serde_json::json!({"message": "please also check the build"}),
            ))) else {
                panic!("the message was not recorded")
            };
            message.sequence
        } else {
            0
        };
        let prompt = "fire-batch";
        f.apply(Operation::Attempt {
            room: "room".into(),
            agent: "agent".into(),
            sequence: fire.sequence,
            prompt: prompt.into(),
            target: None,
            work: None,
            run: Some("run".into()),
            now: 120_001,
            through,
        });
        assert_eq!(
            f.task().state,
            ExecutionState::Working,
            "the fire woke the goal"
        );
        f.apply(Operation::CancelOwnerWake {
            id: beat.id.clone(),
            room: "room".into(),
            owner: "owner".into(),
        });
        begin(&f, prompt, 120_002);
        f.store
            .agent_lifecycle(Operation::BindSubmission {
                room: "room".into(),
                agent: "agent".into(),
                sequence: fire.sequence,
                prompt: prompt.into(),
                target: None,
                run: "run".into(),
                submit_epoch: 1,
                before_send: true,
                now: 120_003,
            })
            .unwrap();
        let task = f
            .store
            .agent_tasks(Some("room"), Some("agent"))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == "p")
            .unwrap();
        assert_eq!(
            (&task.state, task.goal.as_ref().unwrap().next_check_in_ms),
            (&ExecutionState::Waiting, Some(check_in)),
            "with_message={with_message}: the goal waits again with its check-in: {task:?}"
        );
    }
}
