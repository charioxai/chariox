// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2807: passive cancellation notices stay emitted on plain Stops, are bounded to at most
//! 2,048 bytes, and settle automatically once a turn that carried them reaches the provider and
//! ends.
use super::tests::Fixture;
use super::*;

const ROOM: &str = "room";
const AGENT: &str = "parent";

fn timer_wake(task: &str, id: &str, due: u64) -> AgentWake {
    let registration = format!("completion-{id}");
    serde_json::from_value(serde_json::json!({
        "id": id,
        "task_id": task,
        "room_id": ROOM,
        "agent_id": AGENT,
        "registration_id": registration,
        "kind": "timer",
        "label": format!("timer for {task}"),
        "state": "scheduled",
        "created_at_ms": 1,
        "verified_at_ms": 1,
        "next_due_ms": due,
        "interval_ms": null,
        "command": [],
        "match_text": null,
        "matched_at_ms": null,
        "pid": null,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null,
    }))
    .unwrap()
}

fn begin_and_arm_timer(f: &Fixture, prompt: &str, wake_id: &str, due: u64) -> AgentTaskExecution {
    f.begin(prompt);
    f.apply(Operation::CreateWake {
        task: prompt.into(),
        prompt: prompt.into(),
        wake: timer_wake(prompt, wake_id, due),
    });
    f.store.agent_task(prompt).unwrap().unwrap()
}

fn cancel_task(f: &Fixture, task_id: &str) -> AgentTaskExecution {
    let current = f.store.agent_task(task_id).unwrap().unwrap();
    let Outcome::Task(cancelled) = f.apply(Operation::CancelTask {
        task: current.task_id,
        owner: "owner".into(),
        revision: current.revision,
    }) else {
        panic!("expected cancelled task")
    };
    cancelled
}

fn prepare_hint(f: &Fixture, prompt: &str) -> Option<(CancellationNoticeSummary, String)> {
    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    let rendered = render_owner_cancellations_context(&summary)?;
    f.apply(Operation::RecordCancellationNoticeTurn {
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: prompt.into(),
        through_sequence: summary.max_sequence,
    });
    Some((summary, rendered))
}

fn mark_delivered(f: &Fixture, prompt: &str) {
    f.apply(Operation::MarkCancellationNoticeTurnDelivered {
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: prompt.into(),
    });
}

fn reopen(f: &mut Fixture) {
    let temporary = DurableKernelStateStore::open_owned(f.root.join("temporary.sqlite")).unwrap();
    drop(std::mem::replace(&mut f.store, temporary));
    f.store = DurableKernelStateStore::open_owned(f.root.join("state.sqlite")).unwrap();
}

#[test]
fn plain_stops_emit_bounded_notice_reach_provider_and_settle_after_delivered_turn() {
    let f = Fixture::new();
    for i in 0..75 {
        let prompt = format!("plain-{i}");
        f.begin(&prompt);
        if i % 2 == 0 {
            let Outcome::Settled { task, .. } = f.apply(Operation::Settle {
                room: ROOM.into(),
                agent: AGENT.into(),
                prompt: prompt.clone(),
                run: "run".into(),
                has_answer: false,
                cancelled: true,
                now: i as u64 + 10,
            }) else {
                panic!("settled cancelled plain turn")
            };
            assert_eq!(task.state, ExecutionState::Cancelled);
            assert!(task.stopped_by_owner());
        } else {
            let cancelled = cancel_task(&f, &prompt);
            assert_eq!(cancelled.state, ExecutionState::Cancelled);
            assert!(cancelled.stopped_by_owner());
        }
    }
    // Every plain Stop emits a notice, and the next turn carries one bounded block (<= 2,048 B).
    f.begin("after-75-plain-stops");
    let (summary, rendered) =
        prepare_hint(&f, "after-75-plain-stops").expect("plain Stops must tell the next turn");
    assert_eq!(summary.total, 75);
    assert_eq!(summary.newest.len(), MAX_FULL_CANCELLATION_NOTICES);
    assert!(
        rendered.len() <= MAX_CANCELLATION_CONTEXT_BYTES,
        "rendered block must stay <= {MAX_CANCELLATION_CONTEXT_BYTES} B, got {}",
        rendered.len()
    );
    assert!(
        rendered.contains("The owner cancelled this work"),
        "{rendered}"
    );
    assert!(rendered.contains("plain-74"), "{rendered}");
    assert!(
        rendered.contains("Plus 72 older cancelled work/wait notices."),
        "{rendered}"
    );

    // Once the turn carrying the block reaches the provider and ends, all 75 notices settle.
    mark_delivered(&f, "after-75-plain-stops");
    f.settle("after-75-plain-stops", true);
    let after = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        after.total, 0,
        "all 75 plain-Stop notices must settle once the delivered turn ends"
    );
    assert!(render_owner_cancellations_context(&after).is_none());
}

#[test]
fn stop_of_work_with_open_timer_or_delegate_leaves_one_notice() {
    let f = Fixture::new();
    begin_and_arm_timer(&f, "with-timer", "wake-timer-1", 60_000);
    cancel_task(&f, "with-timer");

    f.begin("p");
    f.register();
    cancel_task(&f, "p");

    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(summary.total, 2);
    assert_eq!(summary.newest.len(), 2);
    assert_eq!(summary.newest[0].payload["cancelled_work_id"], "with-timer");
    assert_eq!(summary.newest[1].payload["cancelled_work_id"], "p");
}

#[test]
fn cancellation_notice_is_told_once_when_delivered_turn_ends_and_kept_when_undelivered() {
    let f = Fixture::new();
    begin_and_arm_timer(&f, "stopped-work", "wake-1", 60_000);
    cancel_task(&f, "stopped-work");

    // Turn 2 carries the notice in its prepared context, but fails before reaching the provider.
    f.begin("failed-before-delivery");
    let (_, rendered_2) = prepare_hint(&f, "failed-before-delivery").expect("notice present");
    assert!(rendered_2.contains("stopped-work"));
    f.apply(Operation::EndFailedTurn {
        task: "failed-before-delivery".into(),
        prompt: "failed-before-delivery".into(),
        reason: "dispatch failed before provider".into(),
    });
    assert_eq!(
        f.store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap()
            .total,
        1,
        "undelivered failed turn must keep the notice pending"
    );

    // Turn 3 carries the notice, then is withdrawn before dispatch: notice still stays.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: "withdrawn-before-delivery".into(),
        run: None,
        now: 5,
    });
    let _ = prepare_hint(&f, "withdrawn-before-delivery").expect("notice still present");
    f.apply(Operation::Withdraw {
        task: "withdrawn-before-delivery".into(),
    });
    assert_eq!(
        f.store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap()
            .total,
        1,
        "withdrawn undelivered turn must keep the notice pending"
    );

    // Turn 4 carries the notice, reaches the provider, and while it runs a NEW notice arrives.
    f.begin("delivered-turn");
    let (summary_4, rendered_4) = prepare_hint(&f, "delivered-turn").expect("notice present");
    assert_eq!(summary_4.total, 1);
    assert!(rendered_4.contains("stopped-work"));
    assert!(f
        .store
        .has_undelivered_cancellation_notice_turn(ROOM, AGENT, "delivered-turn")
        .unwrap());
    mark_delivered(&f, "delivered-turn");
    assert!(!f
        .store
        .has_undelivered_cancellation_notice_turn(ROOM, AGENT, "delivered-turn")
        .unwrap());

    // While delivered-turn is still running, the notice is not settled yet.
    assert_eq!(
        f.store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap()
            .total,
        1
    );

    // A newer cancellation arrives mid-turn (sequence > through_sequence).
    f.apply(Operation::Occur(occurrence(
        ROOM,
        AGENT,
        "later-wait",
        "owner-cancelled",
        "work_cancelled",
        serde_json::json!({
            "wait_work_id": "later-work",
            "message": "The person cancelled your wait on `later`"
        }),
    )));

    // Delivered turn ends: only the notice it carried settles; the newer one stays.
    f.settle("delivered-turn", true);
    let after_4 = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(after_4.total, 1);
    assert_eq!(after_4.newest[0].payload["wait_work_id"], "later-work");

    // Turn 5 carries the newer notice, reaches provider, and ends: inbox has 0 unsettled notices.
    f.begin("turn-5");
    let (_, rendered_5) = prepare_hint(&f, "turn-5").expect("newer notice present");
    assert!(rendered_5.contains("later-work"));
    assert!(!rendered_5.contains("stopped-work"));
    mark_delivered(&f, "turn-5");
    f.settle("turn-5", true);

    assert_eq!(
        f.store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap()
            .total,
        0,
        "all carried notices must settle automatically without manual ack"
    );
}

#[test]
fn already_stuck_agent_with_128_legacy_notices_renders_bounded_and_settles_on_first_delivered_turn()
{
    let mut f = Fixture::new();
    for i in 1..=128 {
        f.apply(Operation::Occur(occurrence(
            ROOM,
            AGENT,
            &format!("legacy-work-{i}"),
            "owner-cancelled",
            "work_cancelled",
            serde_json::json!({
                "cancelled_work_id": format!("legacy-work-{i}"),
                "reason": "Stopped by you",
                "message": "The owner cancelled this work and everything it kept open. Keep it cancelled unless the owner starts new work.",
            }),
        )));
    }
    // Simulate a kernel upgrade/restart against the already-stuck SQLite database.
    reopen(&mut f);

    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(summary.total, 128);
    assert_eq!(summary.newest.len(), MAX_FULL_CANCELLATION_NOTICES);
    let rendered = render_owner_cancellations_context(&summary).unwrap();
    assert!(
        rendered.len() <= MAX_CANCELLATION_CONTEXT_BYTES,
        "rendered block must respect fixed upper bound: {} bytes",
        rendered.len()
    );
    assert!(
        rendered.contains("Plus 125 older cancelled work/wait notices."),
        "{rendered}"
    );
    for id in ["legacy-work-126", "legacy-work-127", "legacy-work-128"] {
        assert!(
            rendered.contains(id),
            "newest notice {id} missing: {rendered}"
        );
    }
    assert!(
        !rendered.contains("legacy-work-1 "),
        "oldest notice must fold into count line: {rendered}"
    );
    // Fits easily inside Claude's native hook context limit alongside normal runtime instructions.
    let combined = format!("{}\n{rendered}", "r".repeat(12_000));
    crate::provider::ensure_claude_native_hidden_context_fits("provider-run-1", &combined)
        .expect("recovered prompt must fit Claude native hidden context");

    f.begin("first-after-update");
    f.apply(Operation::RecordCancellationNoticeTurn {
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: "first-after-update".into(),
        through_sequence: summary.max_sequence,
    });
    mark_delivered(&f, "first-after-update");
    f.settle("first-after-update", true);

    let after = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        after.total, 0,
        "first delivered turn must settle all 128 legacy notices"
    );
}

#[test]
fn stopped_work_never_restarts_after_its_cancellation_notice_settles() {
    let f = Fixture::new();
    // Arm a task with a timer wake, a delegate obligation, a live registration, and a yield wait.
    f.begin("p");
    f.register();
    f.subscribe();
    f.apply(Operation::CreateWake {
        task: "p".into(),
        prompt: "p".into(),
        wake: timer_wake("p", "wake-stopped", 5_000),
    });
    f.apply(Operation::Yield {
        task: "p".into(),
        prompt: "p".into(),
        registrations: vec!["reg".into(), "completion-wake-stopped".into()],
        cursor: 0,
        deadline: Some(5_000),
        reason: "waiting on delegate and timer".into(),
        now: 2,
    });
    f.settle("p", true);
    assert_eq!(
        f.store.agent_task("p").unwrap().unwrap().state,
        ExecutionState::Waiting
    );

    // Owner stops the waiting task -> emits one notice and retires registrations/wait/obligations.
    let cancelled = cancel_task(&f, "p");
    assert_eq!(cancelled.state, ExecutionState::Cancelled);
    assert!(cancelled.wait.is_none());
    assert!(f
        .store
        .agent_registrations("p")
        .unwrap()
        .iter()
        .all(|reg| !reg.live));

    // A later turn carries the notice, reaches the provider, and settles it completely.
    f.begin("next-turn");
    let _ = prepare_hint(&f, "next-turn").expect("cancellation notice present");
    mark_delivered(&f, "next-turn");
    f.settle("next-turn", true);
    assert_eq!(
        f.store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap()
            .total,
        0,
        "notice must now be gone"
    );

    // Now exercise every mechanism that could otherwise revive the stopped work:
    // 1. Timer fire past due time.
    let Outcome::Wakes(fired) = f.apply(Operation::FireWakes { now: 100_000 }) else {
        panic!("expected wakes outcome")
    };
    assert!(
        fired.is_empty(),
        "cancelled timer must not fire after its notice settled: {fired:?}"
    );
    // 2. Late source completion for the cancelled delegate.
    f.apply(Operation::SourceOutcome {
        public_answer: Some(serde_json::json!({"excerpt": "late result"})),
        room: ROOM.into(),
        source: "child".into(),
        occurrence: "late-done".into(),
        success: true,
        now: 100_001,
    });
    // 3. Periodic sweep past deadline.
    f.apply(Operation::Sweep {
        now: 100_002,
        busy_recipients: Vec::new(),
        vault_wait_recipients: Vec::new(),
        held_work: Vec::new(),
    });
    // 4. Attempting to continue the cancelled task is rejected.
    assert!(f
        .store
        .agent_lifecycle(Operation::BeginContinuation {
            task: "p".into(),
            room: ROOM.into(),
            agent: AGENT.into(),
            prompt: "p-revive".into(),
            run: Some("run".into()),
            now: 100_003,
        })
        .is_err());

    let task = f.store.agent_task("p").unwrap().unwrap();
    assert_eq!(task.state, ExecutionState::Cancelled);
    assert!(task.wait.is_none());
    assert_eq!(task.obligations[0].status, "cancelled");
    if let Some(front) = f.store.agent_delivery_front(ROOM, AGENT).unwrap() {
        assert!(
            woken_task(&[task], &front).is_none(),
            "late source completion for cancelled work must never wake or revive it: {front:?}"
        );
    }
}

#[test]
fn stop_during_restart_preserves_undelivered_notices_and_settles_delivered_ones() {
    // Subcase A: notice carried by turn-2, kernel restarts BEFORE delivery, turn-2 is stopped
    // during restart -> notice MUST survive for turn-3.
    {
        let mut f = Fixture::new();
        begin_and_arm_timer(&f, "work-1", "wake-1", 60_000);
        cancel_task(&f, "work-1");

        f.begin("turn-2");
        let _ = prepare_hint(&f, "turn-2").expect("notice present");
        reopen(&mut f);

        // Stop during restart before turn-2 ever reached the provider.
        cancel_task(&f, "turn-2");

        let after = f
            .store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap();
        assert_eq!(
            after.total, 2,
            "notice from work-1 must survive a restart-stop of undelivered turn-2 alongside turn-2's own notice"
        );
        assert_eq!(after.newest[0].payload["cancelled_work_id"], "work-1");
        assert_eq!(after.newest[1].payload["cancelled_work_id"], "turn-2");
    }

    // Subcase B: notice carried by turn-2, turn-2 REACHES provider (delivered=1), kernel restarts,
    // turn-2 (which itself armed a timer) is stopped during restart -> work-1's notice settles,
    // while turn-2's own new notice stays pending for turn-3.
    {
        let mut f = Fixture::new();
        begin_and_arm_timer(&f, "work-1", "wake-1", 60_000);
        cancel_task(&f, "work-1");

        begin_and_arm_timer(&f, "turn-2", "wake-2", 60_000);
        let _ = prepare_hint(&f, "turn-2").expect("work-1 notice present");
        mark_delivered(&f, "turn-2");

        reopen(&mut f);
        cancel_task(&f, "turn-2");

        let after = f
            .store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap();
        assert_eq!(after.total, 1, "only turn-2's new notice should remain");
        assert_eq!(after.newest[0].payload["cancelled_work_id"], "turn-2");
    }
}

#[test]
fn two_stops_shortly_after_each_other_keep_both_when_undelivered_and_advance_when_delivered() {
    // Subcase A: two rapid stops where turn-2 never reached the provider -> both notices stay.
    {
        let f = Fixture::new();
        begin_and_arm_timer(&f, "turn-1", "wake-1", 60_000);
        cancel_task(&f, "turn-1");

        begin_and_arm_timer(&f, "turn-2", "wake-2", 60_000);
        let _ = prepare_hint(&f, "turn-2").expect("turn-1 notice present");
        // Stopped before delivery:
        cancel_task(&f, "turn-2");

        let summary = f
            .store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap();
        assert_eq!(summary.total, 2, "both notices must remain for turn-3");
        assert_eq!(summary.newest[0].payload["cancelled_work_id"], "turn-1");
        assert_eq!(summary.newest[1].payload["cancelled_work_id"], "turn-2");

        // Turn 3 carries both, reaches provider, and settles both.
        f.begin("turn-3");
        let (_, rendered) = prepare_hint(&f, "turn-3").expect("both notices present");
        assert!(rendered.contains("turn-1") && rendered.contains("turn-2"));
        mark_delivered(&f, "turn-3");
        f.settle("turn-3", true);
        assert_eq!(
            f.store
                .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
                .unwrap()
                .total,
            0
        );
    }

    // Subcase B: turn-2 DID reach the provider before Stop 2 -> turn-1 notice settles, turn-2
    // notice stays; and a repeated Stop on turn-2 creates no duplicate notice.
    {
        let f = Fixture::new();
        begin_and_arm_timer(&f, "turn-1", "wake-1", 60_000);
        cancel_task(&f, "turn-1");

        begin_and_arm_timer(&f, "turn-2", "wake-2", 60_000);
        let _ = prepare_hint(&f, "turn-2").expect("turn-1 notice present");
        mark_delivered(&f, "turn-2");
        cancel_task(&f, "turn-2");
        // Duplicate Stop on already-cancelled turn-2 is idempotent.
        cancel_task(&f, "turn-2");

        let summary = f
            .store
            .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
            .unwrap();
        assert_eq!(summary.total, 1);
        assert_eq!(summary.newest[0].payload["cancelled_work_id"], "turn-2");
    }
}

#[test]
fn plain_stop_after_delivered_message_keeps_bounded_notice_until_next_delivered_turn() {
    let f = Fixture::new();
    f.begin("p");
    f.register_owed();
    f.apply(Operation::DispatchReceipt {
        id: "obligation".into(),
        accepted: true,
        resource: None,
    });
    assert_eq!(f.task().obligations[0].status, "satisfied");

    let cancelled = cancel_task(&f, "p");
    assert_eq!(cancelled.state, ExecutionState::Cancelled);
    assert!(cancelled.stopped_by_owner());
    f.begin("after-p");
    let (summary, rendered) =
        prepare_hint(&f, "after-p").expect("plain Stop must tell the next turn");
    assert_eq!(summary.total, 1);
    assert_eq!(summary.newest[0].payload["cancelled_work_id"], "p");
    assert!(rendered.len() <= MAX_CANCELLATION_CONTEXT_BYTES);
    mark_delivered(&f, "after-p");
    f.settle("after-p", true);
    let after = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(after.total, 0);
}

#[test]
fn record_cancellation_notice_turn_resets_delivered_when_through_sequence_grows() {
    let f = Fixture::new();
    begin_and_arm_timer(&f, "work-1", "wake-1", 60_000);
    cancel_task(&f, "work-1");

    f.begin("turn-2");
    let _ = prepare_hint(&f, "turn-2").expect("work-1 notice present");
    mark_delivered(&f, "turn-2");

    // A second notice arrives and the hint for the same prompt is rebuilt without a second
    // delivery confirmation: delivered must reset to 0 so the newer notice cannot settle untold.
    begin_and_arm_timer(&f, "work-2", "wake-2", 60_000);
    cancel_task(&f, "work-2");
    let _ = prepare_hint(&f, "turn-2").expect("both notices present");
    assert!(f
        .store
        .has_undelivered_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());

    f.settle("turn-2", true);
    let remaining = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        remaining.total, 2,
        "rebuilt hint with newer notice that was not redelivered must not settle notices"
    );
}

#[test]
fn clear_cancellation_notice_turn_works_even_after_delivery_mark() {
    let f = Fixture::new();
    begin_and_arm_timer(&f, "work-1", "wake-1", 60_000);
    cancel_task(&f, "work-1");

    f.begin("turn-2");
    let _ = prepare_hint(&f, "turn-2").expect("work-1 notice present");
    assert!(f
        .store
        .has_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());
    assert!(!f
        .store
        .has_delivered_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());

    mark_delivered(&f, "turn-2");
    assert!(f
        .store
        .has_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());
    assert!(f
        .store
        .has_delivered_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());
    assert!(!f
        .store
        .has_undelivered_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());

    // Late Claude context fitting omitting the block must still clear the row and preserve notices.
    f.apply(Operation::ClearCancellationNoticeTurn {
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: "turn-2".into(),
    });
    assert!(!f
        .store
        .has_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());
    assert!(!f
        .store
        .has_delivered_cancellation_notice_turn(ROOM, AGENT, "turn-2")
        .unwrap());
    f.settle("turn-2", true);
    let remaining = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(remaining.total, 1);
}

#[test]
fn ordinary_message_started_reply_turn_stop_keeps_cancellation_notice() {
    let f = Fixture::new();
    let Outcome::Event(request) = f.apply(Operation::Occur(InboxEvent {
        sequence: 0,
        room_id: ROOM.into(),
        agent_id: AGENT.into(),
        source_id: "asker".into(),
        occurrence_id: "req-ordinary-reply".into(),
        kind: "message".into(),
        payload: serde_json::json!({"message": "please answer", "sender_room_id": ROOM}),
        urgent: true,
        reply_requested: true,
        state: "pending".into(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: Some(10),
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    })) else {
        panic!("expected message event");
    };
    let task_id = format!("agent-event-{AGENT}-{}", request.sequence);
    // Operation::Attempt runs replies::bind, which returns early without inserting into
    // agent_reply_turns when prompt == request_source(event).
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: request.sequence,
        prompt: task_id.clone(),
        target: None,
        run: Some("run".into()),
        now: 11,
        work: None,
        through: request.sequence,
    });
    f.begin(&task_id);
    cancel_task(&f, &task_id);

    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        summary.total, 1,
        "stopping a reply-requested turn must keep its cancellation notice even when agent_reply_turns has no row"
    );
    assert_eq!(
        summary.newest[0].payload["cancelled_work_id"],
        task_id.as_str()
    );
}

#[test]
fn steered_reply_turn_stop_keeps_cancellation_notice() {
    let f = Fixture::new();
    f.begin("plain-target");
    let Outcome::Event(request) = f.apply(Operation::Occur(InboxEvent {
        sequence: 0,
        room_id: ROOM.into(),
        agent_id: AGENT.into(),
        source_id: "asker".into(),
        occurrence_id: "req-steered-reply".into(),
        kind: "message".into(),
        payload: serde_json::json!({"message": "quick check", "sender_room_id": ROOM}),
        urgent: true,
        reply_requested: true,
        state: "pending".into(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: Some(10),
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    })) else {
        panic!("expected message event");
    };
    f.apply(Operation::Attempt {
        room: ROOM.into(),
        agent: AGENT.into(),
        sequence: request.sequence,
        prompt: "steer-prompt".into(),
        target: Some("plain-target".into()),
        run: Some("run".into()),
        now: 11,
        work: None,
        through: request.sequence,
    });
    cancel_task(&f, "plain-target");

    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        summary.total, 1,
        "stopping a turn carrying a steered reply request must keep its cancellation notice"
    );
}

#[test]
fn stop_of_child_watched_by_waiting_parent_keeps_cancellation_notice() {
    let f = Fixture::new();
    // Parent starts work and subscribes to watch the child agent.
    f.begin("parent-work");
    f.apply(Operation::Subscribe {
        task: "parent-work".into(),
        prompt: "parent-work".into(),
        registration: Registration {
            id: "reg-watch-child".into(),
            task_id: "parent-work".into(),
            source_id: "child-agent".into(),
            obligation_id: None,
            source_cursor: 0,
            live: true,
            peer: true,
        },
    });

    // Child runs a plain turn (no local wakes/obligations of its own) and is stopped by owner.
    f.apply(Operation::Begin {
        owner: "owner".into(),
        room: ROOM.into(),
        agent: "child-agent".into(),
        prompt: "child-turn-1".into(),
        run: Some("child-run".into()),
        now: 20,
    });
    let child_task = f.store.agent_task("child-turn-1").unwrap().unwrap();
    f.apply(Operation::CancelTask {
        task: child_task.task_id,
        owner: "owner".into(),
        revision: child_task.revision,
    });

    let child_summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, "child-agent", MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        child_summary.total, 1,
        "stopping a child watched by a waiting parent must not drop its cancellation notice"
    );
}

#[test]
fn agent_initiated_stop_of_plain_turn_keeps_cancellation_notice() {
    let f = Fixture::new();
    f.begin("child-plain-turn");
    let task = f.store.agent_task("child-plain-turn").unwrap().unwrap();
    f.apply(Operation::CancelTaskByAgent {
        task: task.task_id,
        owner: "owner".into(),
        revision: task.revision,
    });

    let summary = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        summary.total, 1,
        "an agent-initiated stop must keep its cancellation notice for the stopped agent's next turn"
    );
}

#[test]
fn end_before_delivered_still_settles_notices_once_delivery_is_recorded() {
    let f = Fixture::new();
    for i in 0..55 {
        let id = format!("stopped-{i:02}");
        f.begin(&id);
        cancel_task(&f, &id);
    }
    let before = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(before.total, 55);

    f.begin("fast-turn");
    let (summary, rendered) =
        prepare_hint(&f, "fast-turn").expect("bounded cancellation block prepared");
    assert_eq!(summary.total, 55);
    assert!(rendered.len() <= MAX_CANCELLATION_CONTEXT_BYTES);

    // Fast turn settles BEFORE delivery confirmation is recorded.
    f.settle("fast-turn", true);
    let while_unconfirmed = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        while_unconfirmed.total, 55,
        "notices must stay pending while delivery is still unconfirmed"
    );
    assert!(
        f.store
            .has_undelivered_cancellation_notice_turn(ROOM, AGENT, "fast-turn")
            .unwrap(),
        "tracking row must survive early clean end until delivery confirms"
    );

    // Delivery confirmation arrives right after the fast turn ended -> settles all 55 notices.
    mark_delivered(&f, "fast-turn");
    let after = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        after.total, 0,
        "late delivery confirmation after clean end must settle all carried notices"
    );
    assert!(
        !f.store
            .has_cancellation_notice_turn(ROOM, AGENT, "fast-turn")
            .unwrap(),
        "tracking row must be deleted once late delivery settles the ended turn"
    );
}

#[test]
fn cancelled_turn_or_omitted_clear_before_delivered_never_settles_on_late_delivery() {
    let f = Fixture::new();
    f.begin("work-1");
    cancel_task(&f, "work-1");

    // Case A: turn fails/cancels (settle_if_delivered = false) before delivery mark.
    f.begin("failed-turn");
    let _ = prepare_hint(&f, "failed-turn").expect("work-1 notice present");
    f.apply(Operation::EndFailedTurn {
        task: "failed-turn".into(),
        prompt: "failed-turn".into(),
        reason: "provider error".into(),
    });
    mark_delivered(&f, "failed-turn");
    let after_fail = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        after_fail.total, 1,
        "a blocked/failed turn must never settle notices even if a late delivery mark arrives"
    );

    // Case B: turn ends cleanly before delivery, then context fitting reports notices were omitted.
    f.begin("omitted-turn");
    let _ = prepare_hint(&f, "omitted-turn").expect("work-1 notice still present");
    f.settle("omitted-turn", true);
    f.apply(Operation::ClearCancellationNoticeTurn {
        room: ROOM.into(),
        agent: AGENT.into(),
        prompt: "omitted-turn".into(),
    });
    mark_delivered(&f, "omitted-turn");
    let after_omit = f
        .store
        .agent_cancellation_notice_summary(ROOM, AGENT, MAX_FULL_CANCELLATION_NOTICES)
        .unwrap();
    assert_eq!(
        after_omit.total, 1,
        "omitted notices cleared after early end must stay pending"
    );
}
