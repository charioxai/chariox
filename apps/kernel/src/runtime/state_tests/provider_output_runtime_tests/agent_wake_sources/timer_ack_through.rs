//! Row 897: `ack` with `through` skips other tasks' timer events, and a plain ack
//! (`handled: false`) of a timer wake tells the agent to settle it with `handled: true`.
use super::*;

fn create_timer(
    f: &Fixture,
    task_id: &str,
    wake_id: &str,
    label: &str,
    due_ms: u64,
    interval_ms: Option<u64>,
) -> AgentWake {
    let wake = AgentWake {
        id: wake_id.into(),
        task_id: task_id.into(),
        room_id: f.room.clone(),
        agent_id: f.agent.clone(),
        registration_id: format!("completion-{wake_id}"),
        kind: "timer".into(),
        label: label.into(),
        state: "scheduled".into(),
        created_at_ms: due_ms.saturating_sub(1_000),
        verified_at_ms: Some(due_ms.saturating_sub(1_000)),
        next_due_ms: Some(due_ms),
        interval_ms,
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
    };
    let Outcome::Wakes(mut wakes) = f
        .store()
        .agent_lifecycle(Operation::CreateWake {
            task: task_id.into(),
            prompt: task_id.into(),
            wake,
        })
        .unwrap()
    else {
        panic!("expected wake")
    };
    wakes.remove(0)
}

#[tokio::test]
async fn ack_through_preserves_other_tasks_timer_events_and_reports_other_work() {
    let f = fixture("timer-ack-other-work", true).await;
    let now = crate::session::unix_epoch_ms();
    // An earlier waiting task `earlier` owns a recurring timer and a one-shot timer.
    let earlier = f.begin("earlier");
    let heartbeat = create_timer(
        &f,
        &earlier.task_id,
        "wake-earlier-hb",
        "heartbeat",
        now + 1_000,
        Some(60_000),
    );
    let oneshot = create_timer(
        &f,
        &earlier.task_id,
        "wake-earlier-once",
        "check once",
        now + 1_000,
        None,
    );
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: earlier.task_id.clone(),
            prompt: earlier.prompt_id.clone(),
            registrations: vec![
                heartbeat.registration_id.clone(),
                oneshot.registration_id.clone(),
            ],
            cursor: 0,
            deadline: Some(now + 120_000),
            reason: "wait for earlier timers".into(),
            now,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: earlier.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: false,
            cancelled: false,
            now: now + 1,
        })
        .unwrap();
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Waiting);

    // Both timers of `earlier` fire.
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: now + 2_000 })
        .unwrap();
    let inbox_after_fire = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    let hb_seq = inbox_after_fire
        .iter()
        .find(|e| e.source_id == heartbeat.id)
        .unwrap()
        .sequence;
    let once_seq = inbox_after_fire
        .iter()
        .find(|e| e.source_id == oneshot.id)
        .unwrap()
        .sequence;

    // A separate running turn (the active prompt) receives a peer message after both timers.
    let current = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let Outcome::Event(msg) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                "peer",
                "msg-current",
                "message",
                serde_json::json!({"message": "for current turn"}),
            ),
        ))
        .unwrap()
    else {
        panic!("expected message event")
    };

    // Current turn reads inbox (so all three events are marked shown) and acks through `msg`.
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &current,
        serde_json::json!({}),
    )
    .await
    .unwrap();

    let ack = call(
        &f,
        &token,
        "chariox.events.ack",
        &current,
        serde_json::json!({"through": msg.sequence, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        ack["acknowledged"],
        serde_json::json!([msg.sequence]),
        "only current turn's message should be acknowledged: {ack}"
    );
    assert_eq!(
        ack["skipped"],
        serde_json::json!([
            {"sequence": hb_seq, "reason": "other_work"},
            {"sequence": once_seq, "reason": "other_work"},
        ]),
        "earlier task's timers must be skipped with reason other_work: {ack}"
    );

    let rows = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(
        rows.iter().find(|e| e.sequence == hb_seq).unwrap().state,
        "pending"
    );
    assert_eq!(
        rows.iter().find(|e| e.sequence == once_seq).unwrap().state,
        "pending"
    );
    assert_eq!(
        rows.iter()
            .find(|e| e.sequence == msg.sequence)
            .unwrap()
            .state,
        "handled"
    );
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Waiting);
    assert!(
        f.task(&earlier.task_id)
            .obligations
            .iter()
            .any(|o| o.id == oneshot.id && o.status == "settling"),
        "earlier one-shot timer obligation must stay settling"
    );

    // Calling `ack` with `through` covering only the other task's timers acknowledges nothing and explains why.
    let only_other = call(
        &f,
        &token,
        "chariox.events.ack",
        &current,
        serde_json::json!({"through": once_seq}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        only_other["acknowledged"],
        serde_json::json!([]),
        "{only_other}"
    );
    let reason = only_other["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("other work") && reason.contains("sequence"),
        "expected explanation naming other work and exact sequence: {only_other}"
    );
}

#[tokio::test]
async fn ack_through_still_acknowledges_after_turn_timer_delivered_to_this_turn() {
    let f = fixture("timer-ack-delivered-to-this-turn", true).await;
    let now = crate::session::unix_epoch_ms();
    // An earlier task armed a one-shot timer and finished (`outlives_turn`).
    let earlier = f.begin("earlier-done");
    let once = create_timer(
        &f,
        &earlier.task_id,
        "wake-done-once",
        "follow up",
        now + 1_000,
        None,
    );
    f.store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: earlier.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: now + 1,
        })
        .unwrap();
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Done);
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: now + 2_000 })
        .unwrap();
    let seq = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .iter()
        .find(|e| e.source_id == once.id)
        .unwrap()
        .sequence;

    // The timer wake was delivered to the current turn (`prompt_id == f.prompt_id`).
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: seq,
            prompt: f.prompt_id.clone(),
            target: None,
            run: Some(f.run.clone()),
            now: now + 2_100,
            work: None,
            through: seq,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: seq,
            state: "accepted".into(),
            now: now + 2_200,
        })
        .unwrap();

    let current = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &current,
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let ack = call(
        &f,
        &token,
        "chariox.events.ack",
        &current,
        serde_json::json!({"through": seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(ack["acknowledged"], serde_json::json!([seq]), "{ack}");
    assert_eq!(ack["skipped"], serde_json::json!([]), "{ack}");
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].state,
        "handled"
    );
}

#[tokio::test]
async fn plain_ack_of_timer_wake_tells_agent_to_ack_with_handled_true_and_settles_cleanly() {
    let f = fixture("timer-plain-ack-guidance", true).await;
    let now = crate::session::unix_epoch_ms();
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;

    // 1. One-shot timer fires -> `source_completed` with obligation `settling`.
    let once = create_timer(
        &f,
        &task.task_id,
        "wake-once",
        "check once",
        now + 1_000,
        None,
    );
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: now + 2_000 })
        .unwrap();
    let once_seq = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .iter()
        .find(|e| e.source_id == once.id)
        .unwrap()
        .sequence;

    // Agent reads inbox and calls plain `ack` with `sequence` (omitting `handled`).
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let plain_seq = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"sequence": once_seq}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(plain_seq["acknowledged"], once_seq, "{plain_seq}");
    let reason = plain_seq["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("handled: true") && reason.contains(&once_seq.to_string()),
        "plain sequence ack of timer wake must instruct handled: true: {plain_seq}"
    );
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].state,
        "acknowledged"
    );
    assert!(f
        .task(&task.task_id)
        .obligations
        .iter()
        .any(|o| o.id == once.id && o.status == "settling"));

    // Agent reads the now-empty inbox, then retries plain `ack` with `through`.
    let empty_inbox = call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(empty_inbox["events"], serde_json::json!([]));

    let plain_through_retry = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": once_seq}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        plain_through_retry["acknowledged"],
        serde_json::json!([]),
        "{plain_through_retry}"
    );
    let retry_reason = plain_through_retry["reason"].as_str().unwrap_or_default();
    assert!(
        retry_reason.contains("handled: true") && retry_reason.contains(&once_seq.to_string()),
        "reason after plain ack of timer wake must say to ack with handled: true: {plain_through_retry}"
    );

    // Settling via `through` with `handled: true` promotes `acknowledged` -> `handled` and satisfies the obligation.
    let settled = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": once_seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        settled["acknowledged"],
        serde_json::json!([once_seq]),
        "{settled}"
    );
    assert!(settled.get("reason").is_none(), "{settled}");
    assert_eq!(
        f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].state,
        "handled"
    );
    assert!(f
        .task(&task.task_id)
        .obligations
        .iter()
        .any(|o| o.id == once.id && o.status == "satisfied"));

    // Once handled, a subsequent `ack` through reports already settled without asking for `handled: true`.
    let already_settled = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": once_seq}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        already_settled["acknowledged"],
        serde_json::json!([]),
        "{already_settled}"
    );
    let settled_reason = already_settled["reason"].as_str().unwrap_or_default();
    assert!(
        settled_reason.contains("already settled") && !settled_reason.contains("handled: true"),
        "{already_settled}"
    );

    // 2. Recurring timer (`timer_fired`) with plain `ack({ through })` also instructs `handled: true`.
    let recurring = create_timer(
        &f,
        &task.task_id,
        "wake-recurring",
        "heartbeat",
        now + 3_000,
        Some(60_000),
    );
    f.store()
        .agent_lifecycle(Operation::FireWakes { now: now + 4_000 })
        .unwrap();
    let hb_seq = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .iter()
        .find(|e| e.source_id == recurring.id)
        .unwrap()
        .sequence;
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let plain_hb = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": hb_seq}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(
        plain_hb["acknowledged"],
        serde_json::json!([hb_seq]),
        "{plain_hb}"
    );
    let hb_reason = plain_hb["reason"].as_str().unwrap_or_default();
    assert!(
        hb_reason.contains("handled: true") && hb_reason.contains(&hb_seq.to_string()),
        "plain through ack of recurring timer_fired must instruct handled: true: {plain_hb}"
    );

    // Settling via `sequence` with `handled: true` transitions `timer_fired` to `handled` cleanly.
    let settled_hb = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"sequence": hb_seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(settled_hb["acknowledged"], hb_seq, "{settled_hb}");
    assert!(settled_hb.get("reason").is_none(), "{settled_hb}");
    assert_eq!(
        f.store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .iter()
            .find(|e| e.sequence == hb_seq)
            .unwrap()
            .state,
        "handled"
    );
}
