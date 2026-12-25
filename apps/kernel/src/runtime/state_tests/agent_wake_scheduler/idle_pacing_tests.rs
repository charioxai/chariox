use super::*;

#[test]
fn deadline_clock_beats_immediately_then_paces_to_ten_seconds() {
    let monitor = AgentWakeMonitor::new();
    assert!(
        !monitor.deadline_clock_beat_due(1_000, false),
        "no armed deadlines must not beat the durable clock"
    );
    assert!(
        monitor.deadline_clock_beat_due(1_000, true),
        "first tick with an armed deadline must beat immediately"
    );
    monitor.record_deadline_clock_beat(1_000);
    assert!(
        !monitor.deadline_clock_beat_due(2_000, true),
        "1 s later must skip redundant SQLite fsync"
    );
    assert!(
        !monitor.deadline_clock_beat_due(10_999, true),
        "just before interval must still skip"
    );
    assert!(
        monitor.deadline_clock_beat_due(11_000, true),
        "after DEADLINE_CLOCK_BEAT_INTERVAL_MS must beat again"
    );
    monitor.record_deadline_clock_beat(11_000);
    assert!(!monitor.deadline_clock_beat_due(12_000, false));
    assert!(
        monitor.deadline_clock_beat_due(12_500, true),
        "re-arming after an empty tick must beat immediately"
    );
}

#[tokio::test]
async fn wake_scheduler_parks_when_idle_and_wakes_immediately_when_timer_is_armed() {
    crate::test_support::isolated_env_test!();
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let mut config = state.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    state.owned.config_projection.update(config);
    assert_eq!(
        state.next_wake_scheduler_sleep(crate::session::unix_epoch_ms(), false),
        Duration::from_millis(IDLE_WAKE_TICK_MS),
        "completely idle scheduler must park for 30 s"
    );
    let task = tokio::spawn({
        let state = state.clone();
        async move { state.run_agent_wake_scheduler().await }
    });
    let wait_for_tick = || async {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let tick = state
                .owned
                .agent_wakes
                .scheduler_tick_ms
                .load(Ordering::Acquire);
            if tick > 0 {
                return tick;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "initial scheduler tick timed out"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let first_tick = wait_for_tick().await;
    tokio::time::sleep(Duration::from_millis(1_400)).await;
    let idle_tick = state
        .owned
        .agent_wakes
        .scheduler_tick_ms
        .load(Ordering::Acquire);
    assert_eq!(
            idle_tick, first_tick,
            "idle wake scheduler must park instead of waking every 1 s (first={first_tick}, after_idle={idle_tick})"
        );

    let now = crate::session::unix_epoch_ms();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SetDeadline {
            room: "room-idle".into(),
            agent: "agent-idle".into(),
            deadline: Some(now + 60_000),
        })
        .expect("arm deadline should succeed");
    let wake_deadline = std::time::Instant::now() + Duration::from_millis(600);
    let mut woke = false;
    while std::time::Instant::now() < wake_deadline {
        if state
            .owned
            .agent_wakes
            .scheduler_tick_ms
            .load(Ordering::Acquire)
            > first_tick
        {
            woke = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    task.abort();
    assert!(
        woke,
        "arming a durable deadline must wake the parked scheduler immediately via Notify"
    );
}

#[tokio::test]
async fn completed_deadline_returns_wake_scheduler_to_idle_pacing() {
    crate::test_support::isolated_env_test!();
    let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
        .expect("the kernel should boot");
    let (session, agent) = {
        let mut sessions = crate::app::KernelSessionService::new(&mut app);
        let (session, _) = sessions
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("the Room should be created");
        let agent = sessions
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                session.id(),
                "dev-stub",
            ))
            .expect("the agent should spawn");
        (session, agent)
    };
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let mut config = state.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    state.owned.config_projection.update(config);

    let now = crate::session::unix_epoch_ms();
    let deadline_ms = now + 150;
    state
        .set_agent_deadline(
            session.owner_user_id(),
            crate::local::SetAgentDeadlineRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                deadline_ms: Some(deadline_ms),
            },
        )
        .await
        .expect("arming real deadline should succeed");
    assert!(
        state.next_wake_scheduler_sleep(now, false) <= Duration::from_millis(150),
        "armed future deadline must pace to fire on time"
    );

    // Reach the deadline without completing cleanup yet: unfinished cleanup must keep the
    // 1 s retry cadence instead of either spinning at 50 ms or parking for 30 s.
    state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ReachDeadline {
            room: session.id().to_string(),
            agent: agent.id().to_string(),
            now: deadline_ms + 1,
            stopped: false,
        })
        .expect("reaching deadline should succeed");
    assert_eq!(
        state.next_wake_scheduler_sleep(deadline_ms + 1, false),
        Duration::from_millis(WAKE_TICK_MS),
        "unfinished deadline cleanup must retry at the 1 s cadence"
    );

    // Wait for wall-clock expiry, then run real deadline cleanup so the persisted Reached row
    // records stopped_at_ms.
    tokio::time::sleep(Duration::from_millis(180)).await;
    let after_expiry = crate::session::unix_epoch_ms().max(deadline_ms + 10);
    state
        .tick_agent_deadlines(after_expiry)
        .await
        .expect("real deadline cleanup should succeed");
    let persisted = state
        .owned
        .durable_state_store
        .agent_deadline(session.id(), agent.id())
        .expect("deadline lookup should succeed")
        .expect("completed deadline row remains persisted");
    assert_eq!(persisted.state, crate::local::AgentDeadlineState::Reached);
    assert!(
        persisted.stopped_at_ms.is_some(),
        "cleanup must record stopped_at_ms"
    );

    assert_eq!(
            state.next_wake_scheduler_sleep(after_expiry + 10, false),
            Duration::from_millis(IDLE_WAKE_TICK_MS),
            "completed Reached deadline must not prevent the wake scheduler from returning to 30 s idle pacing"
        );

    // Confirm the live scheduler task settles and stays parked with the completed deadline row
    // still persisted in SQLite.
    let task = tokio::spawn({
        let state = state.clone();
        async move { state.run_agent_wake_scheduler().await }
    });
    let boot_deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if state
            .owned
            .agent_wakes
            .scheduler_tick_ms
            .load(Ordering::Acquire)
            > 0
        {
            break;
        }
        assert!(
            std::time::Instant::now() < boot_deadline,
            "initial scheduler tick timed out"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Allow one pass to consume any stored Notify permit from ReachDeadline above.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let settled_tick = state
        .owned
        .agent_wakes
        .scheduler_tick_ms
        .load(Ordering::Acquire);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let after_idle_tick = state
        .owned
        .agent_wakes
        .scheduler_tick_ms
        .load(Ordering::Acquire);
    task.abort();
    assert_eq!(
            after_idle_tick, settled_tick,
            "live wake scheduler must stay parked after a completed deadline (settled={settled_tick}, after_idle={after_idle_tick})"
        );
}
