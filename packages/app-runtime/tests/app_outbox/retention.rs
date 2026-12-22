use super::*;
use chariox_app_runtime::app_outbox::occurrence_id;

fn at(key: &str, now: u64) -> Occurrence {
    let mut value = occurrence(key, "value");
    value.occurred_at_ms = now;
    value.occurrence_id = occurrence_id(key, now).unwrap();
    value
}

#[test]
fn immutable_id_time_and_canonical_encoding_are_enforced() {
    assert_eq!(
        occurrence_id("source/é😀", 1000).unwrap(),
        "evt1.1000.21d560d98416f29e501984812520f520d02ac1907e3455d85bf17e219a8cd0cf"
    );
    assert_eq!(
        occurrence_id("a\"\n\\b", 0).unwrap(),
        "evt1.0.65a334110b948868e0415f900bc8df7682229878dcbabf555017ca49e1b8f4df"
    );
    let value = at("service:event/\"😀\"", 100);
    AppOutbox::validate_occurrences(std::slice::from_ref(&value)).unwrap();
    assert_eq!(occurrence_id("source", 0).unwrap().len(), 71);
    assert!(occurrence_id("", 1).is_err());
    assert!(occurrence_id(&"é".repeat(2049), 1).is_err());
    assert!(occurrence_id("source", MAX_SAFE_TIMESTAMP + 1).is_err());
    for bad in [
        value.occurrence_id.replacen(".100.", ".0100.", 1),
        value.occurrence_id.to_uppercase(),
        format!("{}.extra", value.occurrence_id),
        "old-arbitrary-id".into(),
    ] {
        let mut changed = value.clone();
        changed.occurrence_id = bad;
        assert!(matches!(
            AppOutbox::validate_occurrences(&[changed]),
            Err(OutboxError::Invalid)
        ));
    }
    let mut changed = value;
    changed.occurred_at_ms += 1;
    assert!(matches!(
        AppOutbox::validate_occurrences(&[changed]),
        Err(OutboxError::Invalid)
    ));
}

#[test]
fn retained_duplicate_precedes_floor_but_pruned_id_can_never_be_new() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let original = at("late-source", 100);
    let accepted_at = MAX_OCCURRENCE_AGE_MS + 100;
    let mut tx = db.transaction().unwrap();
    let receipt = AppOutbox::apply_in(
        &mut tx,
        &authority,
        std::slice::from_ref(&original),
        accepted_at,
    )
    .unwrap()
    .remove(0);
    let failed = AppOutbox::settle_in(
        &tx,
        &catalog,
        "owner",
        &receipt.receipt_id,
        1,
        ReceiptState::Failed,
        accepted_at,
    )
    .unwrap();
    let maintenance =
        AppOutbox::maintain_in(&mut tx, "owner", "installed", accepted_at + 1).unwrap();
    assert_eq!(maintenance.minimum_occurred_at_ms, 101);
    assert_eq!(maintenance.pruned, 0);
    assert_eq!(
        AppOutbox::apply_in(
            &mut tx,
            &authority,
            std::slice::from_ref(&original),
            accepted_at + 1
        )
        .unwrap(),
        vec![failed]
    );
    let mut changed = original.clone();
    changed.payload = json!({"text":"changed"});
    assert!(matches!(
        AppOutbox::apply_in(&mut tx, &authority, &[changed], accepted_at + 1),
        Err(OutboxError::Conflict)
    ));
    tx.commit().unwrap();
    drop(db);
    let mut db = directory.open();
    let mut tx = db.transaction().unwrap();
    let maintenance = AppOutbox::maintain_in(
        &mut tx,
        "owner",
        "installed",
        accepted_at + MAX_OCCURRENCE_AGE_MS,
    )
    .unwrap();
    assert_eq!(maintenance.pruned, 1);
    tx.commit().unwrap();
    let mut tx = db.transaction().unwrap();
    assert!(matches!(
        AppOutbox::apply_in(
            &mut tx,
            &authority,
            &[original],
            accepted_at + MAX_OCCURRENCE_AGE_MS
        ),
        Err(OutboxError::TooOld)
    ));
}

#[test]
fn monotonic_floor_survives_reopen_and_clock_rollback_without_cross_owner_access() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let mut tx = db.transaction().unwrap();
    AppOutbox::maintain_in(&mut tx, "owner", "installed", MAX_OCCURRENCE_AGE_MS + 500).unwrap();
    tx.commit().unwrap();
    drop(db);
    let mut db = directory.open();
    let mut tx = db.transaction().unwrap();
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", 400)
            .unwrap()
            .minimum_occurred_at_ms,
        500
    );
    assert!(matches!(
        AppOutbox::apply_in(&mut tx, &authority, &[at("fresh-clock", 400)], 400),
        Err(OutboxError::TooOld)
    ));
    assert!(matches!(
        AppOutbox::maintain_in(
            &mut tx,
            "another-owner",
            "installed",
            MAX_OCCURRENCE_AGE_MS + 999
        ),
        Err(OutboxError::NotFound)
    ));
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", 500)
            .unwrap()
            .minimum_occurred_at_ms,
        500
    );
    AppOutbox::apply_in(&mut tx, &authority, &[at("at-floor", 500)], 500).unwrap();
}

#[test]
fn housekeeping_is_atomic_bounded_and_keeps_queued_and_recent_terminal_receipts() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let seed = accept(&mut db, &authority, "seed");
    let queued = accept(&mut db, &authority, "queued");
    let tx = db.transaction().unwrap();
    let queued =
        AppOutbox::mark_queued_in(&tx, &authority, &queued.receipt_id, 1, "queue-item", 101)
            .unwrap();
    assert_eq!(queued.queued_session_id.as_deref(), Some("session"));
    AppOutbox::settle_in(
        &tx,
        &catalog,
        "owner",
        &seed.receipt_id,
        1,
        ReceiptState::Failed,
        101,
    )
    .unwrap();
    tx.commit().unwrap();
    db.execute("WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<256)
       INSERT INTO app_outbox(owner_id,installation_id,receipt_id,automation_id,event_version,occurrence_id,event_name,schema_digest,content_digest,automation_revision,accepted_generation,payload_json,invocation_json,accepted_at_ms,expires_at_ms,state,revision,attempts,next_attempt_at_ms,occurred_at_ms,schedule_revision)
       SELECT owner_id,installation_id,'retention-'||i,automation_id,event_version,'legacy-'||i,event_name,schema_digest,content_digest,automation_revision,accepted_generation,NULL,NULL,accepted_at_ms,expires_at_ms,'failed',1,0,next_attempt_at_ms,occurred_at_ms,schedule_revision FROM app_outbox,n WHERE receipt_id=?1",[&seed.receipt_id]).unwrap();
    let now = MAX_OCCURRENCE_AGE_MS + 102;
    let mut tx = db.transaction().unwrap();
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", now)
            .unwrap()
            .pruned,
        256
    );
    drop(tx); // neither deletions nor replay floor can escape a failed outer writer transaction
    let mut tx = db.transaction().unwrap();
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", now)
            .unwrap()
            .pruned,
        256
    );
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", now)
            .unwrap()
            .pruned,
        1
    );
    assert_eq!(
        AppOutbox::status_in(&tx, &catalog, "owner", &queued.receipt_id).unwrap(),
        queued
    );
    AppOutbox::apply_in(&mut tx, &authority, &[at("next", now)], now).unwrap();
    tx.commit().unwrap();
}

#[test]
fn unsupported_pending_and_expiry_cannot_starve_live_contracts() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let old = accept(&mut db, &authority, "legacy");
    let current = accept(&mut db, &authority, "live");
    db.execute(
        "UPDATE app_outbox SET occurrence_id='protocol291-id' WHERE receipt_id=?1",
        [&old.receipt_id],
    )
    .unwrap();
    let mut tx = db.transaction().unwrap();
    let result = AppOutbox::maintain_in(&mut tx, "owner", "installed", 101).unwrap();
    assert_eq!(result.failed, 1);
    assert_eq!(result.expired, 0);
    let old = AppOutbox::status_in(&tx, &catalog, "owner", &old.receipt_id).unwrap();
    assert_eq!(old.state, ReceiptState::Failed);
    assert!(old.payload.is_none());
    assert_eq!(old.occurrence_id, "protocol291-id");
    assert_eq!(
        AppOutbox::pending_in(&tx, &catalog, "owner", 101, 16).unwrap(),
        vec![current.clone()]
    );
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", current.expires_at_ms)
            .unwrap()
            .expired,
        1
    );
}

#[test]
fn final_failed_queue_attempt_is_counted_without_reactivating_receipt() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let mut receipt = accept(&mut db, &authority, "eight-failures");
    let tx = db.transaction().unwrap();
    for attempt in 0..7 {
        receipt = AppOutbox::mark_retryable_in(
            &tx,
            &authority,
            &receipt.receipt_id,
            receipt.revision,
            102 + attempt,
            101 + attempt,
        )
        .unwrap();
    }
    let failed = AppOutbox::mark_failed_attempt_in(
        &tx,
        &authority,
        &receipt.receipt_id,
        receipt.revision,
        108,
    )
    .unwrap();
    assert_eq!(failed.state, ReceiptState::Failed);
    assert_eq!(failed.attempts, 8);
    assert!(AppOutbox::mark_failed_attempt_in(
        &tx,
        &authority,
        &receipt.receipt_id,
        failed.revision,
        109
    )
    .is_err());
}

/// Copies `source` into `copies` compact bodiless receipts in `state`, each with
/// its own identity, occurring at `occurred_at`.
fn seed_receipts(db: &Connection, source: &str, copies: usize, state: &str, occurred_at: u64) {
    db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
        INSERT INTO app_outbox(owner_id,installation_id,receipt_id,automation_id,event_version,occurrence_id,event_name,schema_digest,content_digest,automation_revision,accepted_generation,payload_json,accepted_at_ms,expires_at_ms,state,revision,attempts,next_attempt_at_ms,occurred_at_ms,schedule_revision)
        SELECT owner_id,installation_id,'seeded-'||i,automation_id,event_version,'seeded-'||i,event_name,schema_digest,content_digest,automation_revision,accepted_generation,NULL,accepted_at_ms,expires_at_ms,?3,1,0,next_attempt_at_ms,?4,schedule_revision FROM app_outbox,n WHERE receipt_id=?2",
        params![copies as i64, source, state, occurred_at as i64]).unwrap();
}

fn receipts(db: &Connection) -> usize {
    db.query_row("SELECT count(*) FROM app_outbox", [], |row| {
        row.get::<_, i64>(0)
    })
    .unwrap() as usize
}

#[test]
fn a_ceiling_of_settled_receipts_releases_the_oldest_and_its_replay_stays_too_old() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let first = at("first", 100);
    let mut tx = db.transaction().unwrap();
    let receipt = AppOutbox::apply_in(&mut tx, &authority, std::slice::from_ref(&first), 1000)
        .unwrap()
        .remove(0);
    AppOutbox::settle_in(
        &tx,
        &catalog,
        "owner",
        &receipt.receipt_id,
        1,
        ReceiptState::Failed,
        1000,
    )
    .unwrap();
    tx.commit().unwrap();
    seed_receipts(&db, &receipt.receipt_id, MAX_RECEIPTS - 1, "delivered", 200);
    assert_eq!(receipts(&db), MAX_RECEIPTS);

    let mut tx = db.transaction().unwrap();
    let next = AppOutbox::apply_in(&mut tx, &authority, &[at("next", 300)], 1000)
        .unwrap()
        .remove(0);
    assert_eq!(next.state, ReceiptState::Accepted);
    assert_eq!(
        AppOutbox::apply_in(&mut tx, &authority, &[at("next", 300)], 1000).unwrap(),
        vec![next]
    );
    tx.commit().unwrap();
    assert_eq!(receipts(&db), MAX_RECEIPTS);
    let first_kept: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM app_outbox WHERE receipt_id=?1)",
            [&receipt.receipt_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!first_kept, "the oldest settled receipt makes room");

    drop(db);
    let mut db = directory.open();
    let mut tx = db.transaction().unwrap();
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", 1000)
            .unwrap()
            .minimum_occurred_at_ms,
        101
    );
    assert!(matches!(
        AppOutbox::apply_in(&mut tx, &authority, &[first], 1000),
        Err(OutboxError::TooOld)
    ));
}

#[test]
fn a_ceiling_held_by_receipts_in_flight_still_refuses_new_events() {
    let directory = Database::new();
    let mut db = directory.open();
    let (_, _, catalog) = setup(&mut db);
    let authority = automation(&mut db, &catalog);
    let mut tx = db.transaction().unwrap();
    let waiting = AppOutbox::apply_in(&mut tx, &authority, &[at("waiting", 100)], 1000)
        .unwrap()
        .remove(0);
    tx.commit().unwrap();
    seed_receipts(&db, &waiting.receipt_id, MAX_RECEIPTS - 1, "queued", 100);

    let mut tx = db.transaction().unwrap();
    assert!(matches!(
        AppOutbox::apply_in(&mut tx, &authority, &[at("next", 300)], 1000),
        Err(OutboxError::Limit)
    ));
    assert_eq!(
        AppOutbox::maintain_in(&mut tx, "owner", "installed", 1000)
            .unwrap()
            .minimum_occurred_at_ms,
        0
    );
    drop(tx);
    assert_eq!(receipts(&db), MAX_RECEIPTS);
}
