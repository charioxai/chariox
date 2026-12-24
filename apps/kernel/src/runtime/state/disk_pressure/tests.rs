use super::*;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

#[tokio::test]
async fn a_live_agent_can_first_use_its_temp_root_after_a_sweep() {
    crate::test_support::isolated_env_test!();
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let environment = crate::agent_temp::environment(room.id(), agent.id());
    let path = PathBuf::from(&environment[0].1);
    std::fs::write(path.join("stale"), b"disposable").unwrap();
    KernelRuntimeState::trim_temp(Duration::ZERO);
    assert!(
        !path.join("stale").exists(),
        "live agents' idle contents are trimmed"
    );
    let first = std::fs::File::create(path.join("first-later-use"));
    assert!(
        first.is_ok(),
        "a live agent's inherited TMPDIR was removed: {first:?}"
    );
}

/// A room whose agent holds `megabytes` of fresh scratch and is busy with its
/// own work, so any prompt the kernel sent it would queue behind that work.
fn busy_holder(state: &KernelRuntimeState, index: usize, megabytes: u64) -> (String, String) {
    let room = state.owned.session_store.list_all_sessions().remove(index);
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let environment = crate::agent_temp::environment(room.id(), agent.id());
    let mut file = std::fs::File::create(PathBuf::from(&environment[0].1).join("output")).unwrap();
    use std::io::Write;
    let chunk = vec![1; MIB as usize];
    for _ in 0..megabytes {
        file.write_all(&chunk).unwrap();
    }
    let busy = crate::session::PromptQueueItem::new(
        format!("busy-{index}"),
        "test",
        agent.id(),
        "current work",
        crate::session::PromptStatus::Running,
    );
    state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&room, busy, false)
        .unwrap();
    (room.id().to_string(), agent.id().to_string())
}

fn queued_prompts(state: &KernelRuntimeState, room: &str, agent: &str) -> usize {
    let session = state.owned.session_store.get_session(room).unwrap();
    state
        .owned
        .prompt_state_owner
        .state_parts(&session, agent)
        .1
        .len()
}

/// Owner decision 2026-11-09: a full disk is never put to an agent as a prompt.
/// The biggest holders sit well above the old 64 MiB threshold on a volume
/// below its floor, and the trim has nothing to free.
#[tokio::test]
async fn a_volume_below_its_floor_sends_no_prompt_to_any_agent() {
    crate::test_support::isolated_env_test!();
    let mut state = crate::test_support::allocation::runtime_with_rooms(3);
    state.disk_volume_probe = Some(|_| Some((1, GIB, 10 * GIB)));
    let holders: Vec<_> = (0..3)
        .map(|index| busy_holder(&state, index, 96 - index as u64 * 8))
        .collect();
    let mut pace = Pace::default();
    state.tend_disk(&mut pace).await;
    state.tend_disk(&mut Pace::default()).await;
    for (room, agent) in &holders {
        assert_eq!(
            queued_prompts(&state, room, agent),
            0,
            "the kernel must not ask an agent to free disk"
        );
        assert!(
            state
                .owned
                .durable_state_store
                .agent_tasks(Some(room), Some(agent))
                .unwrap()
                .is_empty(),
            "no task is admitted for a disk notice"
        );
    }
}

/// The kernel's own work stays: scratch nothing wrote for the idle window goes,
/// with and without pressure, and what was just written stays.
#[tokio::test]
async fn idle_scratch_is_still_trimmed_with_and_without_pressure() {
    crate::test_support::isolated_env_test!();
    let mut state = crate::test_support::allocation::runtime_with_rooms(2);
    let scratch = |index: usize| {
        let room = state.owned.session_store.list_all_sessions().remove(index);
        let agent = state
            .owned
            .agent_store
            .get_session_agents(room.id())
            .pop()
            .unwrap();
        let environment = crate::agent_temp::environment(room.id(), agent.id());
        let stale = PathBuf::from(&environment[0].1).join("stale");
        std::fs::write(&stale, b"disposable").unwrap();
        let file = std::fs::File::options().write(true).open(&stale).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
            .unwrap();
        let fresh = stale.with_file_name("fresh");
        std::fs::write(&fresh, b"just written").unwrap();
        (stale, fresh)
    };
    let (calm_stale, calm_fresh) = scratch(0);
    state.tend_disk(&mut Pace::default()).await;
    assert!(
        !calm_stale.exists(),
        "the periodic trim removes idle scratch"
    );
    assert!(calm_fresh.exists(), "fresh scratch stays");
    state.disk_volume_probe = Some(|_| Some((1, GIB, 10 * GIB)));
    let (pressed_stale, pressed_fresh) = scratch(1);
    state.tend_disk(&mut Pace::default()).await;
    assert!(
        !pressed_stale.exists(),
        "the trim under pressure removes idle scratch"
    );
    assert!(pressed_fresh.exists(), "fresh scratch stays under pressure");
}

/// Collects the messages of warnings logged on the current thread.
#[derive(Clone, Default)]
struct Warnings(Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        if *event.metadata().level() == tracing::Level::WARN {
            self.0.lock().unwrap().push(message.0);
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// A volume below its floor that the trim cannot help leaves one log line,
/// at most once a minute, and no line while the trim still frees something.
#[tokio::test]
async fn a_volume_below_its_floor_that_the_trim_cannot_help_is_logged_once_a_minute() {
    crate::test_support::isolated_env_test!();
    let mut state = crate::test_support::allocation::runtime_with_rooms(1);
    state.disk_volume_probe = Some(|_| Some((1, GIB, 10 * GIB)));
    let warnings = Warnings::default();
    let _logging = tracing::subscriber::set_default(warnings.clone());
    let lines = || {
        warnings
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("free-space floor"))
            .count()
    };
    let (room, agent) = busy_holder(&state, 0, 1);
    let mut pace = Pace::default();
    state.tend_disk(&mut pace).await;
    state.tend_disk(&mut pace).await;
    assert_eq!(lines(), 1, "one line, however often the disk is checked");
    pace.logged = Instant::now().checked_sub(LOG_EVERY + Duration::from_secs(1));
    state.tend_disk(&mut pace).await;
    assert_eq!(lines(), 2, "a minute later the volume is logged again");
    let environment = crate::agent_temp::environment(&room, &agent);
    let stale = PathBuf::from(&environment[0].1).join("stale");
    std::fs::write(&stale, b"disposable").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
        .unwrap();
    pace.logged = Instant::now().checked_sub(LOG_EVERY + Duration::from_secs(1));
    state.tend_disk(&mut pace).await;
    assert!(!stale.exists());
    assert_eq!(lines(), 2, "no line when the trim freed something");
}

#[allow(clippy::too_many_arguments)]
fn insert_task_row(
    db: &rusqlite::Connection,
    room_id: &str,
    agent_id: &str,
    task_id: &str,
    state: &str,
    reason: &str,
    last_progress_at_ms: u64,
    terminal_outcome_recorded: i32,
    obligations: serde_json::Value,
) {
    let payload = serde_json::json!({
        "task_id": task_id,
        "room_id": room_id,
        "owner_user_id": "owner-1",
        "agent_id": agent_id,
        "prompt_id": task_id,
        "provider_run_id": "run-1",
        "revision": 2,
        "blocked_revision": 0,
        "state": state,
        "reason": reason,
        "obligations": obligations,
        "wait": null,
        "last_progress_at_ms": last_progress_at_ms,
        "correction_used": false,
        "pending_prompt_id": null,
    });
    db.execute(
        "INSERT INTO agent_tasks(task_id,room_id,agent_id,prompt_id,payload,terminal_outcome_recorded) VALUES(?1,?2,?3,?4,?5,?6)",
        rusqlite::params![
            task_id,
            room_id,
            agent_id,
            task_id,
            payload.to_string(),
            terminal_outcome_recorded
        ],
    )
    .unwrap();
}

fn insert_registration_row(
    db: &rusqlite::Connection,
    id: &str,
    task_id: &str,
    source_id: &str,
    obligation_id: Option<&str>,
    live: bool,
    peer: bool,
) {
    let reg_payload = serde_json::json!({
        "id": id,
        "task_id": task_id,
        "source_id": source_id,
        "obligation_id": obligation_id,
        "source_cursor": 0,
        "live": live,
        "peer": peer,
    });
    db.execute(
        "INSERT INTO agent_registrations(id,task_id,payload) VALUES(?1,?2,?3)",
        rusqlite::params![id, task_id, reg_payload.to_string()],
    )
    .unwrap();
}

#[tokio::test]
async fn disk_maintenance_compacts_old_settled_agent_tasks_and_records_db_gauges() {
    crate::test_support::isolated_env_test!();
    let state = crate::test_support::allocation::runtime_with_rooms(2);
    let mut rooms = state.owned.session_store.list_all_sessions();
    let room = rooms.remove(0);
    let stopped_room = rooms.remove(0);
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let stopped_agent = state
        .owned
        .agent_store
        .get_session_agents(stopped_room.id())
        .pop()
        .unwrap();
    let store = state.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    let old_ms = now.saturating_sub(3 * 24 * 60 * 60 * 1000);
    let recent_ms = now.saturating_sub(60 * 60 * 1000);
    let db = rusqlite::Connection::open(store.path()).unwrap();
    db.execute_batch("BEGIN").unwrap();
    for index in 0..80 {
        let task_id = format!("old-settled-{index}");
        insert_task_row(
            &db,
            room.id(),
            agent.id(),
            &task_id,
            "done",
            &"x".repeat(4096),
            old_ms + index as u64,
            1,
            serde_json::json!([{
                "id": format!("ob-{index}"),
                "kind": "delegate",
                "resource_id": format!("child-{index}"),
                "completion_task_id": format!("child-task-{index}"),
                "status": "satisfied",
                "dispatch_state": "accepted",
            }]),
        );
        insert_registration_row(
            &db,
            &format!("reg-{index}"),
            &task_id,
            &format!("child-task-{index}"),
            Some(&format!("ob-{index}")),
            false,
            false,
        );
    }
    insert_task_row(
        &db,
        room.id(),
        agent.id(),
        "recent-settled",
        "done",
        "done recently",
        recent_ms,
        1,
        serde_json::json!([{
            "id": "ob-recent",
            "kind": "reply",
            "resource_id": "msg-1",
            "completion_task_id": null,
            "status": "satisfied",
            "dispatch_state": "accepted",
        }]),
    );
    insert_task_row(
        &db,
        room.id(),
        agent.id(),
        "active-working",
        "working",
        "still running",
        old_ms,
        0,
        serde_json::json!([{
            "id": "ob-active",
            "kind": "delegate",
            "resource_id": "child-active",
            "completion_task_id": "child-task-active",
            "status": "open",
            "dispatch_state": "accepted",
        }]),
    );
    insert_registration_row(
        &db,
        "reg-active",
        "active-working",
        "child-task-active",
        Some("ob-active"),
        true,
        false,
    );
    insert_task_row(
        &db,
        room.id(),
        agent.id(),
        "old-pinned-open-obligation",
        "done",
        "holds a live timer plus old closed obligations",
        old_ms,
        1,
        serde_json::json!([
            {
                "id": "ob-live-timer",
                "kind": "timer",
                "resource_id": "timer-1",
                "completion_task_id": null,
                "status": "open",
                "dispatch_state": "accepted",
            },
            {
                "id": "ob-closed-1",
                "kind": "delegate",
                "resource_id": "child-closed-1",
                "completion_task_id": "child-task-closed-1",
                "status": "satisfied",
                "dispatch_state": "accepted",
            },
            {
                "id": "ob-closed-2",
                "kind": "delegate",
                "resource_id": "child-closed-2",
                "completion_task_id": "child-task-closed-2",
                "status": "cancelled",
                "dispatch_state": "accepted",
            }
        ]),
    );
    insert_registration_row(
        &db,
        "reg-live-timer",
        "old-pinned-open-obligation",
        "timer-1",
        Some("ob-live-timer"),
        true,
        false,
    );
    insert_registration_row(
        &db,
        "reg-closed-1",
        "old-pinned-open-obligation",
        "child-task-closed-1",
        Some("ob-closed-1"),
        false,
        false,
    );
    insert_task_row(
        &db,
        room.id(),
        agent.id(),
        "old-unrecorded-cancelled",
        "cancelled",
        "needs terminal outcome recording",
        old_ms,
        0,
        serde_json::json!([]),
    );
    insert_task_row(
        &db,
        stopped_room.id(),
        stopped_agent.id(),
        "old-owner-stopped-latest",
        "cancelled",
        "Stopped by you",
        old_ms,
        1,
        serde_json::json!([]),
    );
    db.execute_batch("COMMIT").unwrap();
    let pages_before: i64 = db
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    drop(db);

    let captured = crate::logging::capture::start();
    let mut pace = Pace::default();
    state.tend_disk(&mut pace).await;

    let remaining = store
        .agent_tasks(Some(room.id()), Some(agent.id()))
        .unwrap();
    let remaining_ids: Vec<&str> = remaining.iter().map(|t| t.task_id.as_str()).collect();
    assert_eq!(
        remaining_ids,
        vec![
            "recent-settled",
            "active-working",
            "old-pinned-open-obligation",
            "old-unrecorded-cancelled",
        ],
        "maintenance pass must prune all 80 old settled tasks while preserving active, recent, open-obligation, and unrecorded tasks"
    );
    let pinned = remaining
        .iter()
        .find(|t| t.task_id == "old-pinned-open-obligation")
        .unwrap();
    assert_eq!(
        pinned
            .obligations
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ob-live-timer"],
        "closed obligations on an old finished task must be compacted while open obligations stay"
    );
    let stopped_remaining = store
        .agent_tasks(Some(stopped_room.id()), Some(stopped_agent.id()))
        .unwrap();
    assert_eq!(
        stopped_remaining
            .iter()
            .map(|t| t.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["old-owner-stopped-latest"],
        "latest owner-stopped task must stay so owner stop state is not forgotten"
    );

    let db = rusqlite::Connection::open(store.path()).unwrap();
    let remaining_regs: i64 = db
        .query_row("SELECT COUNT(*) FROM agent_registrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        remaining_regs, 2,
        "dead registrations must be pruned while the 2 live registrations stay"
    );
    let pages_after: i64 = db
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    assert!(
        pages_after < pages_before,
        "incremental vacuum must shrink page_count after pruning (before={pages_before}, after={pages_after})"
    );

    let gauge_log = captured
        .records()
        .into_iter()
        .filter_map(|line| {
            let rest = line.strip_prefix("durable_state.maintenance ")?;
            let json_start = rest.find('{')?;
            serde_json::from_str::<serde_json::Value>(&rest[json_start..]).ok()
        })
        .find(|fields| fields.get("db_bytes").is_some());
    let gauge_log = gauge_log.expect(
        "maintenance must emit structured durable_state.maintenance DB size and row-count gauges",
    );
    assert_eq!(gauge_log["pruned_tasks"], 80);
    assert_eq!(gauge_log["pruned_obligations"], 82);
    assert_eq!(gauge_log["pruned_registrations"], 81);
    assert!(
        gauge_log["reclaimed_pages"].as_u64().unwrap_or(0) >= 50,
        "incremental vacuum must drain all reclaimed pages, not just 1: {gauge_log}"
    );
    assert_eq!(
        gauge_log["freelist_pages"], 0,
        "freelist pages must be drained after bounded incremental vacuum: {gauge_log}"
    );
    assert!(gauge_log["db_bytes"].as_u64().unwrap_or(0) > 0);
    assert!(gauge_log["page_size"].as_u64().unwrap_or(0) > 0);
    assert!(gauge_log["page_count"].as_u64().unwrap_or(0) > 0);
    assert!(gauge_log
        .get("freelist_pages")
        .and_then(|v| v.as_u64())
        .is_some());
    assert_eq!(gauge_log["agent_tasks_total"], 5);
    assert_eq!(gauge_log["agent_tasks_active"], 1);
    assert_eq!(gauge_log["agent_obligations_open"], 2);
    assert_eq!(gauge_log["agent_obligations_closed"], 1);
    assert_eq!(gauge_log["agent_registrations_total"], 2);
    assert_eq!(gauge_log["agent_registrations_live"], 2);
    assert_eq!(gauge_log["agent_registrations_closed"], 0);
}

#[tokio::test]
async fn disk_maintenance_caps_recent_settled_tasks_per_agent() {
    crate::test_support::isolated_env_test!();
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.owned.session_store.list_all_sessions().pop().unwrap();
    let agent = state
        .owned
        .agent_store
        .get_session_agents(room.id())
        .pop()
        .unwrap();
    let store = state.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    let db = rusqlite::Connection::open(store.path()).unwrap();
    db.execute_batch("BEGIN").unwrap();
    for index in 0..90 {
        let task_id = format!("recent-burst-{index:03}");
        insert_task_row(
            &db,
            room.id(),
            agent.id(),
            &task_id,
            "done",
            "recent burst task",
            now.saturating_sub(60_000) + index as u64,
            1,
            serde_json::json!([]),
        );
    }
    db.execute_batch("COMMIT").unwrap();
    drop(db);

    let mut pace = Pace::default();
    state.tend_disk(&mut pace).await;

    let remaining = store
        .agent_tasks(Some(room.id()), Some(agent.id()))
        .unwrap();
    assert_eq!(
        remaining.len(),
        64,
        "recent settled tasks beyond the per-agent retention cap must be pruned"
    );
    assert_eq!(remaining.first().unwrap().task_id, "recent-burst-026");
    assert_eq!(remaining.last().unwrap().task_id, "recent-burst-089");
}

#[tokio::test]
async fn sustained_disk_pressure_with_zero_reclaim_does_not_hammer_storage_maintenance() {
    crate::test_support::isolated_env_test!();
    let mut state = crate::test_support::allocation::runtime_with_rooms(1);
    state.disk_volume_probe = Some(|_| Some((1, GIB, 10 * GIB)));
    let captured = crate::logging::capture::start();
    let mut pace = Pace::default();
    for _ in 0..5 {
        state.tend_disk(&mut pace).await;
    }
    let maintenance_logs = captured
        .records()
        .into_iter()
        .filter(|line| line.starts_with("durable_state.maintenance "))
        .count();
    assert_eq!(
        maintenance_logs, 1,
        "sustained disk pressure with zero reclaimed bytes must not run storage maintenance on every 5s tick"
    );
}

#[tokio::test]
async fn row1435_unchanged_idle_durable_store_skips_repeated_storage_maintenance() {
    crate::test_support::isolated_env_test!();
    let mut state = crate::test_support::allocation::runtime_with_rooms(1);
    // Healthy volume (free 100 GiB well above 10 GiB floor).
    state.disk_volume_probe = Some(|_| Some((1, 100 * GIB, 10 * GIB)));
    let captured = crate::logging::capture::start();
    let mut pace = Pace::default();

    // First pass runs initial maintenance and records the DB/WAL file fingerprint.
    state.tend_disk(&mut pace).await;
    assert_eq!(
        captured
            .records()
            .into_iter()
            .filter(|line| line.starts_with("durable_state.maintenance "))
            .count(),
        1
    );

    // Even once the idle compaction interval elapses, an unchanged DB/WAL after a
    // zero-reclaim pass must skip running SQLite storage maintenance again.
    pace.storage_compacted = Some(Instant::now() - STORAGE_COMPACT_EVERY - Duration::from_secs(5));
    state.tend_disk(&mut pace).await;
    assert_eq!(
        captured
            .records()
            .into_iter()
            .filter(|line| line.starts_with("durable_state.maintenance "))
            .count(),
        1,
        "idle unchanged durable store must skip redundant SQLite storage maintenance"
    );

    let count = || {
        captured
            .records()
            .into_iter()
            .filter(|line| line.starts_with("durable_state.maintenance "))
            .count()
    };
    let db = rusqlite::Connection::open(state.durable_state_store().path()).unwrap();
    db.execute_batch("CREATE TABLE idle_check (val INTEGER)")
        .unwrap();
    pace.storage_compacted = None;
    state.tend_disk(&mut pace).await;
    assert_eq!(
        count(),
        2,
        "a real database write invalidates the idle result"
    );

    pace.last_idle.as_mut().unwrap().0 = Instant::now() - IDLE_RECHECK;
    pace.storage_compacted = None;
    state.tend_disk(&mut pace).await;
    assert_eq!(count(), 3, "time-based retention is still checked");

    state.disk_volume_probe = Some(|_| Some((1, GIB, 10 * GIB)));
    pace.storage_compacted = None;
    state.tend_disk(&mut pace).await;
    assert_eq!(count(), 4, "new disk pressure overrides an unchanged store");
}

#[test]
fn disk_maintenance_idle_check_interval_is_at_least_30_seconds() {
    assert!(
        CHECK_EVERY >= Duration::from_secs(30),
        "idle disk maintenance must not spawn_blocking every 5 s (got {CHECK_EVERY:?})"
    );
}

/// Row 1935: the running kernel writes the state file anew once after texts were deleted under an
/// older version, and never on a machine where nothing of them is left.
#[tokio::test]
async fn row1935_the_running_kernel_removes_what_deleted_texts_left_in_the_state_file() {
    crate::test_support::isolated_env_test!();
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let path = state.config_snapshot().await.durable_state_path();
    let words_there =
        || String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("Zaunkoenig am Morgen");
    let mut pace = Pace::default();
    state.remove_left_words(&mut pace).await;
    assert!(pace.left_words_gone);

    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(&format!(
            "PRAGMA secure_delete=OFF;
             CREATE TABLE left_over (words TEXT);
             INSERT INTO left_over VALUES ('{}');
             DROP TABLE left_over;
             UPDATE sms_words_removed SET file_rewritten = 0;
             PRAGMA wal_checkpoint(TRUNCATE);",
            "Zaunkoenig am Morgen ".repeat(600)
        ))
        .unwrap();
    drop(connection);
    assert!(words_there());

    let mut pace = Pace::default();
    for _ in 0..=REWRITES_THAT_GIVE_WAY {
        state.remove_left_words(&mut pace).await;
    }
    assert!(pace.left_words_gone, "{:?}", pace.left_words_failed);
    assert!(!words_there());
}
