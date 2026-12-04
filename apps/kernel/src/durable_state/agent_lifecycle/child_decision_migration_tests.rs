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
    // Simulate a database created before the rename migration ever ran.
    db.execute(
        "DELETE FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
        params![INBOX_RENAME_MIGRATION_OWNER, INBOX_RENAME_MIGRATION_KEY],
    )
    .unwrap();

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
    let marker: String = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
            params![INBOX_RENAME_MIGRATION_OWNER, INBOX_RENAME_MIGRATION_KEY],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marker, "complete");
}

/// Row 863: once the one-time inbox rename migration is recorded as complete, subsequent kernel
/// starts must skip scanning `agent_inbox` altogether.
#[test]
fn migration_marker_skips_inbox_scan_on_subsequent_starts() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(f.root.join("state.sqlite")).unwrap();
    let marker: String = db
        .query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
            params![INBOX_RENAME_MIGRATION_OWNER, INBOX_RENAME_MIGRATION_KEY],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marker, "complete");

    let legacy_child_decision = store_notice(
        &db,
        "child-decision-task-blocked-w-9-parent-0",
        notice("task-blocked-w-9", "Stop c's task"),
        "pending",
    );
    let mut legacy_cancelled = serde_json::to_value(super::occurrence(
        "room",
        "parent",
        "owner",
        "task-cancelled-after-marker",
        "task_cancelled",
        serde_json::json!({"cancelled_task_id": "w-9", "reason": "stopped"}),
    ))
    .unwrap();
    legacy_cancelled["kind"] = "task_cancelled".into();
    let cancel_seq: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0)+1 FROM agent_inbox",
            [],
            |r| r.get(0),
        )
        .unwrap();
    legacy_cancelled["sequence"] = cancel_seq.into();
    db.execute(
        "INSERT INTO agent_inbox(sequence,room_id,agent_id,source_id,occurrence_id,payload) VALUES(?1,'room','parent','owner','task-cancelled-after-marker',?2)",
        params![cancel_seq, legacy_cancelled.to_string()],
    )
    .unwrap();

    let before_decision = stored_row(&db, legacy_child_decision);
    let before_cancel = stored_row(&db, cancel_seq);

    DurableKernelStateStore::open(f.root.join("state.sqlite"))
        .expect("reopen succeeds while skipping completed migration");

    assert_eq!(
        stored_row(&db, legacy_child_decision),
        before_decision,
        "completed migration marker must skip scanning child_decision rows"
    );
    assert_eq!(
        stored_row(&db, cancel_seq),
        before_cancel,
        "completed migration marker must skip scanning task_cancelled rows"
    );
}
