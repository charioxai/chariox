use super::*;

/// Row 472: an ack through a sequence that acknowledges nothing says why and what to do next,
/// instead of returning two empty lists.
#[tokio::test]
async fn an_ack_through_that_acknowledges_nothing_says_why() {
    let f = fixture("ack-through-reason", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let ack = |through: u64| {
        call(
            &f,
            &token,
            "chariox.events.ack",
            &task,
            serde_json::json!({"through": through}),
        )
    };
    assert!(f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .is_empty());
    let empty = ack(1).await.unwrap().payload;
    assert_eq!(empty["acknowledged"], serde_json::json!([]), "{empty}");
    assert_eq!(empty["skipped"], serde_json::json!([]), "{empty}");
    let reason = empty["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("no event at or below 1") && reason.contains("chariox.events.inbox"),
        "{empty}"
    );

    let wake = f.arm(&task, "ack-through-source").unwrap();
    let sink = f.runtime.wake_sink(KIND);
    sink.occurred(f.occurrence(&wake.id, "first", None))
        .unwrap();
    let first = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[0].sequence;
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let acked = ack(first).await.unwrap().payload;
    assert_eq!(acked["acknowledged"], serde_json::json!([first]), "{acked}");
    assert!(acked.get("reason").is_none(), "{acked}");

    let again = ack(first).await.unwrap().payload;
    assert_eq!(again["acknowledged"], serde_json::json!([]), "{again}");
    let reason = again["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("1 event at or below") && reason.contains("already settled"),
        "{again}"
    );

    sink.occurred(f.occurrence(&wake.id, "second", None))
        .unwrap();
    let second = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap()[1].sequence;
    let skipped = ack(second).await.unwrap().payload;
    assert_eq!(skipped["acknowledged"], serde_json::json!([]), "{skipped}");
    assert_eq!(
        skipped["skipped"],
        serde_json::json!([{"sequence": second, "reason": "not_read"}]),
        "{skipped}"
    );
    let reason = skipped["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("skipped"), "{skipped}");
}

/// Row 780: acknowledging through or by sequence skips already-settled inbox history,
/// preserves exact settled counts and idempotence under concurrent ACKs, and indexes
/// unsettled inbox rows so `settled_waits::unread_outcome` never scans settled history.
#[tokio::test]
async fn row780_ack_through_and_sequence_skip_settled_history_and_preserve_counts() {
    use crate::durable_state::agent_lifecycle::INBOX_ROWS_READ;

    let f = fixture("row780-ack-indexed", true).await;
    let task = f.begin(&f.prompt_id);
    let token = runtime_token(&f).await;
    let wake = f.arm(&task, "row780-source").unwrap();
    let sink = f.runtime.wake_sink(KIND);

    const SETTLED_HISTORY: usize = 600;
    for i in 0..SETTLED_HISTORY {
        let occ = format!("settled-{i}");
        sink.occurred(f.occurrence(&wake.id, &occ, None)).unwrap();
    }
    let all = {
        let mut collected = Vec::new();
        let mut cursor = 0;
        loop {
            let page = f.store().agent_inbox(&f.room, &f.agent, cursor).unwrap();
            if page.is_empty() {
                break;
            }
            cursor = page.last().unwrap().sequence;
            collected.extend(page);
        }
        collected
    };
    assert_eq!(all.len(), SETTLED_HISTORY);
    let first_seq = all[0].sequence;
    let settled_last = all.last().unwrap().sequence;
    // Mix both plain-acknowledged (`handled: false`) and handled (`handled: true`) non-timer
    // history so range ACKs are proven to skip BOTH ordinary `acknowledged` and `handled` rows.
    for (idx, event) in all.iter().enumerate() {
        f.store()
            .agent_lifecycle(Operation::Ack {
                room: f.room.clone(),
                agent: f.agent.clone(),
                sequence: event.sequence,
                handled: idx % 2 == 1,
                now: 50_000,
                reader: None,
            })
            .unwrap();
    }

    // Also add one plain-acknowledged timer event: range ACK with `handled: true` must STILL
    // upgrade it via `agent_inbox_plain_acked_timers` while skipping all 300 ordinary
    // `acknowledged` non-timer rows and all 300 `handled` rows.
    let timer_res = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"duration_ms": 1_000, "label": "row780-plain-acked-timer"}),
    )
    .await
    .unwrap()
    .payload;
    let timer_wake_id = timer_res["wake_id"].as_str().unwrap().to_owned();
    f.store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::InboxEvent {
                sequence: 0,
                room_id: f.room.clone(),
                agent_id: f.agent.clone(),
                source_id: timer_wake_id.clone(),
                occurrence_id: format!("timer-fire-{timer_wake_id}"),
                kind: "source_completed".into(),
                state: "pending".into(),
                urgent: false,
                reply_requested: false,
                payload: serde_json::json!({
                    "kind": "timer",
                    "wake_id": timer_wake_id,
                    "task_id": task.task_id,
                }),
                prompt_id: None,
                target_prompt_id: None,
                provider_run_id: None,
                arrived_at_ms: None,
                attempted_at_ms: None,
                submit_epoch: None,
                resumed_at_ms: None,
            },
        ))
        .unwrap();
    let timer_seq = f
        .store()
        .agent_inbox(&f.room, &f.agent, settled_last)
        .unwrap()
        .last()
        .unwrap()
        .sequence;
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({"after": settled_last}),
    )
    .await
    .unwrap();
    call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"sequence": timer_seq, "handled": false}),
    )
    .await
    .unwrap();

    // Add one fresh open event and read it in the current turn.
    sink.occurred(f.occurrence(&wake.id, "fresh-open", None))
        .unwrap();
    let fresh = f.store().agent_inbox(&f.room, &f.agent, timer_seq).unwrap();
    assert_eq!(fresh.len(), 1);
    let fresh_seq = fresh[0].sequence;
    call(
        &f,
        &token,
        "chariox.events.inbox",
        &task,
        serde_json::json!({"after": timer_seq}),
    )
    .await
    .unwrap();

    // 1) `through` ack must read ONLY the 1 fresh open row + 1 plain-acked timer, never the 300
    //    ordinary `acknowledged` or 300 `handled` historical rows.
    INBOX_ROWS_READ.with(|n| n.set(0));
    let acked = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": fresh_seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    let through_rows_read = INBOX_ROWS_READ.with(|n| n.get());
    assert_eq!(
        acked["acknowledged"],
        serde_json::json!([timer_seq, fresh_seq]),
        "{acked}"
    );
    assert!(
        through_rows_read <= 4,
        "through ack scanned {through_rows_read} inbox rows across {SETTLED_HISTORY} settled/plain-acked events"
    );

    // 2) Repeated `through` ack on an all-settled inbox still reports exact count via O(log N)
    //    ordinals without scanning ANY inbox rows.
    INBOX_ROWS_READ.with(|n| n.set(0));
    let repeated = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"through": fresh_seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    let repeat_rows_read = INBOX_ROWS_READ.with(|n| n.get());
    assert_eq!(
        repeated["acknowledged"],
        serde_json::json!([]),
        "{repeated}"
    );
    let reason = repeated["reason"].as_str().unwrap_or_default();
    let expected_total = SETTLED_HISTORY + 2;
    assert!(
        reason.contains(&format!("{expected_total} events at or below {fresh_seq}"))
            && reason.contains("already settled"),
        "expected exact settled count in reason, got: {repeated}"
    );
    assert_eq!(
        repeat_rows_read, 0,
        "repeated through ack scanned {repeat_rows_read} inbox rows"
    );

    // 3) Single-sequence ack on an early settled event uses an O(1) lookup, not a 128-row page scan.
    INBOX_ROWS_READ.with(|n| n.set(0));
    let single = call(
        &f,
        &token,
        "chariox.events.ack",
        &task,
        serde_json::json!({"sequence": first_seq, "handled": true}),
    )
    .await
    .unwrap()
    .payload;
    let single_rows_read = INBOX_ROWS_READ.with(|n| n.get());
    assert_eq!(
        single["acknowledged"],
        serde_json::json!(first_seq),
        "{single}"
    );
    assert!(
        single_rows_read <= 2,
        "single-sequence ack read {single_rows_read} rows instead of an O(1) lookup"
    );

    // 4) Concurrent repeated ACKs settle with exact finite outcomes.
    let (r1, r2, r3, r4) = tokio::join!(
        call(
            &f,
            &token,
            "chariox.events.ack",
            &task,
            serde_json::json!({"sequence": first_seq, "handled": true}),
        ),
        call(
            &f,
            &token,
            "chariox.events.ack",
            &task,
            serde_json::json!({"sequence": fresh_seq, "handled": true}),
        ),
        call(
            &f,
            &token,
            "chariox.events.ack",
            &task,
            serde_json::json!({"through": fresh_seq, "handled": true}),
        ),
        call(
            &f,
            &token,
            "chariox.events.ack",
            &task,
            serde_json::json!({"through": settled_last, "handled": true}),
        ),
    );
    assert_eq!(
        r1.unwrap().payload["acknowledged"],
        serde_json::json!(first_seq)
    );
    assert_eq!(
        r2.unwrap().payload["acknowledged"],
        serde_json::json!(fresh_seq)
    );
    assert_eq!(r3.unwrap().payload["acknowledged"], serde_json::json!([]));
    assert_eq!(r4.unwrap().payload["acknowledged"], serde_json::json!([]));
}
