//! A lifecycle sweep over a Room with many agents keeps its cadence.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, InboxEvent, Operation, Outcome};

struct Room {
    runtime: KernelRuntimeState,
    agents: Vec<String>,
    _worktree: crate::test_support::TestWorktree,
}

fn room_with_agents(count: usize) -> Room {
    let worktree = crate::test_support::TestWorktree::new("sweep-load");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let agents: Vec<String> = (0..count)
        .map(|_| {
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(room.id(), "codex"))
                .unwrap()
                .id()
                .to_string()
        })
        .collect();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: parent.id().into(),
            prompt: "parent-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    for agent in &agents {
        let Outcome::Event(_) = store
            .agent_lifecycle(Operation::Send {
                task: "parent-turn".into(),
                prompt: "parent-turn".into(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: room.id().into(),
                    agent_id: agent.clone(),
                    source_id: parent.id().into(),
                    occurrence_id: format!("work-{agent}"),
                    kind: "message".into(),
                    payload: serde_json::json!({"message":"start"}),
                    urgent: true,
                    reply_requested: false,
                    state: "pending".into(),
                    prompt_id: None,
                    target_prompt_id: None,
                    provider_run_id: None,
                    arrived_at_ms: None,
                    attempted_at_ms: None,
                    submit_epoch: None,
                    resumed_at_ms: None,
                },
            })
            .unwrap()
        else {
            panic!("send returns the event")
        };
    }
    Room {
        runtime,
        agents,
        _worktree: worktree,
    }
}

impl Room {
    /// Full Room snapshots one lifecycle pass builds before it returns.
    async fn snapshots_in_one_pass(&self) -> usize {
        super::session::call_counts::SNAPSHOT_BUILDS.with(|count| count.set(0));
        self.runtime.sweep_agent_lifecycle().await.unwrap();
        super::session::call_counts::SNAPSHOT_BUILDS.with(|count| count.get())
    }
}

/// Each delivery projects the whole Room, which on a busy kernel takes about a second: a pass that
/// delivered every recipient's inbox itself ran past the dead-man tolerance with a few dozen agents
/// and reported the supervision sweep stalled. The pass's own work does not grow with recipients.
#[tokio::test]
async fn a_sweep_over_many_waiting_recipients_keeps_its_cost_and_still_delivers_each() {
    let one = room_with_agents(1);
    let many = room_with_agents(8);
    let alone = one.snapshots_in_one_pass().await;
    // The first Room's deliveries run apart from its pass: let them end before the next count.
    one.runtime.task_work_settled().await;
    let crowded = many.snapshots_in_one_pass().await;
    assert_eq!(
        crowded, alone,
        "a pass over 8 waiting recipients projects the Room as often as a pass over one"
    );

    // Each recipient's delivery runs in its own work and projects the Room it changed.
    super::session::call_counts::SNAPSHOT_BUILDS.with(|count| count.set(0));
    many.runtime.task_work_settled().await;
    let delivered = super::session::call_counts::SNAPSHOT_BUILDS.with(|count| count.get());
    assert!(
        delivered >= many.agents.len(),
        "every recipient's delivery still runs: {delivered} projections for {} recipients",
        many.agents.len()
    );
}

struct Backlog {
    runtime: KernelRuntimeState,
    healthy: String,
    fault: std::path::PathBuf,
    _temp: crate::test_support::TestTempDir,
    _worktree: crate::test_support::TestWorktree,
}

/// A Room whose agents each hold one Working turn the sweep can never settle — the restored
/// backlog of 20A7 (2466 old tasks of 612 agents) in miniature — plus one healthy agent whose
/// turn settles at once.
fn room_with_backlog(stalled: usize) -> Backlog {
    let temp = crate::test_support::TestTempDir::new("sweep-backlog");
    let worktree = crate::test_support::TestWorktree::new("sweep-backlog");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, _parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let mut agents: Vec<String> = (0..stalled + 1)
        .map(|_| {
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(room.id(), "codex"))
                .unwrap()
                .id()
                .to_string()
        })
        .collect();
    let healthy = agents.pop().unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    let fault = temp.path().join("task-stall");
    std::fs::write(&fault, agents.join("\n")).unwrap();
    runtime
        .owned
        .agent_wakes
        .set_task_stall_fault(fault.clone());
    for agent in agents.iter().chain([&healthy]) {
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: agent.clone(),
                prompt: format!("turn-{agent}"),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("begin returns the task");
        };
        assert_eq!(
            task.state,
            ExecutionState::Working,
            "the backlog is live work"
        );
    }
    Backlog {
        runtime,
        healthy,
        fault,
        _temp: temp,
        _worktree: worktree,
    }
}

fn did_not_settle_warnings(records: &[String]) -> Vec<&String> {
    records
        .iter()
        .filter(|record| record.contains("did not settle in time"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_that_finishes_after_the_sweep_wait_clears_its_ask_backoff() {
    let backlog = room_with_backlog(1);
    let task = backlog
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(None, None)
        .unwrap()
        .into_iter()
        .find(|task| task.agent_id != backlog.healthy)
        .unwrap();
    backlog.runtime.sweep_agent_lifecycle().await.unwrap();
    assert!(backlog
        .runtime
        .owned
        .agent_wakes
        .task_ask_held(&task.task_id, crate::session::unix_epoch_ms()));
    std::fs::remove_file(&backlog.fault).unwrap();
    backlog.runtime.task_work_settled().await;
    assert!(
        !backlog
            .runtime
            .owned
            .agent_wakes
            .task_ask_held(&task.task_id, crate::session::unix_epoch_ms()),
        "successful detached settlement must clear its earlier ask backoff"
    );
}

fn warned_tasks<'a>(records: &[&'a String]) -> Vec<&'a str> {
    records
        .iter()
        .filter_map(|record| {
            record
                .split("\"task_id\":\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
        })
        .collect()
}

/// Row 689 (20A7 11-27: 43887 warns in 50 min over a restored backlog): one pass is O(new
/// work). Its warns are bounded by its own patience however much history the kernel restored,
/// a task that did not settle is asked again on a backoff instead of every pass, and a task
/// that settles is never warned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_over_a_restored_backlog_warns_within_its_patience_and_settled_tasks_are_silent() {
    let backlog = room_with_backlog(40);
    let _capture = crate::logging::capture::start();

    backlog.runtime.sweep_agent_lifecycle().await.unwrap();
    let records = _capture.records();
    let pass_1 = did_not_settle_warnings(&records);
    // The pass's patience (20 s) waits for at most four settlements (TASK_WAIT 5 s each);
    // everything else is the next pass's work, not a warn per restored task.
    assert!(
        pass_1.len() <= 4,
        "one pass warns within its patience, not per restored task: {} warns:\n{}",
        pass_1.len(),
        records.join("\n")
    );
    // The healthy turn settled: no warn ever names it.
    assert!(
        !records
            .iter()
            .any(|record| record.contains(&backlog.healthy)),
        "a task that settles is never warned: {}",
        records.join("\n")
    );
    let asked_again = warned_tasks(&pass_1);

    // The tasks that did not settle are backed off: the next pass asks only work it never
    // asked, never the same task again.
    backlog.runtime.sweep_agent_lifecycle().await.unwrap();
    let later = _capture.records();
    let pass_2: Vec<_> = did_not_settle_warnings(&later)
        .into_iter()
        .filter(|record| !pass_1.contains(record))
        .collect();
    assert!(
        pass_2.len() <= 4,
        "the second pass also warns within its patience: {} warns",
        pass_2.len()
    );
    let rewarned = warned_tasks(&pass_2);
    assert!(
        asked_again.iter().all(|task| !rewarned.contains(task)),
        "a task that did not settle is not asked again next pass: {asked_again:?} vs {rewarned:?}"
    );

    // End the fault so the held settlements finish and the test leaves nothing behind.
    std::fs::remove_file(&backlog.fault).unwrap();
    backlog.runtime.task_work_settled().await;
}

/// The task where the newest walk meets its reserve was never offered yet.
/// Three slow newer tasks must not hide the only terminal reconciliation: a cancellation whose
/// outcome is not recorded (a finished task owing only its outcome is the publisher's, row 816).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_oldest_reserve_reaches_the_task_at_the_newest_walk_cutoff() {
    let backlog = room_with_backlog(3);
    let store = &backlog.runtime.owned.durable_state_store;
    let tasks = store.agent_tasks_to_sweep().unwrap();
    let healthy = tasks
        .iter()
        .find(|task| task.agent_id == backlog.healthy)
        .unwrap();
    store
        .agent_lifecycle(Operation::CancelTask {
            task: healthy.task_id.clone(),
            owner: healthy.owner_user_id.clone(),
            revision: healthy.revision,
        })
        .unwrap();
    // Make the three held tasks strictly newer than the terminal task.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    for task in tasks.iter().filter(|task| task.agent_id != backlog.healthy) {
        store
            .agent_lifecycle(Operation::Progress {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                receipt: format!("new-work-{}", task.task_id),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    assert!(!store.agent_task_terminal_recorded(healthy).unwrap());
    backlog.runtime.sweep_agent_lifecycle().await.unwrap();
    // The pass starts the cancellation's reconciliation as its own work. Always release the held
    // workers before asserting, including on RED.
    std::fs::remove_file(&backlog.fault).unwrap();
    backlog.runtime.task_work_settled().await;
    let recorded = store.agent_task_terminal_recorded(healthy).unwrap();
    assert!(
        recorded,
        "the oldest reserved wait skipped the task at the cutoff"
    );
}

fn row3389_due_timer(
    room: &str,
    agent: &str,
    task_id: &str,
    id: &str,
    next_due_ms: u64,
    verified_at_ms: u64,
) -> crate::durable_state::agent_lifecycle::AgentWake {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "task_id": task_id,
        "room_id": room,
        "agent_id": agent,
        "registration_id": format!("completion-{id}"),
        "kind": "timer",
        "label": id,
        "state": "scheduled",
        "created_at_ms": crate::session::unix_epoch_ms().saturating_sub(5_000),
        "verified_at_ms": verified_at_ms,
        "next_due_ms": next_due_ms,
        "interval_ms": null,
        "command": [],
        "match_text": null,
        "matched_at_ms": null,
        "pid": null,
        "exit_code": null,
        "fire_count": 0,
        "missed_fires": 0,
        "last_fired_at_ms": null,
        "last_sequence": null,
        "last_delivery": null,
        "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null,
        "alerted_sequence": null
    }))
    .unwrap()
}

fn spawn_child_under(
    runtime: &KernelRuntimeState,
    room: &str,
    parent_id: &str,
) -> crate::agent::AgentInstance {
    let mut sessions = runtime.owned.session_store.write();
    runtime
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(room, "dev-stub").with_parent_agent_id(parent_id),
            &mut sessions,
        )
        .unwrap()
}

/// Row 3389 (c): `tick_agent_deadlines` must store the parent's `child_time_limit_ended` notice
/// durably in line and deliver it in the background, never waiting inline on `deliver_agent_inbox`
/// while holding `agent_deadline_edit`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_deadline_cleanup_does_not_block_on_parent_inbox_delivery() {
    let worktree = crate::test_support::TestWorktree::new("row3389-deadline-notice-bg");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let child = spawn_child_under(&runtime, room.id(), parent.id());
    let now = crate::session::unix_epoch_ms();
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: room.id().into(),
            agent: child.id().into(),
            deadline: Some(now.saturating_sub(2_000)),
        })
        .unwrap();

    // Gate parent inbox delivery so inline delivery would block `tick_agent_deadlines`.
    let (reached, release) = runtime.in_flight_inbox_deliveries.pause_next_attempt(None);

    let ticked = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        runtime.tick_agent_deadlines(now),
    )
    .await;

    // Wait briefly for the background delivery task to hit the gate, then release it cleanly.
    let reached_seq = tokio::time::timeout(std::time::Duration::from_secs(2), reached).await;
    let _ = release.send(());
    runtime.task_work_settled().await;

    assert!(
        ticked.is_ok(),
        "tick_agent_deadlines must not wait inline on parent inbox delivery"
    );
    ticked.unwrap().unwrap();
    assert!(
        reached_seq.is_ok(),
        "background delivery for parent limit-ended notice must still run"
    );
    let inbox = store.agent_inbox(room.id(), parent.id(), 0).unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|e| e.kind == "child_time_limit_ended")
            .count(),
        1,
        "parent must receive exactly one durable child_time_limit_ended event"
    );
}

/// Row 3389 (b): with many Rooms, a burst of 25 urgent messages and blocked child tasks, the
/// lifecycle sweep must not wait inline on `deliver_agent_inbox` inside `"the owner decision of task ..."`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_sweep_owner_decision_does_not_block_on_inline_inbox_delivery() {
    let worktree = crate::test_support::TestWorktree::new("row3389-owner-decision-burst");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let mut base_rooms = Vec::new();
    for i in 0..25 {
        let (room, parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        base_rooms.push((
            room.id().to_string(),
            room.owner_user_id().to_string(),
            parent.id().to_string(),
            format!("turn-{i}"),
        ));
    }
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        4,
    )
    .runtime_state();
    let mut rooms_and_parents = Vec::new();
    for (room_id, owner_id, parent_id, turn_id) in base_rooms {
        let child = spawn_child_under(&runtime, &room_id, &parent_id);
        rooms_and_parents.push((
            room_id,
            owner_id,
            parent_id,
            child.id().to_string(),
            turn_id,
        ));
    }
    let store = &runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    for (room_id, owner_id, parent_id, child_id, turn_id) in &rooms_and_parents {
        let Outcome::Task(parent_task) = store
            .agent_lifecycle(Operation::Begin {
                owner: owner_id.clone(),
                room: room_id.clone(),
                agent: parent_id.clone(),
                prompt: format!("parent-{turn_id}"),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("begin parent");
        };
        let _ = store
            .agent_lifecycle(Operation::Send {
                task: parent_task.task_id.clone(),
                prompt: parent_task.prompt_id.clone(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: room_id.clone(),
                    agent_id: child_id.clone(),
                    source_id: parent_id.clone(),
                    occurrence_id: format!("urgent-{turn_id}"),
                    kind: "message".into(),
                    payload: serde_json::json!({"message": "go"}),
                    urgent: true,
                    reply_requested: false,
                    state: "pending".into(),
                    prompt_id: None,
                    target_prompt_id: None,
                    provider_run_id: None,
                    arrived_at_ms: None,
                    attempted_at_ms: None,
                    submit_epoch: None,
                    resumed_at_ms: None,
                },
            })
            .unwrap();
        let Outcome::Task(child_task) = store
            .agent_lifecycle(Operation::Begin {
                owner: owner_id.clone(),
                room: room_id.clone(),
                agent: child_id.clone(),
                prompt: format!("child-{turn_id}"),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("begin child");
        };
        store
            .agent_lifecycle(Operation::Block {
                task: child_task.task_id,
                prompt: child_task.prompt_id,
                reason: "blocked child waiting on parent".into(),
            })
            .unwrap();
    }

    // Pause the next inbox delivery attempt to simulate a slow turn start during a 25-message burst.
    let (_reached, release) = runtime.in_flight_inbox_deliveries.pause_next_attempt(None);

    let swept = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        runtime.sweep_agent_lifecycle(),
    )
    .await;
    let _ = release.send(());
    runtime.task_work_settled().await;

    assert!(
        swept.is_ok(),
        "lifecycle sweep must not block inline on deliver_agent_inbox inside owner decision handling (step={:?})",
        runtime.owned.agent_wakes.sweep_step.current()
    );
    swept.unwrap().unwrap();
}

/// Row 3389 (b): a new owner-decision card tells its holding agent via `deliver_agent_inbox` in
/// the background (never twice inline), and records exactly one `child_decision` event even when
/// the sweep runs again after an initial delivery cannot complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_owner_decision_holder_told_once_in_background_and_retried_by_sweep() {
    let worktree = crate::test_support::TestWorktree::new("row3389-decision-once");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let child = spawn_child_under(&runtime, room.id(), parent.id());
    let now = crate::session::unix_epoch_ms();
    let store = &runtime.owned.durable_state_store;
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: child.id().into(),
            prompt: "child-question-turn".into(),
            run: None,
            now,
        })
        .unwrap()
    else {
        panic!("begin child");
    };
    // Mark as an owner question so `ensure_task_owner_interaction` raises a card held by `parent`.
    let Outcome::Task(question_task) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: child_task.task_id,
            prompt: child_task.prompt_id,
            reason: "Which release branch should I use?".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!("question task");
    };

    // Gate the holder's inbox delivery so inline announcement would stall `ensure_task_owner_interaction`.
    let (reached, release) = runtime.in_flight_inbox_deliveries.pause_next_attempt(None);

    let ensured = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        runtime.ensure_task_owner_interaction(question_task),
    )
    .await;
    let reached_seq = tokio::time::timeout(std::time::Duration::from_secs(2), reached).await;
    let _ = release.send(());
    runtime.task_work_settled().await;

    assert!(
        ensured.is_ok(),
        "ensure_task_owner_interaction must not block inline waiting for holder inbox delivery"
    );
    ensured.unwrap().unwrap();
    assert!(
        reached_seq.is_ok(),
        "holder inbox delivery must still be started in the background"
    );

    // A second sweep pass must not create a second `child_decision` event for the same tenure.
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.task_work_settled().await;
    let decision_events: Vec<_> = store
        .agent_inbox(room.id(), parent.id(), 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "child_decision")
        .collect();
    assert_eq!(
        decision_events.len(),
        1,
        "holder must be told of the card exactly once: {decision_events:?}"
    );
}

/// Row 3389 (a): a slow or blocked `publish_changed_agent_trees` pass (gated on `session_store`
/// contention) must never stop the wake scheduler from reaching `"the wake tick"` and advancing
/// `scheduler_tick_ms`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_wake_scheduler_ticks_while_agent_tree_publication_is_blocked() {
    let worktree = crate::test_support::TestWorktree::new("row3389-tree-pub-block");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let _child = spawn_child_under(&runtime, room.id(), parent.id());
    // Hold `session_store.write()` so `publish_changed_agent_trees` blocks on its first read.
    let held_session_write = runtime.owned.session_store.write();

    let scheduler = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime.run_agent_wake_scheduler().await;
        }
    });

    let ticked = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if runtime
                .owned
                .agent_wakes
                .scheduler_tick_ms
                .load(std::sync::atomic::Ordering::Acquire)
                > 0
            {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;

    scheduler.abort();
    drop(held_session_write);
    assert!(
        ticked.is_ok(),
        "wake scheduler must reach the wake tick even while agent tree publication blocks (step={:?})",
        runtime.owned.agent_wakes.scheduler_step.current()
    );
}

/// Row 3389 invariant: an ended deadline still comes before a due wake in the same round, and
/// `fire_one` itself refuses to fire a wake whose agent's deadline has already expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_expired_deadline_never_lets_due_wake_fire_in_same_round() {
    let worktree = crate::test_support::TestWorktree::new("row3389-deadline-fence");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let now = crate::session::unix_epoch_ms();
    let store = &runtime.owned.durable_state_store;
    let Outcome::Task(task) = store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "turn-deadline-fence".into(),
            run: None,
            now,
        })
        .unwrap()
    else {
        panic!("begin returns task");
    };
    store
        .agent_lifecycle(Operation::SetDeadline {
            room: room.id().into(),
            agent: agent.id().into(),
            deadline: Some(now.saturating_sub(2_000)),
        })
        .unwrap();
    let timer = row3389_due_timer(
        room.id(),
        agent.id(),
        &task.task_id,
        "wake-row3389-after-deadline",
        now.saturating_sub(1_000),
        now.saturating_sub(3_000),
    );
    store
        .agent_lifecycle(Operation::CreateWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: timer,
        })
        .unwrap();

    // Even if `tick_timer_wakes` runs directly (e.g. sweep rescue before `tick_agent_deadlines`),
    // the expired deadline must never let the due wake fire.
    runtime.tick_timer_wakes(now, true).unwrap();
    let wake = store
        .agent_wake("wake-row3389-after-deadline")
        .unwrap()
        .unwrap();
    assert_ne!(
        wake.state, "fired",
        "a wake whose agent's deadline has already expired must never fire: {wake:?}"
    );
    assert!(
        store
            .agent_inbox(room.id(), agent.id(), 0)
            .unwrap()
            .is_empty(),
        "no inbox event may be committed for a wake after its agent's deadline expired"
    );

    // Running deadline cleanup in the same round retires the wake cleanly.
    runtime.tick_agent_deadlines(now).await.unwrap();
    runtime.tick_agent_wakes(now, true).await.unwrap();
    let wake_after = store
        .agent_wake("wake-row3389-after-deadline")
        .unwrap()
        .unwrap();
    assert_eq!(
        wake_after.state, "cancelled",
        "deadline cleanup must retire the wake: {wake_after:?}"
    );
    assert_eq!(
        wake_after.fire_count, 0,
        "expired deadline wake must never fire: {wake_after:?}"
    );
    let inbox_after = store.agent_inbox(room.id(), agent.id(), 0).unwrap();
    assert!(
        !inbox_after
            .iter()
            .any(|e| e.kind == "timer_fired" || e.kind == "source_completed"),
        "wake must never fire after deadline cleanup + wake tick in the same round: {inbox_after:?}"
    );
}

#[derive(Debug)]
struct SeedHistWakeOp {
    room: String,
    agent: String,
    done: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

impl crate::durable_state::DurableWriterCustomOp for SeedHistWakeOp {
    fn execute(
        self: Box<Self>,
        connection: &mut rusqlite::Connection,
        _health: &crate::durable_state::DurableWriterHealth,
    ) -> bool {
        connection
            .execute(
                "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES('wake-hist-timer','task-hist',?1,?2,'{\"id\":\"wake-hist-timer\",\"kind\":\"timer\",\"state\":\"fired\"}')",
                rusqlite::params![self.room, self.agent],
            )
            .unwrap();
        if let Some(tx) = self.done.lock().unwrap().take() {
            let _ = tx.send(());
        }
        false
    }
}

/// Row 3389 (d): `tick_interaction_wakes` must query only armed interaction wakes by index,
/// never scanning historical or non-interaction rows in `agent_wakes`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row3389_tick_interaction_wakes_reads_only_armed_interaction_wakes() {
    let worktree = crate::test_support::TestWorktree::new("row3389-interaction-wakes-index");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let now = crate::session::unix_epoch_ms();
    let store = &runtime.owned.durable_state_store;
    // Insert a historical non-interaction row whose payload is unreadable if scanned; an indexed
    // query restricted to armed interaction wakes must never touch it.
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    store
        .enqueue_custom_write(Box::new(SeedHistWakeOp {
            room: room.id().to_string(),
            agent: agent.id().to_string(),
            done: std::sync::Mutex::new(Some(done_tx)),
        }))
        .unwrap();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("seeded historical wake");
    let result = runtime.tick_interaction_wakes(now);
    assert!(
        result.is_ok(),
        "tick_interaction_wakes must not scan or decode historical non-interaction wakes: {result:?}"
    );
}
