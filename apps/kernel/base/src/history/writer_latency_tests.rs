// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Queue policy and worker release; absolute latency belongs to the live drill.
use super::*;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn scratch(name: &str) -> Scratch {
    let path = std::env::temp_dir().join(format!(
        "chariox-history-writer-latency-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    Scratch(path)
}

#[test]
fn a_lone_history_write_commits_in_a_single_batch() {
    let scratch = scratch("single");
    let store = OperationalHistoryStore::open(scratch.0.join("history.db")).unwrap();
    store
        .append_operational_event(
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some("lone".into()),
            Default::default(),
            HistoryEventTurnContext::default(),
        )
        .unwrap();
    let health = store.writer_health_snapshot();
    assert_eq!(health.committed_batches, 1);
    assert_eq!(health.committed_records, 1);
}

#[test]
fn ready_writes_batch_within_the_configured_batch_bound() {
    let scratch = scratch("batch-bound");
    let store = OperationalHistoryStore::open(scratch.0.join("history.db")).unwrap();
    let (entered, committing) = mpsc::channel();
    let (release, stalled) = mpsc::channel();
    store.writer.stall_next_commit_for_test(entered, stalled);
    let mut slots = Vec::new();
    let total = super::writer::OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT + 10;
    for index in 0..total {
        let event = HistoryEvent::operational(
            store.reserve_sequence(),
            HistoryEventKind::Notice,
            Some(HistoryEventRole::System),
            Some(format!("msg-{index}")),
            Default::default(),
            HistoryEventTurnContext::default(),
        );
        let record = OperationalHistoryWriteRecord::from_event(&event).unwrap();
        slots.push(store.enqueue_history_records(vec![record]).unwrap());
    }
    committing.recv_timeout(Duration::from_secs(5)).unwrap();
    release.send(()).unwrap();
    for slot in slots {
        store.await_history_write(slot).unwrap();
    }
    let health = store.writer_health_snapshot();
    assert_eq!(health.committed_records, total as u64);
    assert!(
        health.max_batch_records <= super::writer::OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT as u64,
        "max_batch_records={} exceeded limit",
        health.max_batch_records
    );
}

fn worker_progress_while_commit_is_held(force_blocked_worker: bool) -> bool {
    let scratch = scratch("worker");
    let store = OperationalHistoryStore::open(scratch.0.join("history.db")).unwrap();
    store.set_writer_caller_wait_for_test(Duration::from_secs(10));
    let (release, stalled) = mpsc::channel::<()>();
    let (entered, committing) = mpsc::channel::<()>();
    store.writer.stall_next_commit_for_test(entered, stalled);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    // Negative control: entering a current-thread handle selects the existing
    // blocking fallback, reproducing a wait held on the sole executor worker.
    let blocking_context = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let regression = force_blocked_worker.then(|| blocking_context.handle().clone());
    let writer = runtime.spawn(async move {
        if let Some(handle) = regression {
            let _entered = handle.enter();
            store.append_operational_event(
                HistoryEventKind::Notice,
                Some(HistoryEventRole::System),
                Some("test".into()),
                Default::default(),
                HistoryEventTurnContext::default(),
            )
        } else {
            store.append_operational_event(
                HistoryEventKind::Notice,
                Some(HistoryEventRole::System),
                Some("test".into()),
                Default::default(),
                HistoryEventTurnContext::default(),
            )
        }
    });
    // This thread is outside Tokio: its deadline keeps advancing even when
    // the executor and its timer driver are blocked. Always release before
    // asserting, so the failing regression also cleans up.
    let entered = committing.recv_timeout(Duration::from_secs(5));
    let (progress, observed_progress) = mpsc::channel();
    let other = runtime.spawn(async move {
        let _ = progress.send(());
    });
    let ran_while_held = observed_progress
        .recv_timeout(Duration::from_secs(1))
        .is_ok();
    release.send(()).unwrap();
    runtime.block_on(writer).unwrap().unwrap();
    runtime.block_on(other).unwrap();
    entered.unwrap();
    ran_while_held
}

#[test]
fn a_slow_history_commit_does_not_hold_its_runtime_worker() {
    assert!(
        worker_progress_while_commit_is_held(false),
        "other tasks must run while the commit is still held"
    );
}

#[test]
fn the_independent_watchdog_detects_a_blocked_runtime_worker() {
    assert!(
        !worker_progress_while_commit_is_held(true),
        "control must detect a blocked executor before releasing the commit"
    );
}
