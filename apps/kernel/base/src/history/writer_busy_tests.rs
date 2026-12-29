// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The first write after a start waits for a busy file instead of failing at once.
use super::*;
use crate::test_support::TestTempDir;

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

/// Another connection writes for `BUSY`; returns once it has the write lock.
fn another_writer(store: &OperationalHistoryStore) -> JoinHandle<()> {
    let mut other = Connection::open(store.path()).unwrap();
    let (locked, has_lock) = mpsc::channel();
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
        thread::sleep(BUSY);
        transaction.commit().unwrap();
    });
    has_lock.recv().unwrap();
    writer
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
    let started = std::time::Instant::now();
    store.flush_public_history_appends_locked().unwrap();
    assert!(started.elapsed() < BUSY / 2, "{:?}", started.elapsed());
    other.join().unwrap();
}

fn another_writer_for(path: &Path, hold: Duration) -> JoinHandle<()> {
    let mut other = Connection::open(path).unwrap();
    let (locked, has_lock) = mpsc::channel();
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
        thread::sleep(hold);
        transaction.commit().unwrap();
    });
    has_lock.recv().unwrap();
    writer
}

fn stored_words(store: &OperationalHistoryStore) -> Vec<String> {
    let connection = Connection::open(store.path()).unwrap();
    let mut statement = connection
        .prepare("SELECT content FROM history_events ORDER BY rowid")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn busy_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY_SNAPSHOT),
        None,
    )
}

#[test]
fn a_file_busy_longer_than_one_wait_keeps_every_word_once_and_in_order() {
    let root = TestTempDir::new("history-writer-long");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_millis(6_500));
    let queued: Vec<_> = ["one", "two", "three"]
        .into_iter()
        .map(|words| {
            let event = HistoryEvent::operational(
                store.next_sequence.fetch_add(1, Ordering::Relaxed),
                HistoryEventKind::Notice,
                Some(HistoryEventRole::System),
                Some(words.to_string()),
                Default::default(),
                HistoryEventTurnContext::default(),
            );
            let record = OperationalHistoryWriteRecord {
                event_json: serde_json::to_string(&event).unwrap(),
                metadata_text: searchable_metadata(&event),
                merge_key: None,
                event,
            };
            store.enqueue_history_records(vec![record]).unwrap()
        })
        .collect();
    for response in queued {
        store
            .await_history_write(response)
            .expect("the writes are kept and tried again");
    }
    assert_eq!(stored_words(&store), ["one", "two", "three"]);
    other.join().unwrap();
}

#[test]
fn a_busy_file_is_tried_again_only_until_the_limit_or_the_close() {
    let limit = Duration::from_millis(200);
    let mut attempts = 0;
    let started = Instant::now();
    let given_up = retry_while_busy(limit, &AtomicBool::new(false), || {
        attempts += 1;
        Err(busy_error())
    });
    assert!(given_up.is_err() && attempts > 1, "{attempts} attempts");
    assert!(started.elapsed() >= limit);

    let mut attempts = 0;
    let closing = retry_while_busy(Duration::from_secs(60), &AtomicBool::new(true), || {
        attempts += 1;
        Err(busy_error())
    });
    assert!(closing.is_err());
    assert_eq!(attempts, 1, "a closing store does not try again");

    let mut attempts = 0;
    let other_error = retry_while_busy(limit, &AtomicBool::new(false), || {
        attempts += 1;
        Err(rusqlite::Error::InvalidQuery)
    });
    assert!(other_error.is_err());
    assert_eq!(attempts, 1, "only a busy file is worth another attempt");
}

#[test]
fn closing_the_store_does_not_wait_longer_than_one_attempt() {
    let root = TestTempDir::new("history-writer-close");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_secs(9));
    let event = HistoryEvent::operational(
        store.next_sequence.fetch_add(1, Ordering::Relaxed),
        HistoryEventKind::Notice,
        Some(HistoryEventRole::System),
        Some("too late".to_string()),
        Default::default(),
        HistoryEventTurnContext::default(),
    );
    let _response = store
        .enqueue_history_records(vec![OperationalHistoryWriteRecord {
            event_json: serde_json::to_string(&event).unwrap(),
            metadata_text: searchable_metadata(&event),
            merge_key: None,
            event,
        }])
        .unwrap();
    let started = Instant::now();
    drop(store);
    assert!(
        started.elapsed() < Duration::from_millis(7_500),
        "closing took {:?}",
        started.elapsed()
    );
    other.join().unwrap();
}

#[test]
fn public_history_rebuild_waits_for_another_writer_instead_of_failing_busy_at_once() {
    let root = TestTempDir::new("history-rebuild-busy");
    let store = reopened_store(&root);
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some("rebuild me".to_string()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-rebuild".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    store.begin_public_history_rebuild().unwrap();
    let other = another_writer(&store);
    store
        .advance_public_history_rebuild_locked(16)
        .expect("public history rebuild must acquire the write lock up front and wait");
    other.join().unwrap();
}
