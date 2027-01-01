// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Busy-lock durability, bounded memory retention, shutdown flush, and second-connection retries.
use super::*;
use crate::test_support::TestTempDir;
use std::sync::mpsc;
use std::time::Instant;

const BUSY: Duration = Duration::from_millis(400);

/// A file as a lending kernel left it (its insert triggers reach the text index), opened anew.
fn reopened_store(root: &TestTempDir) -> OperationalHistoryStore {
    let path = root.path().join("history.db");
    let before = OperationalHistoryStore::open(path.clone()).unwrap();
    before.load_leased_projection_delivery("nobody").unwrap();
    drop(before);
    OperationalHistoryStore::open(path).unwrap()
}

/// A store at the moment the kernel lends an agent for the first time.
fn first_lending_store(root: &TestTempDir) -> OperationalHistoryStore {
    let store = OperationalHistoryStore::open(root.path().join("history.db")).unwrap();
    store.load_leased_projection_delivery("nobody").unwrap();
    store
}

/// Another connection holds an IMMEDIATE write transaction until `release` is sent.
fn hold_write_lock(path: &Path) -> (mpsc::Sender<()>, thread::JoinHandle<()>) {
    let mut other = Connection::open(path).unwrap();
    let (locked, has_lock) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let writer = thread::spawn(move || {
        let transaction = other
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        transaction
            .execute(
                "UPDATE history_commit_counter SET value = value + 1 WHERE id = 1",
                [],
            )
            .unwrap();
        locked.send(()).unwrap();
        let _ = release_rx.recv();
        transaction.commit().unwrap();
    });
    has_lock.recv().unwrap();
    (release_tx, writer)
}

/// Another connection writes for `hold`; returns once it has the write lock.
fn another_writer_for(path: &Path, hold: Duration) -> thread::JoinHandle<()> {
    let (release, handle) = hold_write_lock(path);
    thread::spawn(move || {
        thread::sleep(hold);
        let _ = release.send(());
        handle.join().unwrap();
    })
}

fn another_writer(store: &OperationalHistoryStore) -> thread::JoinHandle<()> {
    another_writer_for(store.path(), BUSY)
}

fn cursor_batch() -> leased_projection::LeasedProjectionCursorBatch {
    leased_projection::LeasedProjectionCursorBatch {
        projection_id: "session:agent:run".to_string(),
        cursor: Default::default(),
        history_keys: vec![leased_projection::ProjectedHistoryKeys {
            event_id: "event".to_string(),
            stream_key: Some("stream".to_string()),
            snapshot_key: "snapshot".to_string(),
        }],
    }
}

fn stored_words(store: &OperationalHistoryStore) -> Vec<String> {
    let connection = Connection::open(store.path()).unwrap();
    let mut statement = connection
        .prepare("SELECT content FROM history_events ORDER BY sequence ASC")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn make_notice_event(store: &OperationalHistoryStore, text: &str) -> HistoryEvent {
    HistoryEvent::operational(
        store.reserve_sequence(),
        HistoryEventKind::Notice,
        Some(HistoryEventRole::System),
        Some(text.to_string()),
        Default::default(),
        HistoryEventTurnContext {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            ..Default::default()
        },
    )
}

#[test]
fn the_first_words_after_a_start_wait_for_another_writer() {
    let root = TestTempDir::new("history-first-words");
    let store = reopened_store(&root);
    let other = another_writer(&store);
    store
        .append_operational_event(
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some("last words".to_string()),
            Default::default(),
            HistoryEventTurnContext::default(),
        )
        .expect("the words wait for the other writer");
    other.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    let stored: String = Connection::open(store.path())
        .unwrap()
        .query_row("SELECT content FROM history_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored, "last words");
}

#[test]
fn the_first_projection_cursor_of_a_lender_waits_for_another_writer() {
    let root = TestTempDir::new("history-first-cursor");
    let store = first_lending_store(&root);
    let other = another_writer(&store);
    let batch = cursor_batch();
    store
        .commit_leased_projection_cursor(
            &batch.projection_id,
            &batch.cursor,
            &[],
            &batch.history_keys,
            &[],
        )
        .expect("the cursor waits for the other writer");
    other.join().unwrap();
}

#[test]
fn the_first_projection_recovery_of_a_lender_waits_for_another_writer() {
    let root = TestTempDir::new("history-first-recovery");
    let store = first_lending_store(&root);
    let other = another_writer(&store);
    store
        .commit_leased_projection_recovery("leased", "{}", &[cursor_batch()])
        .expect("the recovery waits for the other writer");
    other.join().unwrap();
}

#[test]
fn a_flush_does_not_wait_for_another_writer() {
    let root = TestTempDir::new("history-flush");
    let store = reopened_store(&root);
    let other = another_writer(&store);
    let started = Instant::now();
    store.flush_public_history_appends_locked().unwrap();
    assert!(started.elapsed() < BUSY / 2, "{:?}", started.elapsed());
    other.join().unwrap();
}

#[test]
fn a_file_busy_longer_than_ten_seconds_keeps_every_word_once_in_order_and_returns_kept_pending() {
    let root = TestTempDir::new("history-writer-over-10s");
    let store = reopened_store(&root);
    let (release, holder) = hold_write_lock(store.path());

    // Caller waits briefly (~1.5 s), gets KeptPending (not error, not silent drop), and moves on.
    let started = Instant::now();
    let e1 = make_notice_event(&store, "one");
    let outcome1 = store.append_outcome(&e1).expect("kept pending while busy");
    let first_wait = started.elapsed();
    assert_eq!(outcome1, HistoryWriteOutcome::KeptPending);
    assert!(
        first_wait >= Duration::from_millis(1_200) && first_wait < Duration::from_secs(4),
        "first caller should wait ~1.5s then return KeptPending, waited {first_wait:?}"
    );

    // Subsequent writes while already backlogged return KeptPending quickly without stalling.
    let t2 = Instant::now();
    let e2 = make_notice_event(&store, "two");
    let e3 = make_notice_event(&store, "three");
    assert_eq!(
        store.append_outcome(&e2).unwrap(),
        HistoryWriteOutcome::KeptPending
    );
    assert_eq!(
        store.append_outcome(&e3).unwrap(),
        HistoryWriteOutcome::KeptPending
    );
    assert!(
        t2.elapsed() < Duration::from_secs(1),
        "backlogged writes must not stall each caller for 1.5s, took {:?}",
        t2.elapsed()
    );
    assert_eq!(store.pending_write_counts().0, 3);

    // Hold well past the old 10 s retry limit (12.5 s total) to prove nothing is dropped.
    thread::sleep(Duration::from_secs(11));
    assert_eq!(
        store.pending_write_counts().0,
        3,
        "all 3 records must still be retained in memory after >12s of SQLITE_BUSY"
    );

    // Release the external writer and flush: every word lands once and in exact sequence order.
    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(store.pending_write_counts(), (0, 0));
    assert_eq!(stored_words(&store), ["one", "two", "three"]);
}

#[test]
fn memory_limit_refuses_new_writes_with_plain_sentence_and_recovers_after_drain() {
    let root = TestTempDir::new("history-writer-memory-limit");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(100));
    store.set_writer_limits_for_test(2, OPERATIONAL_HISTORY_PENDING_BYTES_LIMIT);

    let (release, holder) = hold_write_lock(store.path());
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "first"))
            .unwrap(),
        HistoryWriteOutcome::KeptPending
    );
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "second"))
            .unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    // Third write hits the memory cap: refused immediately with plain user-facing sentence.
    let err = store
        .append_outcome(&make_notice_event(&store, "third-refused"))
        .expect_err("write over memory limit must be refused");
    assert!(
        err.to_string().contains(HISTORY_QUEUE_FULL_MESSAGE),
        "expected plain queue-full sentence, got: {err}"
    );
    let admit_err = store
        .ensure_writable_for_admission()
        .expect_err("admission pre-check must refuse when queue is full");
    assert!(admit_err.to_string().contains(HISTORY_QUEUE_FULL_MESSAGE));

    // Once the lock clears and the queue drains, new writes are accepted again.
    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    store.ensure_writable_for_admission().unwrap();
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "fourth-after-drain"))
            .unwrap(),
        HistoryWriteOutcome::Committed
    );
    assert_eq!(
        stored_words(&store),
        ["first", "second", "fourth-after-drain"]
    );
}

#[test]
fn hard_error_refuses_writes_immediately_instead_of_keeping_pending() {
    let root = TestTempDir::new("history-writer-hard-error");
    let store = reopened_store(&root);
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));
    let err = store
        .append_outcome(&make_notice_event(&store, "must-fail"))
        .expect_err("hard error must never return KeptPending");
    assert!(
        err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE)
            || err.to_string().contains("database or disk is full"),
        "unexpected error: {err}"
    );
    assert!(store.ensure_writable_for_admission().is_err());
    store.set_writer_hard_error_for_test(None);
    store.ensure_writable_for_admission().unwrap();
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "after-recovery"))
            .unwrap(),
        HistoryWriteOutcome::Committed
    );
    assert_eq!(stored_words(&store), ["after-recovery"]);
}

#[test]
fn shutdown_flush_drains_held_writes_or_reports_unwritten_count() {
    let root = TestTempDir::new("history-writer-shutdown-flush");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(100));
    store.set_writer_shutdown_flush_timeout_for_test(Duration::from_millis(400));

    // Case A: lock outlives shutdown timeout -> flush_for_shutdown fails clearly with count.
    let (release, holder) = hold_write_lock(store.path());
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "held-1"))
            .unwrap(),
        HistoryWriteOutcome::KeptPending
    );
    let err = store
        .flush_for_shutdown()
        .expect_err("shutdown flush must fail when lock never clears");
    assert!(
        err.to_string().contains("1 unwritten record"),
        "expected unwritten count, got: {err}"
    );

    // Case B: lock releases during shutdown window -> flush_for_shutdown commits cleanly.
    store.set_writer_shutdown_flush_timeout_for_test(Duration::from_secs(5));
    let release_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        let _ = release.send(());
        holder.join().unwrap();
    });
    store
        .flush_for_shutdown()
        .expect("shutdown flush must commit once lock clears");
    release_thread.join().unwrap();
    assert_eq!(stored_words(&store), ["held-1"]);
}

#[test]
fn upsert_and_archive_writes_share_ordered_writer_when_file_is_busy() {
    let root = TestTempDir::new("history-writer-upsert-order");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(100));
    let (release, holder) = hold_write_lock(store.path());

    let mut first_entry = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("voice-caption:1".into()),
        "hello",
    );
    let ctx = HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        prompt_id: Some("p-1".into()),
        ..Default::default()
    };
    let inserted = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "voice-caption:1",
            &first_entry,
            ctx.clone(),
            true,
        )
        .unwrap()
        .expect("upsert returns event even when kept pending");
    first_entry.text = "hello world".into();
    let _updated = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "voice-caption:1",
            &first_entry,
            ctx,
            true,
        )
        .unwrap();
    store.enqueue_archive_events(&[inserted]).unwrap();

    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(stored_words(&store), ["hello world"]);
}

#[test]
fn closing_the_store_does_not_wait_longer_than_one_attempt() {
    let root = TestTempDir::new("history-writer-close");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_secs(4));
    let event = make_notice_event(&store, "too late");
    let record = OperationalHistoryWriteRecord::from_event(&event).unwrap();
    let _response = store.enqueue_history_records(vec![record]).unwrap();
    let started = Instant::now();
    drop(store);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "closing took {:?}",
        started.elapsed()
    );
    other.join().unwrap();
}
