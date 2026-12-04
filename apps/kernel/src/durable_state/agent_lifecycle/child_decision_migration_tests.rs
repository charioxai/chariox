//! Row 816 / review 1868: opening the store moves a parent's `child_decision` notice stored before
//! the work rename, and reads no other notice to find it.
use super::*;
use tests::Fixture;

/// Stores a holder's `child_decision` notice as a kernel writes it; returns its sequence.
fn store_notice(
    db: &rusqlite::Connection,
    occurrence: &str,
    payload: serde_json::Value,
    state: &str,
) -> i64 {
    let mut event = serde_json::to_value(super::occurrence(
        "room",
        "parent",
        "child",
        occurrence,
        "child_decision",
        payload,
    ))
    .unwrap();
    let sequence: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0)+1 FROM agent_inbox",
            [],
            |r| r.get(0),
        )
        .unwrap();
    event["sequence"] = sequence.into();
    event["state"] = state.into();
    event["urgent"] = true.into();
    db.execute(
        "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,'room','parent','child',?2,?3)",
        params![sequence, occurrence, event.to_string()],
    )
    .unwrap();
    sequence
}

fn stored_row(db: &rusqlite::Connection, sequence: i64) -> (String, String) {
    db.query_row(
        "SELECT occurrence_id,payload FROM agent_inbox WHERE sequence=?1",
        params![sequence],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn notice(id: &str, stop: &str) -> serde_json::Value {
    serde_json::json!({
        "interaction_id": id,
        "child_agent_id": "child",
        "child_alias": "c",
        "question": "c: Which branch should I use?",
        "choices": [{"id": "dismiss", "label": "Dismiss"}, {"id": "stop", "label": stop}],
        "text_allowed": true,
        "needs_answer": true,
    })
}

#[test]
fn opening_the_store_moves_only_the_notices_stored_under_the_old_key() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "DELETE FROM durable_state_metadata WHERE owner_id='agent_lifecycle' AND metadata_key='inbox_work_rename_1023'",
        [],
    )
    .unwrap();
    let legacy = store_notice(
        &db,
        "child-decision-task-blocked-w-1-parent-0",
        notice("task-blocked-w-1", "Stop c's task"),
        "pending",
    );
    let settled = store_notice(
        &db,
        "child-decision-work-blocked-w-0-parent-0",
        notice("work-blocked-w-0", "Cancel c's wait"),
        "handled",
    );
    let asked = store_notice(
        &db,
        "child-decision-question-q-parent-0",
        notice("question-q", "Stop c's task"),
        "pending",
    );
    // A current notice whose payload nests deeper than the event decoder accepts: the store
    // opens only if the migration never parses it.
    let mut deep = serde_json::json!("x");
    for _ in 0..200 {
        deep = serde_json::json!([deep]);
    }
    let mut unparsable = notice("work-blocked-w-2", "Cancel c's wait");
    unparsable["question"] = deep;
    let unread = store_notice(
        &db,
        "child-decision-work-blocked-w-2-parent-1",
        unparsable,
        "pending",
    );
    let before: Vec<_> = [settled, asked, unread]
        .into_iter()
        .map(|sequence| stored_row(&db, sequence))
        .collect();

    DurableKernelStateStore::open(f.root.join("state.sqlite"))
        .expect("the store opens without parsing current notices");

    let after: Vec<_> = [settled, asked, unread]
        .into_iter()
        .map(|sequence| stored_row(&db, sequence))
        .collect();
    assert_eq!(after, before, "no other notice is rewritten");
    let (occurrence, payload) = stored_row(&db, legacy);
    assert_eq!(occurrence, "child-decision-work-blocked-w-1-parent-0");
    let event: InboxEvent = serde_json::from_str(&payload).unwrap();
    assert_eq!(event.sequence, legacy as u64);
    assert_eq!(event.state, "pending");
    assert_eq!(event.occurrence_id, occurrence);
    assert_eq!(event.payload["interaction_id"], "work-blocked-w-1");
    assert_eq!(event.payload["choices"][1]["label"], "Cancel c's wait");
}

fn store_task_cancelled(db: &rusqlite::Connection, occurrence: &str, task_id: &str) -> i64 {
    let mut event = serde_json::to_value(super::occurrence(
        "room",
        "parent",
        "owner",
        occurrence,
        "task_cancelled",
        serde_json::json!({"cancelled_task_id": task_id, "reason": "stopped by the owner"}),
    ))
    .unwrap();
    let sequence: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0)+1 FROM agent_inbox",
            [],
            |r| r.get(0),
        )
        .unwrap();
    event["sequence"] = sequence.into();
    event["kind"] = "task_cancelled".into();
    db.execute(
        "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,'room','parent','owner',?2,?3)",
        params![sequence, occurrence, event.to_string()],
    )
    .unwrap();
    sequence
}

#[test]
fn a_second_store_open_skips_the_inbox_work_rename_migration() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    let legacy_decision = store_notice(
        &db,
        "child-decision-task-blocked-w-99-parent-0",
        notice("task-blocked-w-99", "Stop c's task"),
        "pending",
    );
    let legacy_cancel = store_task_cancelled(&db, "task-cancelled-99", "old-99");
    let decision_before = stored_row(&db, legacy_decision);
    let cancel_before = stored_row(&db, legacy_cancel);
    drop(db);

    DurableKernelStateStore::open(f.root.join("state.sqlite"))
        .expect("reopening an already-migrated store should succeed");

    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    assert_eq!(
        stored_row(&db, legacy_decision),
        decision_before,
        "second store open must skip scanning and rewriting legacy child_decision rows"
    );
    assert_eq!(
        stored_row(&db, legacy_cancel),
        cancel_before,
        "second store open must skip scanning and rewriting legacy task_cancelled rows"
    );
    let marker: Option<String> = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id='agent_lifecycle' AND metadata_key='inbox_work_rename_1023'",
            [],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(marker.as_deref(), Some("complete"));
}

#[test]
fn opening_an_unmigrated_store_rewrites_legacy_inbox_notices_across_batches() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    db.execute(
        "DELETE FROM durable_state_metadata WHERE owner_id='agent_lifecycle' AND metadata_key='inbox_work_rename_1023'",
        [],
    )
    .unwrap();

    let mut legacy_decisions = Vec::new();
    let mut legacy_cancels = Vec::new();
    let mut current_rows = Vec::new();
    for i in 0..260 {
        if i == 0 || i == 130 || i == 255 {
            let seq = store_task_cancelled(
                &db,
                &format!("task-cancelled-batch-{i}"),
                &format!("old-{i}"),
            );
            legacy_cancels.push((seq, format!("old-{i}")));
        } else if i == 1 || i == 131 || i == 256 {
            let seq = store_notice(
                &db,
                &format!("child-decision-task-blocked-w-{i}-parent-0"),
                notice(&format!("task-blocked-w-{i}"), "Stop c's task"),
                "pending",
            );
            legacy_decisions.push((seq, i));
        } else {
            let seq = store_notice(
                &db,
                &format!("child-decision-work-blocked-cur-{i}-parent-0"),
                notice(&format!("work-blocked-cur-{i}"), "Cancel c's wait"),
                "handled",
            );
            current_rows.push((seq, stored_row(&db, seq)));
        }
    }
    drop(db);

    DurableKernelStateStore::open(f.root.join("state.sqlite"))
        .expect("opening an unmigrated store across multiple batches should succeed");

    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    for (seq, before) in current_rows {
        assert_eq!(
            stored_row(&db, seq),
            before,
            "current row {seq} must not be modified"
        );
    }
    for (seq, task_id) in legacy_cancels {
        let (_, payload) = stored_row(&db, seq);
        let event: InboxEvent = serde_json::from_str(&payload).unwrap();
        assert_eq!(event.kind, "work_cancelled");
        assert_eq!(event.payload["cancelled_work_id"], task_id);
        assert!(event.payload.get("cancelled_task_id").is_none());
    }
    for (seq, i) in legacy_decisions {
        let (occurrence, payload) = stored_row(&db, seq);
        assert_eq!(
            occurrence,
            format!("child-decision-work-blocked-w-{i}-parent-0")
        );
        let event: InboxEvent = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            event.payload["interaction_id"],
            format!("work-blocked-w-{i}")
        );
        assert_eq!(event.payload["choices"][1]["label"], "Cancel c's wait");
    }
    let marker: Option<String> = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id='agent_lifecycle' AND metadata_key='inbox_work_rename_1023'",
            [],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(marker.as_deref(), Some("complete"));
}
