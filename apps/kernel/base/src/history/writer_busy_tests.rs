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
                "CREATE TABLE IF NOT EXISTS _row3170_lock_probe (id INTEGER PRIMARY KEY)",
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
    store.set_writer_hard_error_cooldown_for_test(Duration::from_millis(50));
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));
    let err = store
        .append_outcome(&make_notice_event(&store, "must-fail"))
        .expect_err("hard error must never return KeptPending");
    assert!(
        err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE)
            || err.to_string().contains("database or disk is full"),
        "unexpected error: {err}"
    );
    assert_eq!(store.writer_hard_error_notice_count_for_test(), 1);
    assert!(store.ensure_writable_for_admission().is_err());
    store.set_writer_hard_error_for_test(None);
    thread::sleep(Duration::from_millis(70));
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
fn hard_error_cooldown_emits_once_over_repeated_probes_and_recovers_without_restart() {
    let root = TestTempDir::new("history-writer-hard-error-cooldown");
    let store = reopened_store(&root);
    // Use a 40ms cooldown across 25 intervals to simulate 25x5s (~2 minutes) of disk full.
    store.set_writer_hard_error_cooldown_for_test(Duration::from_millis(40));
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));

    // First failure emits the hard-error notice once.
    let first = store
        .append_outcome(&make_notice_event(&store, "blocked-0"))
        .expect_err("first write must fail when disk is full");
    assert!(first.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
    assert_eq!(store.writer_hard_error_notice_count_for_test(), 1);

    // Within cooldown: refused immediately without touching writer.
    assert!(store.ensure_writable_for_admission().is_err());

    // Across 24 more cooldown windows (equivalent to 2 minutes at 5s cooldown),
    // every probe fails honestly AND the notice count remains 1 (not repeated every 5s).
    for idx in 1..=24 {
        thread::sleep(Duration::from_millis(45));
        store
            .ensure_writable_for_admission()
            .expect("cooldown elapsed allows one probe");
        let err = store
            .append_outcome(&make_notice_event(&store, &format!("blocked-{idx}")))
            .expect_err("write must still fail while disk is full");
        assert!(err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
        assert_eq!(
            store.writer_hard_error_notice_count_for_test(),
            1,
            "hard-error warning must not repeat on interval {idx}"
        );
    }

    // Disk becomes free without restarting the store: after one cooldown, writes succeed.
    store.set_writer_hard_error_for_test(None);
    thread::sleep(Duration::from_millis(45));
    store
        .ensure_writable_for_admission()
        .expect("writable again once disk is free");
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "accepted-after-free-1"))
            .unwrap(),
        HistoryWriteOutcome::Committed
    );
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "accepted-after-free-2"))
            .unwrap(),
        HistoryWriteOutcome::Committed
    );
    assert_eq!(
        stored_words(&store),
        ["accepted-after-free-1", "accepted-after-free-2"]
    );
}

#[test]
fn order_across_answer_renewed_transcript_settlement_and_next_prompt_survives_restart() {
    let root = TestTempDir::new("history-writer-order-across-kinds");
    let path = root.path().join("history.db");
    let store = OperationalHistoryStore::open(path.clone()).unwrap();
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));

    let (release, holder) = hold_write_lock(store.path());

    let p1 = HistoryEvent::transcript(
        store.reserve_sequence(),
        &SessionHistoryEntry::user_prompt("session-1", "att-1", "agent-1", "first prompt"),
        HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            prompt_id: Some("p-1".into()),
            ..Default::default()
        },
    );
    assert_eq!(
        store.append_outcome(&p1).unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    let mut answer = SessionHistoryEntry::provider_output(
        "session-1",
        "run-1",
        Some("agent-1"),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("answer-merge:1".into()),
        "initial answer",
    );
    let answer_ctx = HistoryEventTurnContext {
        session_id: Some("session-1".into()),
        agent_id: Some("agent-1".into()),
        prompt_id: Some("p-1".into()),
        ..Default::default()
    };
    let _ = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "answer-merge:1",
            &answer,
            answer_ctx.clone(),
            true,
        )
        .unwrap();

    // Renew the transcript entry in place via the same writer while still queued.
    answer.text = "renewed answer".into();
    let _ = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "answer-merge:1",
            &answer,
            answer_ctx,
            true,
        )
        .unwrap();

    // Settlement for p-1.
    store
        .append_prompt_settlement(
            false,
            "session-1",
            "agent-1",
            "p-1",
            Some("run-1"),
            10_000,
            "completed",
            None,
        )
        .unwrap();

    // Next prompt p-2.
    let p2 = HistoryEvent::transcript(
        store.reserve_sequence(),
        &SessionHistoryEntry::user_prompt("session-1", "att-1", "agent-1", "second prompt"),
        HistoryEventTurnContext {
            session_id: Some("session-1".into()),
            agent_id: Some("agent-1".into()),
            prompt_id: Some("p-2".into()),
            ..Default::default()
        },
    );
    assert_eq!(
        store.append_outcome(&p2).unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_for_shutdown().unwrap();
    drop(store);

    // Reopen fresh store (restart) and assert exact kind + content + sequence order.
    let reopened = OperationalHistoryStore::open(path).unwrap();
    let events = reopened
        .load_session_events("session-1", Some("agent-1"))
        .unwrap();
    let summary: Vec<(HistoryEventKind, Option<&str>)> = events
        .iter()
        .map(|e| {
            let label = e.content.as_deref().map(str::trim_end).or_else(|| {
                e.metadata
                    .get(PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                    .and_then(|value| value.as_str())
            });
            (e.kind, label)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (HistoryEventKind::UserPrompt, Some("first prompt")),
            (HistoryEventKind::ProviderOutput, Some("renewed answer")),
            (HistoryEventKind::ProviderStatus, Some("completed")),
            (HistoryEventKind::UserPrompt, Some("second prompt")),
        ]
    );
    for pair in events.windows(2) {
        assert!(
            pair[0].sequence < pair[1].sequence,
            "sequences must stay strictly monotonic across kinds after restart: {} vs {}",
            pair[0].sequence,
            pair[1].sequence
        );
    }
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
    let updated = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "voice-caption:1",
            &first_entry,
            ctx.clone(),
            true,
        )
        .unwrap()
        .expect("repeated busy upsert must return real event identity");
    assert_eq!(
        inserted.event_id, updated.event_id,
        "repeated busy upsert must preserve event_id instead of inventing a phantom identity"
    );
    assert_eq!(
        inserted.sequence, updated.sequence,
        "repeated busy upsert must preserve sequence"
    );
    store
        .enqueue_archive_events(&[inserted.clone(), updated.clone()])
        .unwrap();

    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(stored_words(&store), ["hello world"]);

    // Verify history_archive_outbox has exactly one row matching the real event_id.
    let conn = Connection::open(store.path()).unwrap();
    let outbox_ids: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT event_id FROM history_archive_outbox ORDER BY event_id ASC")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(
        outbox_ids,
        vec![inserted.event_id.clone()],
        "archive outbox must contain only the real event_id with no phantom duplicate"
    );

    // Also verify updating an already-committed merge-key row while busy preserves its real identity.
    let (release2, holder2) = hold_write_lock(store.path());
    first_entry.text = "hello world final".into();
    let updated_committed = store
        .upsert_transcript_by_merge_key(
            "session-1",
            Some("agent-1"),
            "voice-caption:1",
            &first_entry,
            ctx,
            true,
        )
        .unwrap()
        .expect("busy update of committed merge key returns existing event identity");
    assert_eq!(updated_committed.event_id, inserted.event_id);
    assert_eq!(updated_committed.sequence, inserted.sequence);
    store.enqueue_archive_events(&[updated_committed]).unwrap();
    release2.send(()).unwrap();
    holder2.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(stored_words(&store), ["hello world final"]);
    let outbox_ids_after: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT event_id FROM history_archive_outbox ORDER BY event_id ASC")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(outbox_ids_after, vec![inserted.event_id]);
}

#[test]
fn busy_kept_pending_survives_subsequent_hard_error_and_commits_on_recovery() {
    let root = TestTempDir::new("history-writer-kept-pending-hard-error");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));
    store.set_writer_hard_error_cooldown_for_test(Duration::from_millis(80));

    // 1. Hold write lock so an accepted record times out caller wait and becomes KeptPending.
    let (release, holder) = hold_write_lock(store.path());
    assert_eq!(
        store
            .append_outcome(&make_notice_event(&store, "accepted-before-disk-full"))
            .unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    // 2. While that accepted record is still pending (lock still held so the first
    // busy attempt cannot commit before the hard error is injected), disk fills up.
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));
    thread::sleep(Duration::from_millis(400));
    release.send(()).unwrap();
    holder.join().unwrap();
    thread::sleep(Duration::from_millis(200));

    // New writes are refused honestly, while the already-accepted record remains retained.
    let err = store
        .append_outcome(&make_notice_event(&store, "refused-during-disk-full"))
        .expect_err("new writes must be refused during hard error");
    assert!(err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
    assert_eq!(
        store.pending_write_counts().0,
        1,
        "already-accepted record must stay queued across hard errors instead of being discarded"
    );
    assert!(
        stored_words(&store).is_empty(),
        "record must still be pending in memory while disk is full"
    );

    // 3. Disk frees up without restart -> retained accepted record commits automatically.
    store.set_writer_hard_error_for_test(None);
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(store.pending_write_counts().0, 0);
    assert_eq!(stored_words(&store), ["accepted-before-disk-full"]);
}

#[test]
fn hard_error_classification_followed_by_caller_timeout_retains_accepted_record_atomically() {
    let root = TestTempDir::new("history-writer-hard-error-timeout-race");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(120));
    store.set_writer_hard_error_cooldown_for_test(Duration::from_millis(80));
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));

    // Synchronize so the writer classifies AttemptError::Hard BEFORE the caller times out,
    // then pauses right before response resolution until AFTER the caller returns KeptPending.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    store.stall_next_hard_error_resolution_for_test(entered_tx, release_rx);

    let store_for_caller = store.clone();
    let caller = thread::spawn(move || {
        store_for_caller.append_outcome(&make_notice_event(
            &store_for_caller,
            "accepted-at-hard-error-boundary",
        ))
    });

    // Wait until the writer has ALREADY classified AttemptError::Hard.
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("writer must reach hard-error resolution gate");

    // Caller times out BEFORE writer resolves the response slot -> caller accepts as KeptPending.
    let outcome = caller
        .join()
        .unwrap()
        .expect("caller timing out before resolution returns KeptPending");
    assert_eq!(outcome, HistoryWriteOutcome::KeptPending);

    // Release writer resolution: because timeout already won under the slot mutex,
    // try_fail_if_waiting returns false and the accepted record stays queued.
    release_tx.send(()).unwrap();
    thread::sleep(Duration::from_millis(120));
    assert_eq!(
        store.pending_write_counts().0,
        1,
        "accepted record must remain queued when caller timeout beats hard-error resolution"
    );
    assert!(
        store
            .append_outcome(&make_notice_event(&store, "new-write-still-refused"))
            .is_err(),
        "new writes are still refused while disk remains full"
    );

    // Once disk space clears, the retained record commits automatically with zero loss.
    store.set_writer_hard_error_for_test(None);
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    assert_eq!(store.pending_write_counts().0, 0);
    assert_eq!(stored_words(&store), ["accepted-at-hard-error-boundary"]);
}

#[test]
fn handoff_brief_and_compaction_boundary_do_not_stall_caller_when_file_is_busy() {
    let root = TestTempDir::new("history-writer-direct-sql-nonblocking");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));

    let (release, holder) = hold_write_lock(store.path());
    let started = Instant::now();
    store
        .save_agent_handoff_brief(
            "session-1",
            "agent-1",
            &handoff_brief::AgentHandoffBrief {
                brief: "context handoff summary".into(),
                covered_through_sequence: 42,
            },
        )
        .expect("save_agent_handoff_brief must keep pending without stalling");
    let rev1 = store
        .record_agent_compaction_boundary(
            "session-1",
            "agent-1",
            "codex",
            "gpt-5",
            "default",
            Some("native-1"),
        )
        .expect("record_agent_compaction_boundary must keep pending without stalling");
    let rev2 = store
        .record_agent_compaction_boundary(
            "session-1",
            "agent-1",
            "codex",
            "gpt-5",
            "default",
            Some("native-2"),
        )
        .expect("second compaction boundary must return strictly monotonic revision");
    assert!(
        rev2 > rev1,
        "back-to-back busy compaction revisions must stay monotonic: {rev1} vs {rev2}"
    );
    store
        .record_agent_compaction_reload("session-1", "agent-1", rev2, "skill-a", "digest-1")
        .expect("record_agent_compaction_reload must keep pending without stalling");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "direct-SQL writes stalled caller for {:?} while file was locked",
        started.elapsed()
    );

    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();

    let brief = store
        .load_agent_handoff_brief("session-1", "agent-1")
        .unwrap()
        .expect("handoff brief must commit once lock clears");
    assert_eq!(brief.brief, "context handoff summary");
    assert_eq!(brief.covered_through_sequence, 42);
    let boundary = store
        .load_agent_compaction_boundary(
            "session-1",
            "agent-1",
            "codex",
            "default",
            Some("native-2"),
        )
        .unwrap()
        .expect("compaction boundary must commit once lock clears");
    assert_eq!(boundary.revision, rev2);
    let reloads = store
        .agent_compaction_reloads("session-1", "agent-1", rev2)
        .unwrap();
    assert!(reloads.contains(&("skill-a".to_string(), "digest-1".to_string())));
}

#[test]
fn pending_append_merge_key_is_visible_to_upsert_replace_and_evicted_on_hard_error() {
    let root = TestTempDir::new("history-writer-append-merge-key");
    let store = reopened_store(&root);
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));
    let (release, holder) = hold_write_lock(store.path());

    let ctx = HistoryEventTurnContext {
        session_id: Some("session-mk".into()),
        agent_id: Some("agent-mk".into()),
        prompt_id: Some("prompt-mk".into()),
        ..Default::default()
    };
    let initial_entry = SessionHistoryEntry::provider_output(
        "session-mk",
        "run-mk",
        Some("agent-mk"),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("steering-prompt:p-mk".into()),
        "initial steering text",
    );
    let initial_event =
        HistoryEvent::transcript(store.reserve_sequence(), &initial_entry, ctx.clone());
    assert_eq!(
        store.append_outcome(&initial_event).unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    // 1. Upsert while the initial Append is still KeptPending must reuse the pending
    // Append's (event_id, sequence), not mint a phantom identity.
    let mut updated_entry = initial_entry.clone();
    updated_entry.text = "updated steering text".into();
    let upserted = store
        .upsert_transcript_by_merge_key(
            "session-mk",
            Some("agent-mk"),
            "steering-prompt:p-mk",
            &updated_entry,
            ctx.clone(),
            true,
        )
        .unwrap()
        .expect("upsert returns resolved event when kept pending");
    assert_eq!(
        upserted.event_id, initial_event.event_id,
        "upsert must reuse pending append's event_id"
    );
    assert_eq!(
        upserted.sequence, initial_event.sequence,
        "upsert must reuse pending append's sequence"
    );

    // 2. Replace while the initial Append is still KeptPending must also return the
    // resolved event instead of Ok(None).
    updated_entry.text = "replaced steering text".into();
    let replaced = store
        .replace_transcript_by_merge_key(
            "session-mk",
            Some("agent-mk"),
            "steering-prompt:p-mk",
            &updated_entry,
            ctx.clone(),
        )
        .unwrap()
        .expect("replace must return resolved event for pending append");
    assert_eq!(replaced.event_id, initial_event.event_id);
    assert_eq!(replaced.sequence, initial_event.sequence);

    release.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();

    let rows = store
        .load_session_events("session-mk", Some("agent-mk"))
        .expect("load session events");
    assert_eq!(rows.len(), 1, "must commit as one merged row, got {rows:?}");
    assert_eq!(rows[0].event_id, initial_event.event_id);
    assert_eq!(rows[0].content.as_deref(), Some("replaced steering text"));

    // 3. Hard-errored append removed from a mixed batch must be evicted from pending
    // merge-key tracking immediately even when an earlier KeptPending record stays queued.
    let store = std::sync::Arc::new(store);
    let (release2, holder2) = hold_write_lock(store.path());
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));
    let kept = make_notice_event(&store, "kept-ahead");
    assert_eq!(
        store.append_outcome(&kept).unwrap(),
        HistoryWriteOutcome::KeptPending
    );
    store.set_writer_caller_wait_for_test(Duration::from_secs(2));
    let mut bad_entry = initial_entry.clone();
    bad_entry.merge_key = Some("evict-me:1".into());
    bad_entry.text = "should fail".into();
    let bad_event = HistoryEvent::transcript(store.reserve_sequence(), &bad_entry, ctx.clone());
    let store_ref = std::sync::Arc::clone(&store);
    let bad_thread = thread::spawn(move || store_ref.append_outcome(&bad_event));
    // Wait until bad_event is queued behind kept-ahead.
    let wait_start = Instant::now();
    while store.pending_write_counts().0 < 2 && wait_start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(store.pending_write_counts().0, 2);
    // Inject hard error while the external lock is still held so `kept-ahead` cannot
    // commit before the hard error fires; on the next retry the writer pops both
    // `kept-ahead` (already timed out -> retained) and `bad_event` (still waiting -> failed).
    store.set_writer_hard_error_for_test(Some("simulated disk full".into()));
    let bad_res = bad_thread.join().unwrap();
    assert!(bad_res.is_err(), "hard error must reject waiting append");
    assert_eq!(
        store.pending_write_counts().0,
        1,
        "kept-ahead must remain queued while rejected bad_event is removed"
    );
    assert!(
        store
            .writer
            .pending_upsert_identity("session-mk", Some("agent-mk"), "evict-me:1", true)
            .is_none(),
        "rejected append must be evicted from pending merge-key tracking even while queue is non-empty"
    );
    store.set_writer_hard_error_for_test(None);
    release2.send(()).unwrap();
    holder2.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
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
