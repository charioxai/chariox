//! Row 1035: an agent whose earlier turn already holds a live wake (a process watcher, timer,
//! handed-over process, or open delegate) must not get a fresh 30-min "backstop for a stated
//! wait" timer on every later turn that ends stating a wait. Sources that will not wake the agent
//! (superseded kernel backstops, ended wakes, blocked earlier tasks, earlier declared waits,
//! auto-adopted leftovers, or cancelling wakes) still keep the rescue.
use super::*;
use crate::runtime::state::adopted_process_wake::{self as adopted, AdoptedDetail, Adoption};

fn settle(f: &Fixture, prompt: &str) {
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: prompt.into(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
}

#[tokio::test]
async fn earlier_turn_live_process_wake_suppresses_stated_wait_backstop() {
    // Case A: earlier turn yielded on a live process wake (phone2 04:50Z scenario).
    {
        let f = fixture("row1035-earlier-waiting-process", false).await;
        let turn_1 = f.begin("turn-1");
        let mut proc_wake = f.wake(&turn_1, "sim-watcher");
        proc_wake.kind = "process".into();
        proc_wake.state = "starting".into();
        proc_wake.label = "SIM watcher".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                wake: Box::new(proc_wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: proc_wake.id.clone(),
                pid: 4242,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        f.wait_on(&turn_1, &proc_wake.registration_id);
        settle(&f, &turn_1.prompt_id);
        assert_eq!(f.task(&turn_1.task_id).state, ExecutionState::Waiting);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting on the SIM watcher.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier waiting turn's live process wake must suppress backstop: {:?}; notices: {}",
            backstops(&f),
            f.notices()
        );
        assert!(
            !f.notices().contains("the kernel armed a backstop timer"),
            "row 1035: no backstop notice when an earlier turn holds a live wake: {}",
            f.notices()
        );
    }

    // Case B: earlier turn armed a live process wake and settled Done (outlives_turn).
    {
        let f = fixture("row1035-earlier-done-process", false).await;
        let turn_1 = f.begin("turn-1");
        let mut proc_wake = f.wake(&turn_1, "build-watcher");
        proc_wake.kind = "process".into();
        proc_wake.state = "starting".into();
        proc_wake.label = "cargo build".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                wake: Box::new(proc_wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: proc_wake.id.clone(),
                pid: 4243,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        settle(&f, &turn_1.prompt_id);
        assert_eq!(f.task(&turn_1.task_id).state, ExecutionState::Done);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting on the build watcher.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier done turn's outlived live process wake must suppress backstop: {:?}",
            backstops(&f)
        );
    }
}

#[tokio::test]
async fn earlier_turn_live_timer_handed_over_pid_and_delegate_suppress_backstop() {
    let now = crate::session::unix_epoch_ms();

    // Case A: earlier turn holds a live one-shot non-backstop timer (Waiting).
    {
        let f = fixture("row1035-earlier-timer", false).await;
        let turn_1 = f.begin("turn-1");
        let mut timer = f.wake(&turn_1, "morning-check");
        timer.kind = "timer".into();
        timer.state = "scheduled".into();
        timer.label = "06:58Z timer".into();
        timer.next_due_ms = Some(now + 3_600_000);
        f.runtime.arm_wake_source(&turn_1, &timer).unwrap();
        f.wait_on(&turn_1, &timer.registration_id);
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting on the 06:58Z timer.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier turn's live timer must suppress backstop: {:?}",
            backstops(&f)
        );
    }

    // Case B: earlier turn armed a recurring timer and settled Done (outlives_turn).
    {
        let f = fixture("row1035-earlier-recurring-timer", false).await;
        let turn_1 = f.begin("turn-1");
        let mut timer = f.wake(&turn_1, "heartbeat-timer");
        timer.kind = "timer".into();
        timer.state = "scheduled".into();
        timer.label = "heartbeat".into();
        timer.next_due_ms = Some(now + 600_000);
        timer.interval_ms = Some(600_000);
        f.runtime.arm_wake_source(&turn_1, &timer).unwrap();
        settle(&f, &turn_1.prompt_id);
        assert_eq!(f.task(&turn_1.task_id).state, ExecutionState::Done);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the next heartbeat.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier turn's live recurring timer must suppress backstop: {:?}",
            backstops(&f)
        );
    }

    // Case C: earlier turn explicitly handed over a PID (`chariox.events.process` with `pid`).
    {
        let f = fixture("row1035-earlier-handed-over", false).await;
        let turn_1 = f.begin("turn-1");
        let mut handed = f.wake(&turn_1, "handed-over-pid");
        handed.kind = adopted::KIND.into();
        handed.state = "starting".into();
        handed.label = "long build".into();
        handed.pid = Some(999_999);
        handed.detail = serde_json::to_value(AdoptedDetail {
            pid: 999_999,
            start_ticks: 12345,
            command: "cargo build".into(),
            adoption: Adoption::HandedOver,
            provider_wakes: false,
        })
        .unwrap();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                wake: Box::new(handed.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::WakeVerified {
                id: handed.id.clone(),
                now,
            })
            .unwrap();
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the handed-over build.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier turn's explicit handed-over process watch must suppress backstop: {:?}",
            backstops(&f)
        );
    }

    // Case D: earlier turn has an open delegate obligation (child subagent running).
    {
        let f = fixture("row1035-earlier-delegate", false).await;
        let turn_1 = f.begin("turn-1");
        f.store()
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: turn_1.prompt_id.clone(),
                run: Some(f.run.clone()),
                id: "delegate-child-1".into(),
                kind: "delegate".into(),
                resource: Some("child-agent-1".into()),
                now,
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::DispatchReceipt {
                id: "delegate-child-1".into(),
                accepted: true,
                resource: Some("child-agent-1".into()),
            })
            .unwrap();
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the helper agent.",
        );
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier turn's open delegate must suppress backstop: {:?}",
            backstops(&f)
        );
    }
}

#[tokio::test]
async fn earlier_turn_non_waking_sources_still_arm_stated_wait_backstop() {
    // Case A: earlier turn's superseded kernel backstop will be retired on fire, so Turn 2
    // MUST still arm its own backstop timer instead of being left stranded.
    {
        let f = fixture("row1035-superseded-backstop", false).await;
        let turn_1 = f.begin("turn-1");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_1.prompt_id,
            &f.run,
            "Waiting for the review.",
        );
        assert_eq!(backstops(&f).len(), 1);
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Still waiting for the review.",
        );
        assert_eq!(
            backstops(&f).len(),
            2,
            "row 1035: superseded earlier backstop must not suppress Turn 2's own rescue: {:?}",
            backstops(&f)
        );
    }

    // Case B: earlier turn's wake already fired/ended -> Turn 2 still gets a backstop.
    {
        let f = fixture("row1035-ended-wake", false).await;
        let now = crate::session::unix_epoch_ms();
        let turn_1 = f.begin("turn-1");
        let mut timer = f.wake(&turn_1, "old-timer");
        timer.kind = "timer".into();
        timer.state = "scheduled".into();
        timer.next_due_ms = Some(now + 60_000);
        f.runtime.arm_wake_source(&turn_1, &timer).unwrap();
        settle(&f, &turn_1.prompt_id);
        f.store()
            .agent_lifecycle(Operation::FireWakes { now: now + 120_000 })
            .unwrap();

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the next check.",
        );
        assert_eq!(
            backstops(&f).len(),
            1,
            "row 1035: ended wake must not suppress Turn 2's backstop: {:?}",
            backstops(&f)
        );
    }

    // Case C: earlier turn is Blocked (wakes.rs cancels its timer instead of waking) -> Turn 2
    // still gets a backstop.
    {
        let f = fixture("row1035-blocked-earlier", false).await;
        let now = crate::session::unix_epoch_ms();
        let turn_1 = f.begin("turn-1");
        let mut timer = f.wake(&turn_1, "blocked-timer");
        timer.kind = "timer".into();
        timer.state = "scheduled".into();
        timer.next_due_ms = Some(now + 3_600_000);
        f.runtime.arm_wake_source(&turn_1, &timer).unwrap();
        f.store()
            .agent_lifecycle(Operation::Block {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                reason: "Need owner input".into(),
            })
            .unwrap();

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the deploy.",
        );
        assert_eq!(
            backstops(&f).len(),
            1,
            "row 1035: blocked earlier task's timer must not suppress Turn 2's backstop: {:?}",
            backstops(&f)
        );
    }

    // Case D: earlier turn's declared wait (`declared: true`) does not survive across turns.
    {
        let f = fixture("row1035-earlier-declared", false).await;
        let now = crate::session::unix_epoch_ms();
        let turn_1 = f.begin("turn-1");
        let mut declared = f.wake(&turn_1, "declared-wait");
        declared.kind = "timer".into();
        declared.state = "scheduled".into();
        declared.next_due_ms = Some(now + 3_600_000);
        declared.detail = serde_json::json!({"declared": true});
        f.runtime.arm_wake_source(&turn_1, &declared).unwrap();
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the PR.",
        );
        assert_eq!(
            backstops(&f).len(),
            1,
            "row 1035: earlier turn's declared wait must not suppress Turn 2's backstop: {:?}",
            backstops(&f)
        );
    }

    // Case E: earlier turn's auto-adopted leftover command (`Adoption::LeftRunning`) may never
    // exit (e.g. a dev server) and must not suppress a stated-wait backstop.
    {
        let f = fixture("row1035-earlier-auto-adopted", false).await;
        let now = crate::session::unix_epoch_ms();
        let turn_1 = f.begin("turn-1");
        let mut leftover = f.wake(&turn_1, "leftover-server");
        leftover.kind = adopted::KIND.into();
        leftover.state = "starting".into();
        leftover.label = "dev server".into();
        leftover.pid = Some(999_998);
        leftover.detail = serde_json::to_value(AdoptedDetail {
            pid: 999_998,
            start_ticks: 12346,
            command: "python3 -m http.server".into(),
            adoption: Adoption::LeftRunning,
            provider_wakes: false,
        })
        .unwrap();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                wake: Box::new(leftover.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::WakeVerified {
                id: leftover.id.clone(),
                now,
            })
            .unwrap();
        settle(&f, &turn_1.prompt_id);

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the review.",
        );
        assert_eq!(
            backstops(&f).len(),
            1,
            "row 1035: auto-adopted leftover command must not suppress Turn 2's backstop: {:?}",
            backstops(&f)
        );
    }

    // Case F: earlier turn's wake is already cancelling -> Turn 2 still gets a backstop.
    {
        let f = fixture("row1035-cancelling-wake", false).await;
        let now = crate::session::unix_epoch_ms();
        let turn_1 = f.begin("turn-1");
        let mut proc_wake = f.wake(&turn_1, "cancelling-proc");
        proc_wake.kind = "process".into();
        proc_wake.state = "starting".into();
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: turn_1.task_id.clone(),
                prompt: turn_1.prompt_id.clone(),
                wake: Box::new(proc_wake.clone()),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::ProcessStarted {
                id: proc_wake.id.clone(),
                pid: 4244,
                now,
            })
            .unwrap();
        settle(&f, &turn_1.prompt_id);
        f.store()
            .agent_lifecycle(Operation::CancelOwnerWake {
                id: proc_wake.id.clone(),
                room: f.room.clone(),
                owner: "local".into(),
            })
            .unwrap();

        let turn_2 = f.begin("turn-2");
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &turn_2.prompt_id,
            &f.run,
            "Waiting for the next run.",
        );
        assert_eq!(
            backstops(&f).len(),
            1,
            "row 1035: cancelling wake must not suppress Turn 2's backstop: {:?}",
            backstops(&f)
        );
    }
}

#[tokio::test]
async fn turn_end_wake_check_does_not_scan_finished_task_history() {
    use crate::durable_state::DurableKernelStateStore;

    let now = crate::session::unix_epoch_ms();
    let f = fixture("row1035-flat-history", false).await;

    // Seed an earlier finished turn with a live timer wake (`outlives_turn`) so the check must
    // still inspect live work and suppress backstops after thousands of finished turns.
    let turn_live = f.begin("turn-live-timer");
    let mut timer = f.wake(&turn_live, "earlier-live-timer");
    timer.kind = "timer".into();
    timer.state = "scheduled".into();
    timer.next_due_ms = Some(now + 3_600_000);
    f.runtime.arm_wake_source(&turn_live, &timer).unwrap();
    settle(&f, &turn_live.prompt_id);

    // Capture a settled plain task shape to clone as finished turn history.
    let sample_turn = f.begin("turn-sample");
    settle(&f, &sample_turn.prompt_id);
    let sample_task = f
        .store()
        .agent_turn_task(&f.room, &f.agent, &sample_turn.prompt_id)
        .unwrap()
        .expect("settled sample task");

    let seed_finished = |from: usize, to: usize| {
        let mut db = rusqlite::Connection::open(f.store().path()).unwrap();
        let tx = db.transaction().unwrap();
        for n in from..to {
            let mut finished = sample_task.clone();
            finished.task_id = format!("history-task-{n}");
            finished.prompt_id = format!("history-prompt-{n}");
            tx.execute(
                "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) \
                 VALUES(?1,?2,?3,?4,?5,1)",
                rusqlite::params![
                    finished.task_id,
                    finished.room_id,
                    finished.agent_id,
                    finished.prompt_id,
                    serde_json::to_string(&finished).unwrap(),
                ],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    };

    let mut plain_steps = Vec::new();
    let mut stated_wait_steps = Vec::new();
    let mut seeded = 0usize;
    for (idx, target) in [10usize, 1_000usize].into_iter().enumerate() {
        seed_finished(seeded, target);
        seeded = target;

        let plain_turn = f.begin(&format!("plain-{idx}"));
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &plain_turn.prompt_id,
            &f.run,
            "Finished the requested check.",
        );
        plain_steps.push(DurableKernelStateStore::last_task_query_steps_for_test());
        settle(&f, &plain_turn.prompt_id);

        let wait_turn = f.begin(&format!("wait-{idx}"));
        f.runtime.owned.arm_wakes_at_turn_end(
            &f.room,
            &f.agent,
            &wait_turn.prompt_id,
            &f.run,
            "Waiting for the deploy.",
        );
        stated_wait_steps.push(DurableKernelStateStore::last_task_query_steps_for_test());
        assert!(
            backstops(&f).is_empty(),
            "row 1035: earlier live timer must still suppress backstop after {target} finished turns"
        );
        settle(&f, &wait_turn.prompt_id);
    }

    assert!(
        plain_steps[1] <= plain_steps[0] + 64,
        "ordinary turn end grew task query work from {} to {} SQLite steps after 1000 finished turns",
        plain_steps[0],
        plain_steps[1]
    );
    assert!(
        stated_wait_steps[1] <= stated_wait_steps[0] + 64,
        "stated-wait turn end grew task query work from {} to {} SQLite steps after 1000 finished turns",
        stated_wait_steps[0],
        stated_wait_steps[1]
    );

    // Once the earlier timer fires and settles, a stated-wait turn must arm a backstop again,
    // still without scanning the 1,000 finished turns.
    f.store()
        .agent_lifecycle(Operation::FireWakes {
            now: now + 3_700_000,
        })
        .unwrap();
    let after_fire = f.begin("wait-after-fire");
    f.runtime.owned.arm_wakes_at_turn_end(
        &f.room,
        &f.agent,
        &after_fire.prompt_id,
        &f.run,
        "Waiting for the deploy.",
    );
    let after_fire_steps = DurableKernelStateStore::last_task_query_steps_for_test();
    assert_eq!(
        backstops(&f).len(),
        1,
        "row 1035: after earlier timer ends, stated wait must arm a backstop"
    );
    assert!(
        after_fire_steps <= stated_wait_steps[0] + 64,
        "stated-wait turn end after timer settled grew from {} to {} SQLite steps",
        stated_wait_steps[0],
        after_fire_steps
    );
}
