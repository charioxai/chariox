//! MP-08 / MP-09 / MP-10 / MP-11: durable hard-stop intent and restart receipts.
use super::*;
use crate::local::AgentDeadlineState;

#[test]
fn cutover_inherited_deadline_clock_schema_allows_owned_startup() {
    let root = crate::test_support::TestWorktree::new("inherited-deadline-clock");
    let path = root.path().join("state.sqlite");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE agent_deadline_clock(
                id INTEGER PRIMARY KEY CHECK(id=1),
                instance_id TEXT NOT NULL,
                last_seen_ms INTEGER NOT NULL
             );
             INSERT INTO agent_deadline_clock VALUES(1,'old-instance',42);",
        )
        .unwrap();

    {
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        let clock: i64 = store
            .lock_connection("test.deadline_clock")
            .unwrap()
            .query_row(
                "SELECT last_seen_ms FROM agent_deadline_clock WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(clock, 42, "migration must preserve the last heartbeat");
    }

    DurableKernelStateStore::open_owned(path.clone()).unwrap();
    DurableKernelStateStore::open_owned(path).unwrap();
}

#[test]
fn agent_deadline_survives_restart_and_retains_reached_without_a_stop_receipt() {
    let root = crate::test_support::TestWorktree::new("agent-deadline-restart");
    {
        let store = DurableKernelStateStore::open_owned(root.path().join("state.sqlite")).unwrap();
        store
            .agent_lifecycle(Operation::SetDeadline {
                room: "room".into(),
                agent: "parent".into(),
                deadline: Some(100),
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ReachDeadline {
                room: "room".into(),
                agent: "parent".into(),
                now: 101,
                stopped: false,
            })
            .unwrap();
    }
    let reopened = DurableKernelStateStore::open_owned(root.path().join("state.sqlite")).unwrap();
    let reached = reopened.agent_deadline("room", "parent").unwrap().unwrap();
    assert_eq!(reached.state, AgentDeadlineState::Reached);
    assert_eq!(reached.reached_at_ms, Some(101));
    assert_eq!(reached.stopped_at_ms, None);
    reopened
        .agent_lifecycle(Operation::ReachDeadline {
            room: "room".into(),
            agent: "parent".into(),
            now: 110,
            stopped: true,
        })
        .unwrap();
    let stopped = reopened.agent_deadline("room", "parent").unwrap().unwrap();
    assert_eq!(stopped.reached_at_ms, Some(101));
    assert_eq!(stopped.stopped_at_ms, Some(110));
}

#[test]
fn agent_deadline_can_be_extended_cleared_and_shortened_but_not_fired_early() {
    let fixture = tests::Fixture::new();
    fixture.apply(Operation::SetDeadline {
        room: "room".into(),
        agent: "parent".into(),
        deadline: Some(100),
    });
    fixture
        .store
        .agent_lifecycle(Operation::SetDeadline {
            room: "room".into(),
            agent: "parent".into(),
            deadline: Some(200),
        })
        .unwrap();
    assert!(fixture
        .store
        .agent_lifecycle(Operation::ReachDeadline {
            room: "room".into(),
            agent: "parent".into(),
            now: 99,
            stopped: false
        })
        .is_err());
    fixture.apply(Operation::SetDeadline {
        room: "room".into(),
        agent: "parent".into(),
        deadline: None,
    });
    assert!(fixture
        .store
        .agent_deadline("room", "parent")
        .unwrap()
        .is_none());
    fixture.apply(Operation::SetDeadline {
        room: "room".into(),
        agent: "parent".into(),
        deadline: Some(90),
    });
    let value = fixture
        .store
        .agent_deadline("room", "parent")
        .unwrap()
        .unwrap();
    assert_eq!(value.deadline_ms, 90);
    assert_eq!(value.state, AgentDeadlineState::Armed);
}

#[test]
fn edited_deadlines_survive_restart() {
    let root = crate::test_support::TestWorktree::new("deadline-edit-restart");
    let path = root.path().join("state.sqlite");
    {
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        for deadline in [Some(100), Some(200), None, Some(90)] {
            store
                .agent_lifecycle(Operation::SetDeadline {
                    room: "room".into(),
                    agent: "parent".into(),
                    deadline,
                })
                .unwrap();
        }
        store
            .agent_lifecycle(Operation::SetDeadline {
                room: "room".into(),
                agent: "cleared".into(),
                deadline: Some(100),
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::SetDeadline {
                room: "room".into(),
                agent: "cleared".into(),
                deadline: None,
            })
            .unwrap();
    }
    let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
    // The restart gave back the few milliseconds it took.
    let parent = deadline_of(&store, "parent");
    assert!((90..60_000).contains(&parent), "{parent}");
    assert!(store.agent_deadline("room", "cleared").unwrap().is_none());
    store
        .agent_lifecycle(Operation::ReachDeadline {
            room: "room".into(),
            agent: "parent".into(),
            now: parent,
            stopped: false,
        })
        .unwrap();
    for deadline in [Some(300), None] {
        assert!(store
            .agent_lifecycle(Operation::SetDeadline {
                room: "room".into(),
                agent: "parent".into(),
                deadline,
            })
            .is_err());
    }
}

fn set(store: &DurableKernelStateStore, agent: &str, deadline: u64) {
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: "room".into(),
            agent: agent.into(),
            deadline: Some(deadline),
        })
        .unwrap();
}
fn deadline_of(store: &DurableKernelStateStore, agent: &str) -> u64 {
    store
        .agent_deadline("room", agent)
        .unwrap()
        .unwrap()
        .deadline_ms
}

#[test]
fn a_kernel_start_gives_back_the_time_the_kernel_was_stopped() {
    let fixture = tests::Fixture::new();
    let store = &fixture.store;
    set(store, "parent", 1_000_000);
    set(store, "child", 900_000);
    store
        .agent_lifecycle(Operation::BeatDeadlineClock { now: 50_000 })
        .unwrap();
    store
        .agent_lifecycle(Operation::ResumeDeadlines { now: 170_000 })
        .unwrap();
    assert_eq!(deadline_of(store, "parent"), 1_120_000);
    assert_eq!(deadline_of(store, "child"), 1_020_000);
    // The next start counts only the time since the beat the first one left.
    store
        .agent_lifecycle(Operation::ResumeDeadlines { now: 175_000 })
        .unwrap();
    assert_eq!(deadline_of(store, "parent"), 1_125_000);
}

#[test]
fn opening_the_owned_store_resumes_the_deadlines() {
    let root = crate::test_support::TestWorktree::new("deadline-open-resume");
    let path = root.path().join("state.sqlite");
    {
        let store = DurableKernelStateStore::open_owned(path.clone()).unwrap();
        set(&store, "parent", 1_000);
        store
            .agent_lifecycle(Operation::BeatDeadlineClock { now: 1 })
            .unwrap();
    }
    let store = DurableKernelStateStore::open_owned(path).unwrap();
    // The beat is 1 ms after the epoch, so the whole time since then is given back.
    assert!(deadline_of(&store, "parent") > 1_000_000_000_000);
}

#[test]
fn a_reached_deadline_and_a_deadline_without_a_beat_stay_where_they_are() {
    let fixture = tests::Fixture::new();
    let store = &fixture.store;
    set(store, "parent", 100);
    store
        .agent_lifecycle(Operation::ReachDeadline {
            room: "room".into(),
            agent: "parent".into(),
            now: 101,
            stopped: true,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::ResumeDeadlines { now: 500_000 })
        .unwrap();
    assert_eq!(deadline_of(store, "parent"), 100);

    let empty = tests::Fixture::new();
    empty
        .store
        .agent_lifecycle(Operation::ResumeDeadlines { now: 500_000 })
        .unwrap();
    assert!(empty.store.agent_deadlines().unwrap().is_empty());
}

#[test]
fn arming_leaves_the_beat_a_kernel_stopped_right_after_resumes_from() {
    let fixture = tests::Fixture::new();
    let armed_at = crate::session::unix_epoch_ms();
    set(&fixture.store, "parent", armed_at + 60_000);
    fixture
        .store
        .agent_lifecycle(Operation::ResumeDeadlines {
            now: armed_at + 120_000,
        })
        .unwrap();
    let moved = deadline_of(&fixture.store, "parent") - (armed_at + 60_000);
    assert!((119_000..=120_000).contains(&moved), "{moved}");
}

#[test]
fn a_shift_past_the_largest_time_is_refused_and_changes_nothing() {
    let fixture = tests::Fixture::new();
    set(&fixture.store, "parent", i64::MAX as u64 - 10);
    fixture
        .store
        .agent_lifecycle(Operation::BeatDeadlineClock { now: 1 })
        .unwrap();
    assert!(fixture
        .store
        .agent_lifecycle(Operation::ResumeDeadlines { now: 100 })
        .is_err());
    assert_eq!(deadline_of(&fixture.store, "parent"), i64::MAX as u64 - 10);
}

#[test]
fn live_leased_agent_wakes_returns_only_active_bound_wakes_and_ignores_history() {
    let dir = crate::test_support::TestTempDir::new("live-leased-wakes");
    let path = dir.path().join("state.db");
    let store = DurableKernelStateStore::open(path.clone()).unwrap();

    let sample_wake = |id: &str, state: &str| AgentWake {
        id: id.into(),
        task_id: format!("task-{id}"),
        room_id: "room-1".into(),
        agent_id: "agent-1".into(),
        registration_id: format!("reg-{id}"),
        kind: "process".into(),
        label: id.into(),
        state: state.into(),
        created_at_ms: 1_000,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        command: Vec::new(),
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::Value::Null,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        for_a_guest: false,
    };

    {
        let db = Connection::open(&path).unwrap();
        for i in 0..50 {
            let wake = sample_wake(&format!("hist-{i}"), "fired");
            db.execute(
                "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES(?1,?2,?3,?4,?5)",
                params![
                    wake.id,
                    wake.task_id,
                    wake.room_id,
                    wake.agent_id,
                    serde_json::to_string(&wake).unwrap()
                ],
            )
            .unwrap();
        }
        for (id, state, bound) in [
            ("local-running", "running", false),
            ("leased-fired", "fired", true),
            ("leased-running", "running", true),
            ("leased-cancelling", "cancelling", true),
        ] {
            let wake = sample_wake(id, state);
            db.execute(
                "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES(?1,?2,?3,?4,?5)",
                params![
                    wake.id,
                    wake.task_id,
                    wake.room_id,
                    wake.agent_id,
                    serde_json::to_string(&wake).unwrap()
                ],
            )
            .unwrap();
            if bound {
                db.execute(
                    "INSERT INTO agent_leased_wake_bindings(id,payload) VALUES(?1,?2)",
                    params![id, "{}"],
                )
                .unwrap();
            }
        }
        let plan: Vec<String> = db
            .prepare(
                "EXPLAIN QUERY PLAN SELECT w.payload FROM agent_leased_wake_bindings b \
                 INNER JOIN agent_wakes w ON w.id = b.id \
                 WHERE json_extract(w.payload,'$.state') IN ('starting','running','cancelling') \
                 ORDER BY w.rowid",
            )
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let joined = plan.join(" | ");
        assert!(
            !joined.contains("SCAN w") && joined.contains("SEARCH w USING"),
            "expected query plan to use an index seek on agent_wakes instead of scanning historical wakes, got: {joined}"
        );
    }

    let live = store.live_leased_agent_wakes().unwrap();
    let ids: Vec<&str> = live.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, vec!["leased-running", "leased-cancelling"]);
}
