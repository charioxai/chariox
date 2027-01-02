//! Queue policy and worker release; absolute latency belongs to the live drill.
use super::*;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn scratch(name: &str) -> Scratch {
    let path = std::env::temp_dir().join(format!(
        "chariox-writer-latency-{name}-{}-{}",
        std::process::id(),
        rand_suffix()
    ));
    fs::create_dir(&path).unwrap();
    Scratch(path)
}
fn request(index: usize) -> DurableWriteRequest {
    DurableWriteRequest {
        observation: None,
        operation: DurableWriteOperation::Event {
            event_id: format!("event-{index}"),
            kind: "test".into(),
            subject_id: None,
            timestamp_ms: 1,
            payload_json: "{}".into(),
        },
        response: mpsc::channel().0,
    }
}

#[test]
fn a_lone_durable_write_commits_without_a_batch_window() {
    let mut attempts = 0;
    let batch = collect_ready_durable_batch(request(0), || {
        attempts += 1;
        assert_eq!(
            attempts, 1,
            "an empty queue must end the batch, never poll for company"
        );
        None
    });
    assert_eq!(batch.len(), 1);
    assert_eq!(attempts, 1);
}

#[test]
fn a_durable_batch_collects_only_ready_writes_and_keeps_its_bound() {
    let mut ready = (1..3)
        .map(request)
        .collect::<std::collections::VecDeque<_>>();
    let batch = collect_ready_durable_batch(request(0), || ready.pop_front());
    assert_eq!(batch.len(), 3);
    let mut index = 0;
    let batch = collect_ready_durable_batch(request(0), || {
        index += 1;
        Some(request(index))
    });
    assert_eq!(batch.len(), DURABLE_WRITE_BATCH_LIMIT);
    assert_eq!(index, DURABLE_WRITE_BATCH_LIMIT - 1);
}

fn worker_progress_while_commit_is_held(force_blocked_worker: bool, typed: bool) -> bool {
    let scratch = scratch("worker");
    let mut store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
    let (sender, receiver) = mpsc::sync_channel(16);
    let (release, stalled) = mpsc::channel::<()>();
    let (entered, committing) = mpsc::channel::<()>();
    let health = Arc::new(DurableWriterHealth::default());
    let observed = health.clone();
    let path = store.path.clone();
    let worker = std::thread::spawn(move || {
        let mut connection = Connection::open(path).unwrap();
        let first = receiver.recv().unwrap();
        entered.send(()).unwrap();
        stalled.recv().unwrap();
        match first {
            DurableWriterRequest::Ordinary(first) => commit_durable_write_batch(
                &mut connection,
                vec![first],
                &observed,
                &Default::default(),
            ),
            DurableWriterRequest::AgentLifecycle(request) => {
                agent_lifecycle::execute(
                    &mut connection,
                    *request,
                    &agent_lifecycle::faults::AgentFaults::default(),
                    &Default::default(),
                    &Default::default(),
                    &Default::default(),
                );
            }
            _ => panic!("test request expected"),
        }
        run_durable_writer(connection, receiver, observed);
    });
    store.writer = Arc::new(DurableStateWriter {
        sender: Mutex::new(Some(sender)),
        worker: Mutex::new(Some(worker)),
        health,
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    // Negative control: entering a current-thread handle selects the existing
    // blocking fallback, reproducing a recv() held on the sole executor worker.
    let blocking_context = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let regression = force_blocked_worker.then(|| blocking_context.handle().clone());
    let writer = runtime.spawn(async move {
        let _entered = regression.as_ref().map(|handle| handle.enter());
        if typed {
            store
                .agent_lifecycle(agent_lifecycle::Operation::Outside(
                    agent_lifecycle::outside::Mutation::RunStates { states: Vec::new() },
                ))
                .map(|_| ())
        } else {
            store
                .append_event("slow", None, serde_json::json!({}))
                .map(|_| ())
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
fn a_slow_durable_commit_does_not_hold_its_runtime_worker() {
    assert!(
        worker_progress_while_commit_is_held(false, false),
        "other tasks must run while the commit is still held"
    );
}

#[test]
fn the_independent_watchdog_detects_a_blocked_runtime_worker() {
    assert!(
        !worker_progress_while_commit_is_held(true, false),
        "control must detect a blocked executor before releasing the commit"
    );
}

#[test]
fn a_typed_durable_commit_does_not_hold_its_runtime_worker() {
    assert!(
        worker_progress_while_commit_is_held(false, true),
        "typed writer waits must yield the async worker"
    );
    assert!(
        !worker_progress_while_commit_is_held(true, true),
        "negative control must detect the old typed recv path"
    );
}

#[test]
fn a_prompt_commit_decodes_its_queue_once() {
    let scratch = scratch("prompt-decode");
    let store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
    let mut connection = Connection::open(&store.path).unwrap();
    let mut session = crate::session::RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    );
    let text = "x".repeat(8 * 1024);
    let queued = (0..128)
        .map(|i| {
            crate::session::PromptQueueItem::new(
                format!("q-{i}"),
                "attachment",
                "agent",
                &text,
                crate::session::PromptStatus::Queued,
            )
        })
        .collect();
    session.mirror_agent_prompt_state("agent", None, queued);
    let payload_json = serde_json::to_string(
        &crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
            &session,
            "agent",
            &crate::runtime::prompt_state::PromptStateOwner::default(),
        ),
    )
    .unwrap();
    let budget = payload_json.len() * 2 + 512 * 1024;
    let (reply, received) = mpsc::channel();
    let request = DurableWriteRequest {
        observation: None,
        operation: DurableWriteOperation::Event {
            event_id: "prompt-decode".into(),
            kind: crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND.into(),
            subject_id: Some("room".into()),
            timestamp_ms: 1,
            payload_json,
        },
        response: reply,
    };
    let health = DurableWriterHealth::default();
    let started = Instant::now();
    let ((), allocated) = crate::test_support::allocation::measure(|| {
        commit_durable_write_batch(&mut connection, vec![request], &health, &Default::default())
    });
    received.recv().unwrap().unwrap();
    assert_eq!(health.committed_records.load(Ordering::Acquire), 1);
    eprintln!(
        "prompt commit allocated={} budget={} elapsed_us={}",
        allocated.allocated,
        budget,
        started.elapsed().as_micros()
    );
    assert!(
        allocated.allocated < budget,
        "a prompt commit should decode its queue once: {allocated:?}, budget={budget}"
    );
}

#[test]
fn row780_bounded_ack_returns_actionable_hold_and_cancels_before_execution() {
    let scratch = scratch("bounded-ack");
    let mut store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
    let event = agent_lifecycle::occurrence(
        "room",
        "agent",
        "src-1",
        "occ-1",
        "source_completed",
        serde_json::json!({"task_id": "t1"}),
    );
    store
        .agent_lifecycle(agent_lifecycle::Operation::Occur(event))
        .unwrap();
    let seq = store.agent_inbox("room", "agent", 0).unwrap()[0].sequence;

    let (sender, receiver) = mpsc::sync_channel(16);
    let (release, stalled) = mpsc::channel::<()>();
    let (entered, committing) = mpsc::channel::<()>();
    let health = Arc::new(DurableWriterHealth::default());
    let observed = health.clone();
    let path = store.path.clone();
    let worker = std::thread::spawn(move || {
        let mut connection = Connection::open(path).unwrap();
        let first = receiver.recv().unwrap();
        entered.send(()).unwrap();
        stalled.recv().unwrap();
        if let DurableWriterRequest::Ordinary(first) = first {
            commit_durable_write_batch(
                &mut connection,
                vec![first],
                &observed,
                &Default::default(),
            );
        }
        run_durable_writer(connection, receiver, observed);
    });
    store.writer = Arc::new(DurableStateWriter {
        sender: Mutex::new(Some(sender)),
        worker: Mutex::new(Some(worker)),
        health,
    });

    let store_for_blocker = store.clone();
    let blocker = std::thread::spawn(move || {
        store_for_blocker
            .append_event("hold-writer", None, serde_json::json!({}))
            .unwrap();
    });
    committing.recv_timeout(Duration::from_secs(2)).unwrap();

    let started = Instant::now();
    let held = store.agent_lifecycle_bounded(
        agent_lifecycle::Operation::Ack {
            room: "room".into(),
            agent: "agent".into(),
            sequence: seq,
            handled: true,
            now: 100,
            reader: None,
        },
        Duration::from_millis(80),
    );
    let elapsed = started.elapsed();
    let message = held.unwrap_err().to_string();
    assert!(
        elapsed < Duration::from_secs(1),
        "bounded ack waited too long: {elapsed:?}"
    );
    assert!(
        message.contains("acknowledgement held")
            && message.contains("nothing was acknowledged")
            && message.contains("writes queued"),
        "unexpected hold message: {message}"
    );

    // Unblock the writer: the cancelled Ack must be skipped so the event stays pending.
    release.send(()).unwrap();
    blocker.join().unwrap();
    store
        .append_event("barrier-flush", None, serde_json::json!({}))
        .unwrap();
    let still_open = store.agent_inbox("room", "agent", 0).unwrap();
    assert_eq!(
        still_open[0].state, "pending",
        "cancelled bounded ack must not mutate event after timeout"
    );

    // Retrying after the writer clears settles the event cleanly.
    let settled = store
        .agent_lifecycle_bounded(
            agent_lifecycle::Operation::Ack {
                room: "room".into(),
                agent: "agent".into(),
                sequence: seq,
                handled: true,
                now: 200,
                reader: None,
            },
            Duration::from_secs(2),
        )
        .unwrap();
    match settled {
        agent_lifecycle::Outcome::Event(ev) => assert_eq!(ev.state, "handled"),
        other => panic!("expected Event outcome, got {other:?}"),
    }
}

#[test]
fn row780_unsettled_inbox_queries_use_partial_index() {
    let scratch = scratch("unsettled-index");
    let store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
    let db = store.connection.lock().unwrap();
    let plan = |sql: &str| -> String {
        let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let rows: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        rows.join(" | ")
    };

    let open_plan = plan(
        "SELECT sequence,source_id,occurrence_id,payload FROM agent_inbox \
         WHERE room_id='r' AND agent_id='a' AND sequence>0 AND sequence<=100 \
         AND (NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed')) \
         AND json_valid(payload) \
         ORDER BY sequence LIMIT 128",
    );
    assert!(
        open_plan.contains("agent_inbox_open"),
        "expected agent_inbox_open in open-candidates plan: {open_plan}"
    );

    let timer_candidates_plan = plan(
        "SELECT i.sequence,i.source_id,i.occurrence_id,i.payload \
         FROM agent_inbox_plain_acked_timers t JOIN agent_inbox i ON i.sequence=t.sequence \
         WHERE t.room_id='r' AND t.agent_id='a' AND t.sequence>0 AND t.sequence<=100 \
         ORDER BY t.sequence LIMIT 128",
    );
    assert!(
        timer_candidates_plan.contains("PRIMARY KEY"),
        "expected PK seek in plain-acked timer plan: {timer_candidates_plan}"
    );

    let count_through_plan = plan(
        "SELECT COALESCE((SELECT ordinal FROM agent_inbox_ordinals \
         WHERE room_id='r' AND agent_id='a' AND sequence<=100 ORDER BY sequence DESC LIMIT 1),0)",
    );
    assert!(
        count_through_plan.contains("agent_inbox_ordinals")
            && count_through_plan.contains("PRIMARY KEY"),
        "expected O(log N) PK seek on agent_inbox_ordinals: {count_through_plan}"
    );

    let work_count_plan = plan(
        "SELECT COALESCE((SELECT ordinal FROM agent_inbox_work_ordinals \
         WHERE room_id='r' AND agent_id='a' AND work_id='w' AND sequence<=100 ORDER BY sequence DESC LIMIT 1),0)",
    );
    assert!(
        work_count_plan.contains("agent_inbox_work_ordinals")
            && work_count_plan.contains("PRIMARY KEY"),
        "expected O(log N) PK seek on agent_inbox_work_ordinals: {work_count_plan}"
    );

    let age_delivered_plan = plan(
        "SELECT sequence FROM agent_inbox WHERE room_id='r' AND agent_id='a' \
         AND json_valid(payload) AND json_extract(payload,'$.kind')='message' \
         AND json_extract(payload,'$.state') IN ('accepted','acknowledged') \
         ORDER BY sequence DESC LIMIT -1 OFFSET 256",
    );
    assert!(
        age_delivered_plan.contains("agent_inbox_delivered_messages"),
        "expected agent_inbox_delivered_messages in age_delivered_events plan: {age_delivered_plan}"
    );

    let unread_outcome_plan = plan(
        "SELECT EXISTS(SELECT 1 FROM agent_inbox i \
         WHERE i.room_id='r' AND i.agent_id='a' \
         AND (NOT json_valid(i.payload) OR json_extract(i.payload,'$.state') NOT IN ('handled','expired','failed')) \
         AND json_valid(i.payload) \
         AND json_extract(i.payload,'$.kind') IN ('source_completed','source_lost','child_finished','peer_event'))",
    );
    assert!(
        unread_outcome_plan.contains("agent_inbox_unsettled"),
        "expected agent_inbox_unsettled in unread_outcome plan: {unread_outcome_plan}"
    );

    let close_plan = plan(
        "SELECT sequence FROM agent_inbox WHERE room_id='r' AND agent_id='a' \
         AND (NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed')) \
         AND json_valid(payload) \
         AND json_extract(payload,'$.kind') IN ('deadline_reached','wait_recheck') \
         AND json_extract(payload,'$.state')='pending'",
    );
    assert!(
        close_plan.contains("agent_inbox_open"),
        "expected agent_inbox_open in settled_waits::close plan: {close_plan}"
    );

    let pending_recipients_plan = plan(
        "SELECT DISTINCT room_id,agent_id FROM agent_inbox WHERE room_id>'' \
         AND (NOT json_valid(payload) OR json_extract(payload,'$.state') NOT IN ('acknowledged','handled','expired','failed')) \
         AND json_valid(payload) AND json_extract(payload,'$.state')='pending'",
    );
    assert!(
        pending_recipients_plan.contains("agent_inbox_open"),
        "expected agent_inbox_open in pending_recipients plan: {pending_recipients_plan}"
    );

    let reply_recipients_plan = plan(
        "SELECT DISTINCT i.room_id,i.agent_id FROM agent_inbox i \
         WHERE i.room_id>'' AND json_valid(i.payload) AND json_extract(i.payload,'$.reply_requested')=1",
    );
    assert!(
        reply_recipients_plan.contains("agent_inbox_reply_requested"),
        "expected agent_inbox_reply_requested in reply_recipients plan: {reply_recipients_plan}"
    );
}

#[test]
fn row780_scoped_timer_candidates_and_late_work_association_ordinals() {
    use super::agent_lifecycle::{InboxEvent, Operation, Outcome};

    let scratch = scratch("scoped-timer-and-work-ordinals");
    let store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();

    // 1) Plain-acked timer correlated to work `w1` must still appear in scoped
    //    `agent_work_inbox_ack_candidates(..., Some("w1"))` and stay hidden from `Some("w2")`.
    let Outcome::Event(timer) = store
        .agent_lifecycle(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: "r".into(),
            agent_id: "a".into(),
            source_id: "wake-t1".into(),
            occurrence_id: "occ-t1".into(),
            kind: "source_completed".into(),
            state: "pending".into(),
            urgent: false,
            reply_requested: false,
            payload: serde_json::json!({"kind": "timer", "wake_id": "wake-t1", "task_id": "w1"}),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        }))
        .unwrap()
    else {
        panic!("expected timer event");
    };
    store
        .agent_lifecycle(Operation::Ack {
            room: "r".into(),
            agent: "a".into(),
            sequence: timer.sequence,
            handled: false,
            now: 1_000,
            reader: None,
        })
        .unwrap();
    let w1_candidates = store
        .agent_work_inbox_ack_candidates("r", "a", 0, timer.sequence, Some("w1"))
        .unwrap();
    assert_eq!(
        w1_candidates.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![timer.sequence],
        "scoped plain-acked timer must remain visible to its own work"
    );
    let w2_candidates = store
        .agent_work_inbox_ack_candidates("r", "a", 0, timer.sequence, Some("w2"))
        .unwrap();
    assert!(
        w2_candidates.is_empty(),
        "scoped plain-acked timer must not leak to another work"
    );

    // 2) An older event gaining a late work association after a newer event already belongs to
    //    that work must preserve monotonic prefix ranks in `agent_inbox_work_ordinals`.
    let Outcome::Event(older) = store
        .agent_lifecycle(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: "r".into(),
            agent_id: "a".into(),
            source_id: "src-shared".into(),
            occurrence_id: "occ-shared".into(),
            kind: "source_completed".into(),
            state: "pending".into(),
            urgent: false,
            reply_requested: false,
            payload: serde_json::json!({"task_id": "w1"}),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        }))
        .unwrap()
    else {
        panic!("expected older event");
    };
    let Outcome::Event(newer) = store
        .agent_lifecycle(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: "r".into(),
            agent_id: "a".into(),
            source_id: "src-newer".into(),
            occurrence_id: "occ-newer".into(),
            kind: "source_completed".into(),
            state: "pending".into(),
            urgent: false,
            reply_requested: false,
            payload: serde_json::json!({"task_id": "w2"}),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        }))
        .unwrap()
    else {
        panic!("expected newer event");
    };
    // Coalesce `w2` onto the older source/occurrence (merging `task_ids` on `older.sequence`).
    store
        .agent_lifecycle(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: "r".into(),
            agent_id: "a".into(),
            source_id: "src-shared".into(),
            occurrence_id: "occ-shared".into(),
            kind: "source_completed".into(),
            state: "pending".into(),
            urgent: false,
            reply_requested: false,
            payload: serde_json::json!({"task_id": "w2"}),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        }))
        .unwrap();

    assert_eq!(
        store
            .agent_work_inbox_count_through("r", "a", older.sequence, Some("w2"))
            .unwrap(),
        1,
        "count through older sequence must be 1 after late work association"
    );
    assert_eq!(
        store
            .agent_work_inbox_count_through("r", "a", newer.sequence, Some("w2"))
            .unwrap(),
        2,
        "count through newer sequence must be 2 after older sequence joined w2"
    );
}

#[test]
fn row2841_an_unanswered_commit_stops_admission_without_claiming_success() {
    use storage_full::DurableWriterCondition;

    for lifecycle in [false, true] {
        let root = scratch("stuck-writer");
        let mut store = DurableKernelStateStore::open(root.0.join("kernel.db")).unwrap();
        let (sender, receiver) = mpsc::sync_channel(4);
        let (release, stalled) = mpsc::channel::<()>();
        let health = Arc::new(DurableWriterHealth::default());
        health
            .test_reply_limit
            .set(Duration::from_millis(100))
            .unwrap();
        let observed = health.clone();
        let path = store.path.clone();
        let worker = std::thread::spawn(move || {
            // Keep the receiver live. A disconnected channel is a different failure.
            let _ = stalled.recv_timeout(Duration::from_secs(3));
            run_durable_writer(Connection::open(path).unwrap(), receiver, observed);
        });
        store.writer = Arc::new(DurableStateWriter {
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
            health,
        });
        let result = if lifecycle {
            store
                .agent_lifecycle(agent_lifecycle::Operation::Outside(
                    agent_lifecycle::outside::Mutation::RunStates { states: Vec::new() },
                ))
                .map(|_| ())
        } else {
            store
                .append_event("unanswered", None, serde_json::json!({}))
                .map(|_| ())
        };
        let condition = store.take_writer_condition_change();
        let admission = store.require_writer_healthy();
        let _ = release.send(());
        assert!(result.is_err(), "a silent writer must not report a commit");
        assert_eq!(condition, Some(DurableWriterCondition::Stopped));
        assert_eq!(store.take_writer_condition_change(), None);
        assert!(admission.is_err());
        assert!(store
            .append_event("later", None, serde_json::json!({}))
            .is_err());
        let worker = store.writer.worker.lock().unwrap().take().unwrap();
        worker.join().unwrap();
        let count: i64 = Connection::open(store.path.clone())
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM durable_state_events WHERE kind IN ('unanswered','later')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "the stopped writer processed a queued request");
    }
}

#[test]
fn row2841_a_busy_writer_keeps_the_write_waiting_behind_it() {
    #[derive(Debug)]
    struct LongWrite(mpsc::Sender<()>);
    impl DurableWriterCustomOp for LongWrite {
        fn execute(self: Box<Self>, db: &mut Connection, _: &DurableWriterHealth) -> bool {
            self.0.send(()).unwrap();
            // The same request stays at the head. Only SQLite's own progress
            // callback can distinguish this work from a wedged write.
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(1200) {
                db.execute_batch(
                    "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<500)
                    SELECT sum(i) FROM n;",
                )
                .unwrap();
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        }
    }
    let root = scratch("busy-writer");
    let store = DurableKernelStateStore::open(root.0.join("kernel.db")).unwrap();
    // The rewrite uses SQLite's only progress callback to give way to a
    // pending request. It must leave progress observation in place afterwards.
    assert!(store.rewrite_state_file(false).unwrap());
    store
        .writer
        .health
        .test_reply_limit
        .set(Duration::from_millis(400))
        .unwrap();
    let (started, ready) = mpsc::channel();
    store
        .enqueue_custom_write(Box::new(LongWrite(started)))
        .unwrap();
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    store
        .append_event("behind-a-long-write", None, serde_json::json!({}))
        .unwrap();
    store.require_writer_healthy().unwrap();
    assert_eq!(store.take_writer_condition_change(), None);
}

#[test]
fn row2841_vacuum_copy_keeps_making_progress_during_wal_writes() {
    #[derive(Debug)]
    struct SlowCopy;
    impl DurableWriterCustomOp for SlowCopy {
        fn execute(self: Box<Self>, db: &mut Connection, _: &DurableWriterHealth) -> bool {
            db.execute_batch(
                "CREATE TABLE copy_test (b BLOB); INSERT INTO copy_test VALUES (zeroblob(524288));",
            )
            .unwrap();
            sync_timing::slow_wal_writes(30);
            false
        }
    }
    let root = scratch("slow-copy");
    let store = DurableKernelStateStore::open(root.0.join("kernel.db")).unwrap();
    store.enqueue_custom_write(Box::new(SlowCopy)).unwrap();
    store
        .writer
        .health
        .test_reply_limit
        .set(Duration::from_millis(350))
        .unwrap();
    let started = Instant::now();
    assert!(store.rewrite_state_file(false).unwrap());
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "did not exercise a slow file copy"
    );
    store
        .append_event("after-vacuum", None, serde_json::json!({}))
        .unwrap();
    store.require_writer_healthy().unwrap();
}

#[test]
fn row2841_a_fence_or_a_reply_timeout_keeps_ownership_until_a_late_commit() {
    #[derive(Debug)]
    struct HeldCommit {
        ready: mpsc::Sender<()>,
        release: Receiver<()>,
        reply: mpsc::Sender<()>,
    }
    impl DurableWriterCustomOp for HeldCommit {
        fn execute(self: Box<Self>, db: &mut Connection, _: &DurableWriterHealth) -> bool {
            let tx = db.transaction().unwrap();
            tx.execute_batch(
                "CREATE TABLE late_commit (n INTEGER); INSERT INTO late_commit VALUES (1);",
            )
            .unwrap();
            self.ready.send(()).unwrap();
            let _ = self.release.recv_timeout(Duration::from_secs(5));
            tx.commit().unwrap();
            let _ = self.reply.send(());
            false
        }
    }
    enum First {
        Reply,
        Fence,
        Drop,
    }
    for first in [First::Reply, First::Fence, First::Drop] {
        let root = scratch("late-commit");
        let path = root.0.join("kernel.db");
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        let (ready, entered) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let (reply, result) = mpsc::channel();
        let restart_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&restart_calls);
        store
            .writer
            .health
            .test_recovery_restart
            .set(writer_fence::RecoveryRestartHook(Arc::new(move || {
                counted.fetch_add(1, Ordering::AcqRel);
                Ok(())
            })))
            .unwrap();
        store
            .writer
            .health
            .test_reply_limit
            .set(Duration::from_millis(200))
            .unwrap();
        store
            .enqueue_custom_write(Box::new(HeldCommit {
                ready,
                release: held,
                reply,
            }))
            .unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        if matches!(first, First::Reply) {
            assert!(store.writer.await_response(result).is_err());
        }
        if !matches!(first, First::Drop) {
            assert!(
                store.fence_writer().is_err(),
                "physical fence was never confirmed"
            );
        }
        let health = store.writer.health.clone();
        drop(store);
        assert!(health.reply_timed_out.load(Ordering::Acquire));
        assert!(
            DurableKernelStateStore::open_owned(path.clone()).is_err(),
            "a second owner raced the live commit"
        );
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let reopened = loop {
            match DurableKernelStateStore::open_owned(path.clone()) {
                Ok(store) => break store,
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
                Err(error) => panic!("late writer did not release ownership: {error}"),
            }
        };
        let count: i64 = Connection::open(path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM late_commit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            restart_calls.load(Ordering::Acquire),
            0,
            "an already-dropped store must not trigger an automatic recovery restart"
        );
        drop(reopened);
    }
}

#[test]
fn row2841_large_rewrite_spreads_one_slow_sync_over_the_copy() {
    #[derive(Debug)]
    struct SlowSync;
    impl DurableWriterCustomOp for SlowSync {
        fn execute(self: Box<Self>, db: &mut Connection, _: &DurableWriterHealth) -> bool {
            db.execute_batch("PRAGMA synchronous=FULL; CREATE TABLE sync_test (b BLOB); INSERT INTO sync_test VALUES (zeroblob(1048576));").unwrap();
            sync_timing::delay_wal_sync();
            false
        }
    }
    let root = scratch("slow-sync");
    let store = DurableKernelStateStore::open(root.0.join("kernel.db")).unwrap();
    store.enqueue_custom_write(Box::new(SlowSync)).unwrap();
    store
        .writer
        .health
        .test_reply_limit
        .set(Duration::from_millis(400))
        .unwrap();
    let started = Instant::now();
    assert!(store.rewrite_state_file(false).unwrap());
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the WAL was not synced"
    );
    store
        .append_event("after-slow-sync", None, serde_json::json!({}))
        .unwrap();
    store.require_writer_healthy().unwrap();
}

#[test]
fn row2841_late_writer_exits_after_reply_timeout_and_restarts_to_resume_saving() {
    use storage_full::DurableWriterCondition;

    #[derive(Debug)]
    struct HeldCommit {
        ready: mpsc::Sender<()>,
        release: Receiver<()>,
        reply: mpsc::Sender<()>,
    }
    impl DurableWriterCustomOp for HeldCommit {
        fn execute(self: Box<Self>, db: &mut Connection, _: &DurableWriterHealth) -> bool {
            let tx = db.transaction().unwrap();
            tx.execute_batch(
                "CREATE TABLE late_auto_recovery (n INTEGER); INSERT INTO late_auto_recovery VALUES (1);",
            )
            .unwrap();
            self.ready.send(()).unwrap();
            let _ = self.release.recv_timeout(Duration::from_secs(5));
            tx.commit().unwrap();
            let _ = self.reply.send(());
            false
        }
    }
    let root = scratch("auto-recovery");
    let path = root.0.join("kernel.db");
    let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
    let (ready, entered) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (reply, result) = mpsc::channel();
    let (restart_tx, restart_rx) = mpsc::channel::<()>();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts_hook = Arc::clone(&attempts);
    store
        .writer
        .health
        .test_recovery_retry_delay
        .set(Duration::from_millis(10))
        .unwrap();
    store
        .writer
        .health
        .test_recovery_restart
        .set(writer_fence::RecoveryRestartHook(Arc::new(move || {
            let n = attempts_hook.fetch_add(1, Ordering::AcqRel);
            if n == 0 {
                // First try meets a busy turn; recovery must retry until accepted.
                return Err(writer_fence::RecoveryRestartRefusal::Retry(
                    "a turn is still running".into(),
                ));
            }
            let _ = restart_tx.send(());
            Ok(())
        })))
        .unwrap();
    store
        .writer
        .health
        .test_reply_limit
        .set(Duration::from_millis(150))
        .unwrap();
    store
        .enqueue_custom_write(Box::new(HeldCommit {
            ready,
            release: held,
            reply,
        }))
        .unwrap();
    entered.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(store.writer.await_response(result).is_err());
    assert!(store.writer.health.reply_timed_out.load(Ordering::Acquire));
    assert_eq!(store.writer_condition(), DurableWriterCondition::Stopped);
    assert!(store
        .append_event("while-stopped", None, serde_json::json!({}))
        .is_err());
    assert_eq!(
        attempts.load(Ordering::Acquire),
        0,
        "restart must not be requested while the late write is still running"
    );

    // Release the late commit while the store is still live (no manual fence/drop).
    release.send(()).unwrap();
    restart_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("late writer must exit and request recovery restart once its write finishes");
    assert_eq!(
        attempts.load(Ordering::Acquire),
        2,
        "recovery must retry once after a transient refusal and then stop on Ok"
    );

    // Perform the restart the normal hot-reload path drives: drop the old store
    // (joining the already-exited writer cleanly) and reopen owned state.
    drop(store);
    let reopened = DurableKernelStateStore::open_owned(path.clone()).unwrap();
    assert_eq!(
        reopened.writer_condition(),
        DurableWriterCondition::Writable
    );
    reopened.require_writer_healthy().unwrap();
    let late_count: i64 = Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM late_auto_recovery", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        late_count, 1,
        "the late commit must be present after restart"
    );
    reopened
        .append_event("after-auto-recovery", None, serde_json::json!({}))
        .unwrap();
    let after_count: i64 = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM durable_state_events WHERE kind = 'after-auto-recovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        after_count, 1,
        "the restarted kernel must save again without manual intervention"
    );
}
