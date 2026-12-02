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
