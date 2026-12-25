use super::super::*;
use std::time::Duration;

#[tokio::test]
async fn a_burst_of_sweep_requests_runs_the_sweep_at_most_twice() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let app = DaemonApp::bootstrap(config).unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    // The test runtime runs spawned sweeps only once this task awaits, so all asks arrive first.
    for _ in 0..20 {
        runtime.schedule_agent_lifecycle_sweep();
    }
    let mut seen = 0;
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let runs = runtime.lifecycle_sweeps.runs();
        if runs == seen && runs > 0 && runtime.lifecycle_sweeps.is_idle() {
            break;
        }
        seen = runs;
    }
    let runs = runtime.lifecycle_sweeps.runs();
    assert!(
        (1..=2).contains(&runs),
        "20 requests made {runs} sweeps; one running sweep must absorb them"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sweep_agent_lifecycle_for_test_waits_for_in_flight_scheduled_sweep() {
    crate::test_support::isolated_env_test!();
    let temp = crate::test_support::TestTempDir::new("sweep-flight-acquire");
    let worktree = crate::test_support::TestWorktree::new("sweep-flight-acquire");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, _parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: "bystander".into(),
                prompt: "bystander-turn".into(),
                run: None,
                id: "bystander-spawn".into(),
                kind: "delegate".into(),
                resource: Some("gone-child".into()),
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    let fault = temp.path().join("stall-bystander");
    std::fs::write(&fault, "bystander\n").unwrap();
    runtime
        .owned
        .agent_wakes
        .set_task_stall_fault(fault.clone());

    runtime.schedule_agent_lifecycle_sweep();
    let wait_claimed = std::time::Instant::now();
    while runtime.task_work.is_idle() && wait_claimed.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !runtime.task_work.is_idle(),
        "background sweep should have claimed bystander"
    );

    let release = fault.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let _ = std::fs::remove_file(release);
    });

    runtime.sweep_agent_lifecycle_for_test().await.unwrap();
    let bystander = store
        .agent_tasks(Some(room.id()), Some("bystander"))
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
            bystander.obligations[0].status, "cancelled",
            "test sweep must not return before in-flight scheduled sweep settles bystander: {bystander:?}"
        );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sweep_agent_lifecycle_for_test_preserves_concurrent_scheduled_sweep() {
    crate::test_support::isolated_env_test!();
    let temp = crate::test_support::TestTempDir::new("sweep-flight-reschedule");
    let worktree = crate::test_support::TestWorktree::new("sweep-flight-reschedule");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, _parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: "bystander".into(),
                prompt: "bystander-turn".into(),
                run: None,
                id: "bystander-spawn".into(),
                kind: "delegate".into(),
                resource: Some("gone-child".into()),
                now: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    let fault = temp.path().join("stall-test-sweep");
    std::fs::write(&fault, "bystander\n").unwrap();
    runtime
        .owned
        .agent_wakes
        .set_task_stall_fault(fault.clone());

    let sweep_rt = runtime.clone();
    let test_sweep = tokio::spawn(async move { sweep_rt.sweep_agent_lifecycle_for_test().await });
    let wait_claimed = std::time::Instant::now();
    while runtime.task_work.is_idle() && wait_claimed.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !runtime.task_work.is_idle(),
        "test sweep should have claimed bystander"
    );
    let runs_during_test_sweep = runtime.lifecycle_sweeps.runs();
    runtime.schedule_agent_lifecycle_sweep();
    let _ = std::fs::remove_file(&fault);

    test_sweep.await.unwrap().unwrap();
    let wait_followup = std::time::Instant::now();
    while (runtime.lifecycle_sweeps.runs() <= runs_during_test_sweep
        || !runtime.lifecycle_sweeps.is_idle())
        && wait_followup.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        runtime.lifecycle_sweeps.runs() > runs_during_test_sweep,
        "concurrent schedule_agent_lifecycle_sweep must run after test sweep releases the flight"
    );
}
