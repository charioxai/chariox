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

fn wait_until_drained(store: &OperationalHistoryStore, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while store.has_pending_events() && Instant::now() < deadline {
        if store.trigger_pending_drain_for_test() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !store.has_pending_events(),
        "pending spool should have drained within {timeout:?}"
    );
}

#[test]
fn a_file_busy_longer_than_one_wait_keeps_every_word_once_and_in_order() {
    let root = TestTempDir::new("history-writer-long");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_millis(2_500));
    let queued: Vec<_> = ["one", "two", "three"]
        .into_iter()
        .map(|words| {
            let event = HistoryEvent::operational(
                store.next_sequence.fetch_add(1, Ordering::Relaxed),
                HistoryEventKind::Notice,
                Some(HistoryEventRole::System),
                Some(words.to_string()),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-long".to_string()),
                    ..Default::default()
                },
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
            .expect("the writes are spooled while busy");
    }
    let while_locked: Vec<String> = store
        .load_session_events("room-long", None)
        .unwrap()
        .into_iter()
        .filter_map(|e| e.content)
        .collect();
    assert_eq!(while_locked, ["one", "two", "three"]);
    other.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(5));
    assert_eq!(stored_words(&store), ["one", "two", "three"]);
    assert!(
        !pending_spool::pending_spool_path(store.path()).exists(),
        "spool file must be removed once drained"
    );
}

#[test]
fn closing_the_store_does_not_wait_longer_than_one_attempt() {
    let root = TestTempDir::new("history-writer-close");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_secs(4));
    let event = HistoryEvent::operational(
        store.next_sequence.fetch_add(1, Ordering::Relaxed),
        HistoryEventKind::Notice,
        Some(HistoryEventRole::System),
        Some("kept across close".to_string()),
        Default::default(),
        HistoryEventTurnContext {
            session_id: Some("room-close".to_string()),
            ..Default::default()
        },
    );
    let response = store
        .enqueue_history_records(vec![OperationalHistoryWriteRecord {
            event_json: serde_json::to_string(&event).unwrap(),
            metadata_text: searchable_metadata(&event),
            merge_key: None,
            event,
        }])
        .unwrap();
    store
        .await_history_write(response)
        .expect("write should spool after direct-write wait");
    let started = Instant::now();
    drop(store);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "closing while locked took {:?}",
        started.elapsed()
    );
    other.join().unwrap();
    let reopened = OperationalHistoryStore::open(root.path().join("history.db")).unwrap();
    wait_until_drained(&reopened, Duration::from_secs(5));
    assert_eq!(stored_words(&reopened), ["kept across close"]);
}

#[test]
fn row3170_deleted_room_while_rows_wait_in_spool_never_resurrects_on_drain() {
    let root = TestTempDir::new("row3170-delete-pending");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_secs(3));
    for (room, agent, text) in [
        ("room-delete", "agent-delete", "doomed-secret-word"),
        ("room-keep", "agent-keep", "kept-room-word"),
    ] {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(text.to_string()),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some(room.to_string()),
                    agent_id: Some(agent.to_string()),
                    ..Default::default()
                },
            )
            .expect("spool write while locked");
    }
    assert!(store.has_pending_events());
    assert!(store.has_waiting_appends());
    store.mark_session_purging("room-delete", &["agent-delete".to_string()]);
    assert!(
        store
            .load_session_events("room-delete", None)
            .unwrap()
            .is_empty(),
        "deleted Room must vanish immediately from readers while locked"
    );
    other.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(5));
    assert_eq!(stored_words(&store), ["kept-room-word"]);

    // Also prove startup recovery honors initial_purging before draining `<db>-pending`.
    let orphan_event = HistoryEvent::operational(
        99,
        HistoryEventKind::UserPrompt,
        Some(HistoryEventRole::User),
        Some("crash-before-purge-word".to_string()),
        Default::default(),
        HistoryEventTurnContext {
            session_id: Some("room-crash-deleted".to_string()),
            agent_id: Some("agent-crash-deleted".to_string()),
            ..Default::default()
        },
    );
    let spool_path = pending_spool::pending_spool_path(store.path());
    fs::write(
        &spool_path,
        format!("{}\n", serde_json::to_string(&orphan_event).unwrap()),
    )
    .unwrap();
    let db_path = store.path().to_path_buf();
    drop(store);
    let reopened = OperationalHistoryStore::open_with_read_delay_and_purging(
        db_path,
        0,
        &[(
            "room-crash-deleted".to_string(),
            vec!["agent-crash-deleted".to_string()],
        )],
    )
    .unwrap();
    wait_until_drained(&reopened, Duration::from_secs(5));
    assert_eq!(stored_words(&reopened), ["kept-room-word"]);
}

#[test]
fn row3170_pending_spool_drops_truncated_tail_and_quarantines_corrupt_mid_line() {
    let root = TestTempDir::new("row3170-spool-corrupt");
    let db_path = root.path().join("history.db");
    let store = OperationalHistoryStore::open(db_path.clone()).unwrap();
    drop(store);

    let make_event = |seq: u64, text: &str| {
        HistoryEvent::operational(
            seq,
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some(text.to_string()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-recover".to_string()),
                ..Default::default()
            },
        )
    };
    let e1 = serde_json::to_string(&make_event(1, "first-valid")).unwrap();
    let e3 = serde_json::to_string(&make_event(3, "third-valid")).unwrap();
    let spool_path = pending_spool::pending_spool_path(&db_path);
    let raw = format!("{e1}\n{{corrupt-middle-line\n{e3}\n{{\"event_id\":\"truncated-tail\"");
    fs::write(&spool_path, raw).unwrap();

    let reopened = OperationalHistoryStore::open(db_path.clone()).unwrap();
    wait_until_drained(&reopened, Duration::from_secs(5));
    assert_eq!(stored_words(&reopened), ["first-valid", "third-valid"]);

    let corrupt_files: Vec<_> = fs::read_dir(root.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains(pending_spool::PENDING_SPOOL_CORRUPT_PREFIX)
        })
        .collect();
    assert_eq!(
        corrupt_files.len(),
        1,
        "corrupt mid-file line must be kept aside in one quarantine file"
    );
    let saved = fs::read_to_string(corrupt_files[0].path()).unwrap();
    assert_eq!(saved, "{corrupt-middle-line\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(corrupt_files[0].path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[cfg(unix)]
#[test]
fn row3170_pending_spool_uses_same_folder_and_0600_mode() {
    use std::os::unix::fs::PermissionsExt;
    let root = TestTempDir::new("row3170-spool-mode");
    let store = reopened_store(&root);
    let other = another_writer_for(store.path(), Duration::from_secs(3));
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some("private-spooled".to_string()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-mode".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let spool_path = pending_spool::pending_spool_path(store.path());
    assert_eq!(spool_path.parent(), store.path().parent());
    assert!(spool_path.exists());
    let mode = fs::metadata(&spool_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    other.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn row3170_sigkill_while_locked_replays_spooled_events_without_loss_or_duplicates() {
    let root = TestTempDir::new("row3170-sigkill");
    let db_path = root.path().join("history.db");
    let opened_flag = root.path().join("child.opened");
    let go_flag = root.path().join("child.go");
    let ready_flag = root.path().join("child.ready");
    let init = OperationalHistoryStore::open(db_path.clone()).unwrap();
    drop(init);

    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .arg("--exact")
        .arg("history::writer_busy_tests::row3170_sigkill_child_helper")
        .arg("--ignored")
        .env("ROW3170_SIGKILL_CHILD_DB", &db_path)
        .env("ROW3170_SIGKILL_OPENED", &opened_flag)
        .env("ROW3170_SIGKILL_GO", &go_flag)
        .env("ROW3170_SIGKILL_READY", &ready_flag)
        .spawn()
        .expect("spawn sigkill child");

    let wait_flag = |flag: &Path, child: &mut std::process::Child, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !flag.exists() {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("child exited early ({status}) before {label}");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out waiting for child {label}");
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    wait_flag(&opened_flag, &mut child, "opened");

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = db_path.clone();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    fs::write(&go_flag, b"go").unwrap();
    wait_flag(&ready_flag, &mut child, "ready");

    // Genuine SIGKILL while rows wait in `<db>-pending` and `operational.db` is locked.
    child.kill().expect("SIGKILL child");
    let status = child.wait().unwrap();
    assert!(!status.success(), "child must have been killed by SIGKILL");

    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();

    // Save a copy of the spool before draining to also prove crash-after-SQLite-commit-before-unlink
    // produces zero duplicates on a second replay (`INSERT OR IGNORE`).
    let spool_path = pending_spool::pending_spool_path(&db_path);
    let spool_copy = fs::read(&spool_path).expect("spool must survive SIGKILL");

    let reopened = OperationalHistoryStore::open(db_path.clone()).unwrap();
    wait_until_drained(&reopened, Duration::from_secs(5));
    assert_eq!(
        stored_words(&reopened),
        ["sigkill-1", "sigkill-2", "sigkill-3"]
    );
    drop(reopened);

    // Replay the exact same spool file again as if the process crashed after commit before unlink.
    fs::write(&spool_path, &spool_copy).unwrap();
    let replayed = OperationalHistoryStore::open(db_path).unwrap();
    wait_until_drained(&replayed, Duration::from_secs(5));
    assert_eq!(
        stored_words(&replayed),
        ["sigkill-1", "sigkill-2", "sigkill-3"],
        "replaying already-committed spooled events must never create duplicates"
    );
}

#[test]
#[ignore = "helper subprocess invoked by row3170_sigkill_while_locked_replays_spooled_events_without_loss_or_duplicates"]
fn row3170_sigkill_child_helper() {
    let db_path = PathBuf::from(std::env::var("ROW3170_SIGKILL_CHILD_DB").unwrap());
    let opened_flag = PathBuf::from(std::env::var("ROW3170_SIGKILL_OPENED").unwrap());
    let go_flag = PathBuf::from(std::env::var("ROW3170_SIGKILL_GO").unwrap());
    let ready_flag = PathBuf::from(std::env::var("ROW3170_SIGKILL_READY").unwrap());
    let store = OperationalHistoryStore::open(db_path).unwrap();
    fs::write(&opened_flag, b"opened").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !go_flag.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(go_flag.exists(), "parent never signalled GO");
    for text in ["sigkill-1", "sigkill-2", "sigkill-3"] {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(text.to_string()),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-sigkill".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    fs::write(&ready_flag, b"ready").unwrap();
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn row3170_sustained_lock_under_load_and_ten_minute_backoff_drains_cleanly_in_order() {
    // Verify the shared storage_full probe schedule stays bounded over 10+ minutes (600 s).
    let mut elapsed = Duration::ZERO;
    let mut attempt = 0_u32;
    while elapsed < Duration::from_secs(600) {
        let step = crate::durable_state::storage_full::probe_delay(attempt);
        assert!(
            step >= Duration::from_millis(500) && step <= Duration::from_secs(15),
            "probe step out of bounds at attempt {attempt}: {step:?}"
        );
        elapsed += step;
        attempt += 1;
    }
    assert!(
        (40..=60).contains(&attempt),
        "10 minutes of probes should be bounded, got {attempt} probes"
    );

    // Sustained burst of 500 writes across two Rooms while operational.db is exclusively locked.
    let root = TestTempDir::new("row3170-sustained-load");
    let store = reopened_store(&root);
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = store.path().to_path_buf();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    for i in 0..500_u32 {
        let room = if i % 2 == 0 {
            "room-load-a"
        } else {
            "room-load-b"
        };
        store
            .append_operational_event(
                HistoryEventKind::ProviderOutput,
                Some(HistoryEventRole::Assistant),
                Some(format!("msg-{i:04}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some(room.to_string()),
                    ..Default::default()
                },
            )
            .expect("spool write under load");
    }
    assert!(store.has_pending_events());
    let loaded_a = store.load_session_events("room-load-a", None).unwrap();
    let loaded_b = store.load_session_events("room-load-b", None).unwrap();
    assert_eq!(loaded_a.len(), 250);
    assert_eq!(loaded_b.len(), 250);

    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(10));

    let expected: Vec<String> = (0..500_u32).map(|i| format!("msg-{i:04}")).collect();
    assert_eq!(stored_words(&store), expected);
    assert!(!pending_spool::pending_spool_path(store.path()).exists());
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

#[test]
fn row3170_mark_legacy_fallback_disabled_if_writable_defers_while_locked() {
    let root = TestTempDir::new("row3170-legacy-marker-locked");
    let store = reopened_store(&root);
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = store.path().to_path_buf();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    let started = Instant::now();
    store
        .mark_legacy_fallback_disabled_if_writable("room-locked-outline")
        .expect("read-path legacy marker update must defer instead of failing while locked");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "read-path legacy marker deferral must stay quick while locked (elapsed {:?})",
        started.elapsed()
    );
    assert!(
        !store
            .legacy_fallback_disabled("room-locked-outline")
            .unwrap(),
        "deferred marker must not claim written while locked"
    );

    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();

    store
        .mark_legacy_fallback_disabled_if_writable("room-locked-outline")
        .expect("marker update must succeed once unlocked");
    assert!(store
        .legacy_fallback_disabled("room-locked-outline")
        .unwrap());
}

#[test]
fn row3170_locked_spooled_then_unlocked_storage_full_advances_deadline_and_stays_responsive() {
    let root = TestTempDir::new("row3170-locked-then-full");
    let store = reopened_store(&root);
    let current_pages: i64 = {
        let conn = Connection::open(store.path()).unwrap();
        conn.query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap()
    };
    // Cap SQLite just above its current page count so a 32 KiB event triggers genuine SQLITE_FULL.
    store.set_writer_max_page_count_for_tests(current_pages + 1);

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = store.path().to_path_buf();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    // Append a 32 KiB event while locked -> spools to `<db>-pending` and arms busy_probe.
    let big_word = format!("big-payload-{}", "x".repeat(32 * 1024));
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some(big_word.clone()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-full".to_string()),
                ..Default::default()
            },
        )
        .expect("spool write while locked must succeed");
    assert!(store.has_pending_events());

    // Unlock SQLite while page cap remains full: due busy_probe triggers try_drain_spool -> SQLITE_FULL.
    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(6);
    while store.writer_condition()
        != crate::durable_state::storage_full::DurableWriterCondition::StorageFull
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        store.writer_condition(),
        crate::durable_state::storage_full::DurableWriterCondition::StorageFull,
        "unlocked-but-full drain must transition writer into StorageFull"
    );

    // Wait briefly so any unadvanced busy/storage-full probe would hot-spin and starve commands.
    thread::sleep(Duration::from_millis(250));

    // Commands (flush + another write) must still be serviced promptly instead of starving.
    let cmd_started = Instant::now();
    let flush_result = store.flush_public_history_appends_locked();
    assert!(
        flush_result.is_err(),
        "empty flush returns busy while spool is still non-empty"
    );
    let responsive_word = "responsive-while-storage-full".to_string();
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some(responsive_word.clone()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-full".to_string()),
                ..Default::default()
            },
        )
        .expect("append while StorageFull must spool promptly without starving");
    assert!(
        cmd_started.elapsed() < Duration::from_secs(2),
        "writer loop starved commands while StorageFull (elapsed {:?})",
        cmd_started.elapsed()
    );

    // Free space by lifting max_page_count and confirm both spooled events drain cleanly.
    store.set_writer_max_page_count_for_tests(1_000_000);
    assert!(store.trigger_pending_drain_for_test());
    assert_eq!(
        store.writer_condition(),
        crate::durable_state::storage_full::DurableWriterCondition::Writable
    );
    assert_eq!(stored_words(&store), [big_word, responsive_word]);

    // Also prove shutdown (Drop) completes promptly while STILL StorageFull with pending spool.
    let current_pages2: i64 = {
        let conn = Connection::open(store.path()).unwrap();
        conn.query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap()
    };
    store.set_writer_max_page_count_for_tests(current_pages2 + 1);
    let (locked_tx2, locked_rx2) = mpsc::channel();
    let (release_tx2, release_rx2) = mpsc::channel();
    let lock_path2 = store.path().to_path_buf();
    let lock_thread2 = thread::spawn(move || {
        let conn = Connection::open(&lock_path2).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx2.send(()).unwrap();
        let _ = release_rx2.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx2.recv().unwrap();
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some(format!("big-shutdown-{}", "y".repeat(32 * 1024))),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-full".to_string()),
                ..Default::default()
            },
        )
        .expect("second spool write while locked must succeed");
    release_tx2.send(()).unwrap();
    lock_thread2.join().unwrap();
    assert!(!store.trigger_pending_drain_for_test());
    assert_eq!(
        store.writer_condition(),
        crate::durable_state::storage_full::DurableWriterCondition::StorageFull
    );
    let drop_started = Instant::now();
    drop(store);
    assert!(
        drop_started.elapsed() < Duration::from_secs(2),
        "dropping store while StorageFull must not hang (elapsed {:?})",
        drop_started.elapsed()
    );
}

#[test]
fn row3170_public_history_search_paginates_pending_only_and_mixed_results_without_repeats() {
    let root = TestTempDir::new("row3170-public-pagination");
    let store = reopened_store(&root);
    store.set_public_history_projector(std::sync::Arc::new(|event: &HistoryEvent| {
        let content = event.content.as_deref()?.trim();
        if content.is_empty() {
            return None;
        }
        Some(crate::history::public_history::PublicHistoryDocument {
            event_ref: event.event_id.clone(),
            sequence: event.sequence,
            timestamp_ms: event.timestamp_ms,
            owner_user_id: "owner-1".to_string(),
            session_id: event.session_id.clone()?,
            agent_id: event.agent_id.clone().unwrap_or_default(),
            kind: event.kind,
            turn_id: event.turn_id.clone(),
            text: content.to_string(),
            truncated: false,
        })
    }));

    // Part 1: Pending-only multi-page search (3 spooled docs, limit = 1).
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = store.path().to_path_buf();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    for label in ["pend-only-1", "pend-only-2", "pend-only-3"] {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(format!("zephyr {label}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-pend-only".to_string()),
                    agent_id: Some("agent-1".to_string()),
                    ..Default::default()
                },
            )
            .expect("spool pending-only search doc");
    }

    let mut pend_pages = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let page = store
            .search_public_history_locked(
                "owner-1",
                "room-pend-only",
                None,
                "zephyr",
                1,
                cursor.as_deref(),
            )
            .expect("pending-only paginated search");
        assert_eq!(page.hits.len(), 1);
        pend_pages.push(page.hits[0].snippet.clone());
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none(), "pending-only pagination must terminate");
    assert_eq!(
        pend_pages,
        vec![
            "zephyr pend-only-3",
            "zephyr pend-only-2",
            "zephyr pend-only-1",
        ],
        "pending-only pagination must return every hit once in DESC order"
    );

    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(5));

    // Part 2: Mixed persisted + pending multi-page search (2 persisted + 2 spooled, limit = 1 and 2).
    for label in ["mix-db-1", "mix-db-2"] {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(format!("quartz {label}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-mixed".to_string()),
                    agent_id: Some("agent-1".to_string()),
                    ..Default::default()
                },
            )
            .expect("commit persisted search doc");
    }
    store.flush_public_history_appends_locked().unwrap();
    store.advance_public_history_rebuild_locked(256).unwrap();
    let before_lock = store
        .search_public_history_locked("owner-1", "room-mixed", None, "quartz", 10, None)
        .expect("persisted mixed docs must be indexed before lock");
    assert_eq!(
        before_lock
            .hits
            .iter()
            .map(|hit| hit.snippet.as_str())
            .collect::<Vec<_>>(),
        vec!["quartz mix-db-2", "quartz mix-db-1"]
    );

    let (locked_tx2, locked_rx2) = mpsc::channel();
    let (release_tx2, release_rx2) = mpsc::channel();
    let lock_path2 = store.path().to_path_buf();
    let lock_thread2 = thread::spawn(move || {
        let conn = Connection::open(&lock_path2).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx2.send(()).unwrap();
        let _ = release_rx2.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx2.recv().unwrap();

    for label in ["mix-pend-3", "mix-pend-4"] {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(format!("quartz {label}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-mixed".to_string()),
                    agent_id: Some("agent-1".to_string()),
                    ..Default::default()
                },
            )
            .expect("spool mixed search doc");
    }

    for page_limit in [1_usize, 2_usize] {
        let mut collected = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..8 {
            let page = store
                .search_public_history_locked(
                    "owner-1",
                    "room-mixed",
                    None,
                    "quartz",
                    page_limit,
                    next.as_deref(),
                )
                .expect("mixed paginated search");
            collected.extend(page.hits.into_iter().map(|hit| hit.snippet));
            next = page.next_cursor;
            if next.is_none() {
                break;
            }
        }
        assert!(
            next.is_none(),
            "mixed pagination (limit={page_limit}) must terminate"
        );
        assert_eq!(
            collected,
            vec![
                "quartz mix-pend-4",
                "quartz mix-pend-3",
                "quartz mix-db-2",
                "quartz mix-db-1",
            ],
            "mixed pagination (limit={page_limit}) must visit pending and persisted hits once in DESC order without skipping persisted rows"
        );
    }

    release_tx2.send(()).unwrap();
    lock_thread2.join().unwrap();
    wait_until_drained(&store, Duration::from_secs(5));
}

#[test]
fn row3170_partial_drain_at_cap_shrinks_pending_bytes_and_accepts_new_message() {
    let root = TestTempDir::new("row3170-partial-drain-cap");
    let store = reopened_store(&root);

    // Pause draining on the second chunk (after the first 256-record batch commits) so
    // `try_drain_spool` performs a partial drain and calls `sync_after_drain` with bytes left.
    {
        let conn = Connection::open(store.path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER test_pause_chunk2 BEFORE INSERT ON history_events
             WHEN NEW.content LIKE 'chunk2-%'
             BEGIN SELECT RAISE(ABORT, 'simulated-partial-drain'); END;",
        )
        .unwrap();
    }

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_path = store.path().to_path_buf();
    let lock_thread = thread::spawn(move || {
        let conn = Connection::open(&lock_path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK");
    });
    locked_rx.recv().unwrap();

    // Chunk 1: 256 records (one full OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT drain batch).
    let chunk1_pad = "a".repeat(256);
    for i in 0..256_usize {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(format!("chunk1-{i:03}-{chunk1_pad}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-partial".to_string()),
                    ..Default::default()
                },
            )
            .expect("spool chunk1 event while locked");
    }
    // Chunk 2: 8 records that stay pending after chunk 1 drains.
    let chunk2_pad = "b".repeat(256);
    for i in 0..8_usize {
        store
            .append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(format!("chunk2-{i:02}-{chunk2_pad}")),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-partial".to_string()),
                    ..Default::default()
                },
            )
            .expect("spool chunk2 event while locked");
    }

    let full_bytes = store.pending_spool_bytes();
    assert!(
        full_bytes > 64 * 1024,
        "expected >64 KiB spooled, got {full_bytes}"
    );

    // Place the spool cap right above the current size so a new 4 KiB message is refused.
    store.set_pending_cap_bytes_for_test(full_bytes + 512);
    assert!(
        matches!(
            store.ensure_writable_for_message(4096),
            Err(DaemonError::HistoryWriteUnavailable { .. })
        ),
        "message admission must refuse at the spool cap before partial drain"
    );
    let new_message = format!("after-partial-drain-{}", "c".repeat(4096));
    assert!(
        matches!(
            store.append_operational_event(
                HistoryEventKind::UserPrompt,
                Some(HistoryEventRole::User),
                Some(new_message.clone()),
                Default::default(),
                HistoryEventTurnContext {
                    session_id: Some("room-partial".to_string()),
                    ..Default::default()
                },
            ),
            Err(DaemonError::HistoryWriteUnavailable { .. })
        ),
        "spool append must refuse at the cap before partial drain"
    );

    // Unlock SQLite and run one drain pass: chunk 1 commits, chunk 2 hits the trigger and remains.
    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
    assert!(
        !store.trigger_pending_drain_for_test(),
        "partial drain must leave chunk2 pending"
    );
    assert!(store.has_pending_events());

    let spool_path = super::pending_spool::pending_spool_path(store.path());
    let on_disk_after_partial = std::fs::metadata(&spool_path)
        .expect("spool file must still exist after partial drain")
        .len();
    assert!(
        on_disk_after_partial < full_bytes / 2,
        "rewritten spool file should shrink sharply after chunk1 drained (before={full_bytes}, on_disk={on_disk_after_partial})"
    );
    assert_eq!(
        store.pending_spool_bytes(),
        on_disk_after_partial,
        "published pending_spool_bytes must shrink to the rewritten spool size after partial drain"
    );

    // With chunk 1 freed, both admission pre-check and a new append must succeed again.
    store
        .ensure_writable_for_message(4096)
        .expect("admission must accept a new message once partial drain frees spool space");
    store
        .append_operational_event(
            HistoryEventKind::UserPrompt,
            Some(HistoryEventRole::User),
            Some(new_message.clone()),
            Default::default(),
            HistoryEventTurnContext {
                session_id: Some("room-partial".to_string()),
                ..Default::default()
            },
        )
        .expect("new message must spool once partial drain frees space");

    // Remove the trigger and confirm every remaining event drains cleanly with zero loss.
    {
        let conn = Connection::open(store.path()).unwrap();
        conn.execute_batch("DROP TRIGGER test_pause_chunk2;")
            .unwrap();
    }
    assert!(store.trigger_pending_drain_for_test());
    assert!(!store.has_pending_events());
    assert_eq!(store.pending_spool_bytes(), 0);
    let words = stored_words(&store);
    assert_eq!(words.len(), 256 + 8 + 1);
    assert_eq!(words.last().map(String::as_str), Some(new_message.as_str()));
}
