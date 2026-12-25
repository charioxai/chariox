use super::work_in_flight;
use crate::config::DaemonConfig;
use crate::runtime::router::CommandRouter;
use crate::session::{
    PromptQueueItem, PromptStatus, RuntimeInteraction, RuntimeInteractionKind,
    RuntimeInteractionLevel, RuntimeSession, WorkflowRun, WorkflowRunStatus,
};
use crate::DaemonApp;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;

fn session() -> RuntimeSession {
    RuntimeSession::new(
        "session-1",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    )
}

#[test]
fn managed_activity_counts_active_and_queued_prompt_work() {
    let mut active = session();
    active.mirror_agent_prompt_state(
        "agent-1",
        Some(PromptQueueItem::new(
            "prompt-1",
            "attachment-1",
            "agent-1",
            "work",
            PromptStatus::Running,
        )),
        VecDeque::new(),
    );
    assert_eq!(work_in_flight(0, &[active]), 1);

    let mut queued = session();
    queued.mirror_agent_prompt_state(
        "agent-1",
        None,
        VecDeque::from([PromptQueueItem::new(
            "prompt-2",
            "attachment-1",
            "agent-1",
            "later",
            PromptStatus::Queued,
        )]),
    );
    assert_eq!(work_in_flight(0, &[queued]), 1);
}

#[test]
fn managed_activity_counts_unresolved_interactions() {
    let mut session = session();
    session.add_interaction_fixture(RuntimeInteraction::new(
        "interaction-1",
        "agent-1",
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        None,
        "Approve?",
        Vec::new(),
        None,
        None,
        None,
    ));
    assert_eq!(work_in_flight(0, &[session]), 1);
}

#[test]
fn managed_activity_counts_active_and_queued_session_tasks() {
    let mut active = session();
    active.start_or_update_metaagent_task("agent-1", "active task");
    assert_eq!(work_in_flight(0, &[active]), 1);

    let mut queued = session();
    queued.enqueue_metaagent_task(crate::session::QueuedMetaagentTask::new(
        "task-1",
        "agent-1",
        "attachment-1",
        "queued task",
        Vec::new(),
    ));
    assert_eq!(work_in_flight(0, &[queued]), 1);
}

#[test]
fn active_turn_blocks_zero_until_prompt_settlement_finishes() {
    assert_eq!(work_in_flight(1, &[session()]), 1);
    assert_eq!(work_in_flight(0, &[session()]), 0);
}

#[tokio::test]
async fn same_count_projection_churn_does_not_interrupt_activity_wait() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-projection-churn")
        .expect("managed activity tracking should activate");
    let (sequence, observation, initial_transition_sequence) = runtime
        .managed_activity_report_snapshot_with_transition()
        .expect("initial activity should be durable");
    assert_eq!(observation.working_agent_count, 0);

    runtime.owned.runtime_projection_changes.record_change();
    let wait = runtime.wait_for_managed_activity_transition_after(sequence, observation);
    tokio::pin!(wait);
    tokio::select! {
        biased;
        transition = &mut wait => panic!("same-count churn returned {transition:?}"),
        _ = tokio::task::yield_now() => {}
    }

    runtime
        .owned
        .active_turns
        .start(crate::app::ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "provider-run-1".to_string(),
        ));
    runtime.record_managed_activity_transition_for_test();
    runtime.owned.runtime_projection_changes.record_change();
    let (_, latest, latest_transition_sequence) =
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .expect("real activity transition should wake")
            .expect("activity transition should remain readable");
    assert_eq!(latest.working_agent_count, 1);
    assert!(latest_transition_sequence > initial_transition_sequence);
}

#[tokio::test]
async fn rapid_busy_idle_cycle_wakes_for_later_idle_timestamp() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-rapid-wait")
        .expect("managed activity tracking should activate");
    let (sequence, initial_idle, initial_transition_sequence) = runtime
        .managed_activity_report_snapshot_with_transition()
        .expect("initial idle activity should be durable");

    std::thread::sleep(std::time::Duration::from_millis(2));
    runtime.start_active_turn_with_trace_id(
        "session-1",
        "agent-1",
        "prompt-1",
        "provider-run-1",
        "trace-1",
    );
    runtime.record_managed_activity_transition_for_test();
    runtime.owned.runtime_projection_changes.record_change();
    std::thread::sleep(std::time::Duration::from_millis(2));
    runtime.clear_prompt_activity_for_managed_activity_test("provider-run-1");

    let (_, later_idle, later_transition_sequence) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        runtime.wait_for_managed_activity_transition_after(sequence, initial_idle),
    )
    .await
    .expect("completed busy-idle cycle should wake")
    .expect("later idle observation should remain readable");
    assert_eq!(later_idle.working_agent_count, 0);
    assert!(later_idle.changed_at_ms > initial_idle.changed_at_ms);
    assert!(later_transition_sequence > initial_transition_sequence);
}

#[tokio::test]
async fn concurrent_busy_idle_callers_capture_both_edges_in_mutation_order() {
    const WAIT: std::time::Duration = std::time::Duration::from_secs(2);
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-mutation-order")
        .expect("managed activity tracking should activate");

    let (busy_arrived_tx, busy_arrived_rx) = std::sync::mpsc::sync_channel(1);
    let (release_busy_tx, release_busy_rx) = std::sync::mpsc::sync_channel(1);
    runtime.pause_next_managed_activity_record_for_test(busy_arrived_tx, release_busy_rx);

    let busy_runtime = runtime.clone();
    let (busy_done_tx, busy_done_rx) = std::sync::mpsc::sync_channel(1);
    let busy = std::thread::spawn(move || {
        busy_runtime.start_active_turn_with_trace_id(
            "session-1",
            "agent-1",
            "prompt-1",
            "provider-run-1",
            "trace-1",
        );
        busy_done_tx
            .send(())
            .expect("busy completion receiver should remain available");
    });
    busy_arrived_rx
        .recv_timeout(WAIT)
        .expect("busy caller should pause after its actual mutation");

    let (idle_attempted_tx, idle_attempted_rx) = std::sync::mpsc::sync_channel(1);
    let (idle_acquired_tx, idle_acquired_rx) = std::sync::mpsc::sync_channel(1);
    runtime.probe_next_managed_activity_lock_for_test(idle_attempted_tx, idle_acquired_tx);
    let idle_runtime = runtime.clone();
    let (idle_done_tx, idle_done_rx) = std::sync::mpsc::sync_channel(1);
    let idle = std::thread::spawn(move || {
        idle_runtime.clear_prompt_activity_for_managed_activity_test("provider-run-1");
        idle_done_tx
            .send(())
            .expect("idle completion receiver should remain available");
    });
    idle_attempted_rx
        .recv_timeout(WAIT)
        .expect("idle caller should reach the actual mutation lock");
    assert!(matches!(
        idle_acquired_rx.recv_timeout(std::time::Duration::from_millis(50)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    assert!(runtime.owned.active_turns.get("provider-run-1").is_some());

    release_busy_tx
        .send(())
        .expect("paused busy capture should still be waiting");
    busy_done_rx
        .recv_timeout(WAIT)
        .expect("busy caller should finish after release");
    busy.join().expect("busy caller should finish");
    idle_acquired_rx
        .recv_timeout(WAIT)
        .expect("idle caller should acquire after busy capture");
    idle_done_rx
        .recv_timeout(WAIT)
        .expect("idle caller should finish after acquiring the boundary");
    idle.join().expect("idle caller should finish");

    let events = runtime
        .owned
        .durable_state_store
        .load_subject_events_by_kind(
            "kernel-mutation-order",
            "managed_kernel.activity.changed",
            10,
        )
        .expect("activity transitions should be readable");
    let counts = events
        .iter()
        .map(|event| event.payload["workingAgentCount"].as_u64())
        .collect::<Vec<_>>();
    assert_eq!(counts, vec![Some(0), Some(1), Some(0)]);
}

#[tokio::test]
async fn activity_journal_io_releases_the_real_file_mutation_boundary() {
    use crate::runtime::state::{ManagedKernelQuiescenceChallenge, ManagedKernelQuiescenceGate};
    use std::time::{Duration, Instant};
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let mut runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime.owned.managed_kernel_quiescence = Some(
        ManagedKernelQuiescenceGate::restore(
            runtime.owned.durable_state_store.clone(),
            "kernel-journal-lock".into(),
            runtime.owned.managed_activity_mutation_lock.clone(),
        )
        .unwrap(),
    );
    runtime
        .ensure_managed_activity_tracking("kernel-journal-lock")
        .unwrap();
    let (_, idle, sequence) = runtime
        .managed_activity_report_snapshot_with_transition()
        .unwrap();
    runtime.confirm_managed_activity_report(1, sequence, idle);
    let challenge = ManagedKernelQuiescenceChallenge {
        challenge_id: "journal-stop".into(),
        account_id: "account".into(),
        environment_id: "environment".into(),
        machine_id: "machine".into(),
        kernel_id: "kernel-journal-lock".into(),
        desired_revision: 1,
        idle_sequence: 1,
        idle_deadline_at: "2026-11-05T00:00:00.000Z".into(),
        stop_operation_id: "stop".into(),
        nonce: "nonce".into(),
    };
    let work = runtime.begin_file_operation().unwrap();
    let (arrived_tx, arrived_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    *runtime
        .owned
        .managed_activity_transitions
        .before_journal
        .lock()
        .unwrap() = Some(
        super::super::managed_activity_persistence::ManagedActivityIoPause {
            arrived: arrived_tx,
            release: release_rx,
        },
    );
    let finishing = std::thread::spawn(move || drop(work));
    arrived_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let acquired = runtime
        .owned
        .managed_activity_mutation_lock
        .try_lock()
        .is_ok();
    let (stopped_tx, stopped_rx) = std::sync::mpsc::channel();
    let stopping = {
        let runtime = runtime.clone();
        std::thread::spawn(move || {
            stopped_tx
                .send(
                    runtime
                        .reserve_managed_kernel_for_stop(challenge)
                        .unwrap_or(false),
                )
                .unwrap()
        })
    };
    let stop_rejected = stopped_rx.recv_timeout(Duration::from_millis(250)).ok() == Some(false);
    let starting = {
        let runtime = runtime.clone();
        std::thread::spawn(move || runtime.begin_file_operation().unwrap())
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    while runtime
        .owned
        .active_file_operations
        .load(std::sync::atomic::Ordering::Acquire)
        == 0
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(2));
    }
    let busy_captured = runtime
        .owned
        .active_file_operations
        .load(std::sync::atomic::Ordering::Acquire)
        == 1;
    release_tx.send(()).unwrap();
    finishing.join().unwrap();
    stopping.join().unwrap();
    let work = starting.join().unwrap();
    assert!(
        acquired,
        "MP-08/09/10/11: activity journal IO must not hold the mutation boundary"
    );
    assert!(
        stop_rejected,
        "Stop must reject undurable publication without waiting for disk"
    );
    assert!(
        busy_captured,
        "new busy work must publish while old idle persistence waits"
    );
    let events = runtime
        .owned
        .durable_state_store
        .load_subject_events_by_kind("kernel-journal-lock", "managed_kernel.activity.changed", 10)
        .unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| event.payload["workingAgentCount"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![0, 1, 0, 1]
    );
    assert_eq!(
        runtime
            .managed_activity_report_snapshot()
            .unwrap()
            .1
            .working_agent_count,
        1
    );
    drop(work);
}

#[tokio::test]
async fn workflow_completion_without_active_prompt_persists_idle_transition() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-workflow-completion")
        .expect("managed activity tracking should activate before work");

    let mut session = session();
    let mut workflow_run = WorkflowRun::new(
        "run-1",
        "workflow-1",
        "endpoint-1",
        "node-1",
        None,
        None,
        Vec::new(),
        Vec::new(),
    );
    workflow_run.set_status(WorkflowRunStatus::Running);
    session.create_workflow_run(workflow_run);
    assert!(!session.has_any_prompt_work());
    runtime.owned.session_store.restore_session(session);
    runtime.record_managed_activity_transition_for_test();
    let (_, busy) = runtime
        .managed_activity_report_snapshot()
        .expect("busy workflow transition should be durable");
    assert_eq!(busy.working_agent_count, 1);

    let mut session = runtime
        .owned
        .session_store
        .get_session("session-1")
        .expect("workflow session should exist");
    session
        .workflow_run_mut("run-1")
        .expect("workflow run should exist")
        .set_status(WorkflowRunStatus::Completed);
    assert!(!session.has_any_prompt_work());
    runtime.owned.session_store.restore_session(session);
    runtime
        .owned
        .persist_workflow_runtime_session("session-1", "workflow_test_completed")
        .expect("workflow completion should persist");

    let (_, idle) = runtime
        .managed_activity_report_snapshot()
        .expect("idle workflow transition should be durable");
    assert_eq!(idle.working_agent_count, 0);
    assert!(idle.changed_at_ms >= busy.changed_at_ms);
}
