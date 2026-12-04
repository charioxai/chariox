//! MP-08 / MP-09 / MP-10 / MP-11: real turn admission and settlement producers.
use super::*;

#[test]
fn outside_runtime_turns_publish_working_and_idle_without_legacy_state_setters() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let worktree =
                        crate::test_support::TestWorktree::new("outside-runtime-activity");
                    let app =
                        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                            .unwrap();
                    let session = app
                        .sessions_mut()
                        .create_session(worktree.session_request())
                        .unwrap();
                    let agent = crate::agent::AgentInstance::new(
                        "outside-live-agent",
                        "outside-live-agent",
                        session.id(),
                        None,
                        "dev-stub",
                        None,
                        None,
                        Some(session.worktree_id().into()),
                        crate::agent::GridPosition::new(0, 0, 1, 1),
                    );
                    app.agents_mut().restore_agent(agent.clone());
                    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                        4,
                    );
                    let runtime = router.runtime_state();
                    let target = EventTarget {
                        kernel: runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: session.id().into(),
                        agent_id: Some(agent.id().into()),
                    };
                    let subscribe = LocalDaemonRequest::SubscribeEvents(SubscribeEventsRequest {
                        targets: vec![target],
                        sources: Vec::new(),
                        like: None,
                    });
                    runtime
                        .outside_part_request(
                            "first",
                            true,
                            Some(crate::session::DEFAULT_LOCAL_USER_ID),
                            &subscribe,
                        )
                        .unwrap();
                    runtime.start_active_turn_with_trace_id(
                        session.id(),
                        agent.id(),
                        "prompt",
                        "provider-run",
                        "trace",
                    );
                    // A second admission notification is not a second state transition.
                    runtime.start_active_turn_with_trace_id(
                        session.id(),
                        agent.id(),
                        "prompt",
                        "provider-run",
                        "trace",
                    );
                    // Following an already-working agent must still notice its later finish.
                    runtime
                        .outside_part_request(
                            "late",
                            true,
                            Some(crate::session::DEFAULT_LOCAL_USER_ID),
                            &subscribe,
                        )
                        .unwrap();
                    runtime.owned.clear_prompt_activity("provider-run");
                    runtime.owned.clear_prompt_activity("provider-run");
                    runtime.outside_store().outside_settled().unwrap();
                    let states = |id: &str| {
                        runtime
                            .outside_store()
                            .outside_list(id, None, 100)
                            .unwrap()
                            .unwrap()
                            .events
                            .into_iter()
                            .filter_map(|event| match event.value {
                                OutsideEventValue::Agent { run_state, .. } => run_state,
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(
                        states("first"),
                        [EventRunState::Working, EventRunState::Idle]
                    );
                    assert_eq!(states("late"), [EventRunState::Idle]);
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

// MP-08 / MP-09 / MP-10 / MP-11: a subscribe that meets a store mutation waits for it
// instead of refusing; the baseline is taken under the activity boundary.
#[test]
fn outside_subscribe_waits_for_a_busy_session_store() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let worktree = crate::test_support::TestWorktree::new("outside-busy-store");
                    let app =
                        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                            .unwrap();
                    let session = app
                        .sessions_mut()
                        .create_session(worktree.session_request())
                        .unwrap();
                    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                        4,
                    );
                    let runtime = router.runtime_state();
                    let targets = vec![EventTarget {
                        kernel: runtime.owned.config_projection.snapshot().daemon_id,
                        session_id: session.id().into(),
                        agent_id: None,
                    }];
                    let (held, holding) = std::sync::mpsc::channel();
                    std::thread::scope(|scope| {
                        scope.spawn(|| {
                            let _sessions = runtime.owned.session_store.write();
                            held.send(()).unwrap();
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        });
                        holding.recv().unwrap();
                        runtime
                            .subscribe_outside_part("busy", true, targets)
                            .unwrap();
                    });
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

// MP-08 / MP-09 / MP-10 / MP-11: a session read publishes the run states it projects,
// but never waits for the durable writer to commit them.
#[test]
fn outside_session_reads_do_not_wait_for_run_state_commits() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let worktree = crate::test_support::TestWorktree::new("outside-read-no-wait");
                    let app =
                        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                            .unwrap();
                    let session = app
                        .sessions_mut()
                        .create_session(worktree.session_request())
                        .unwrap();
                    let agent = crate::agent::AgentInstance::new(
                        "outside-read-agent",
                        "outside-read-agent",
                        session.id(),
                        None,
                        "dev-stub",
                        None,
                        None,
                        Some(session.worktree_id().into()),
                        crate::agent::GridPosition::new(0, 0, 1, 1),
                    );
                    app.agents_mut().restore_agent(agent);
                    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
                        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                        4,
                    );
                    let runtime = router.runtime_state();
                    runtime
                        .subscribe_outside_part(
                            "follower",
                            true,
                            vec![EventTarget {
                                kernel: runtime.owned.config_projection.snapshot().daemon_id,
                                session_id: session.id().into(),
                                agent_id: None,
                            }],
                        )
                        .unwrap();
                    runtime.start_active_turn_with_trace_id(
                        session.id(),
                        "outside-read-agent",
                        "prompt",
                        "provider-run",
                        "trace",
                    );
                    // The read finds the projection stale, so it projects and publishes.
                    runtime.owned.session_projection.remove(session.id());
                    let metrics = crate::runtime::request_metrics::RequestMetrics::default();
                    metrics
                        .observe("session.state.get".into(), async {
                            runtime.session_state_response(crate::local::GetSessionStateRequest {
                                session_id: session.id().into(),
                            })
                        })
                        .await
                        .unwrap();
                    let timing = metrics.snapshot().remove(0);
                    assert_eq!(timing.durable_wait_us.max, 0, "{timing:?}");
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn finish_outside_waits_on_shutdown_returns_immediately_without_active_waits() {
    let app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        32,
    )
    .runtime_state();
    runtime
        .admit_owner_shell_access(std::process::id())
        .unwrap();

    let started = std::time::Instant::now();
    runtime.finish_outside_waits_on_shutdown().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "shutdown with an active owner-shell grant and no in-flight outside waits must not sleep 500 ms (took {elapsed:?})"
    );
}

#[tokio::test]
async fn finish_outside_waits_on_shutdown_wakes_and_drains_active_wait_promptly() {
    let app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        32,
    )
    .runtime_state();
    runtime
        .admit_owner_shell_access(std::process::id())
        .unwrap();
    let grant_id = runtime
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .grants
        .keys()
        .next()
        .cloned()
        .expect("owner shell grant admitted");

    let wait_runtime = runtime.clone();
    let wait_grant = grant_id.clone();
    let waiter = tokio::spawn(async move {
        wait_runtime
            .outside_wait(
                &wait_grant,
                &WaitEventsRequest {
                    since: None,
                    limit: 16,
                    timeout_ms: 30_000,
                },
                Some(&wait_grant),
                None,
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;

    let started = std::time::Instant::now();
    runtime.finish_outside_waits_on_shutdown().await;
    let elapsed = started.elapsed();
    let wait_result = tokio::time::timeout(Duration::from_millis(500), waiter)
        .await
        .expect("active outside wait finishes on shutdown")
        .unwrap();
    let err = wait_result.expect_err("retained grant wait ends with shutdown notice");
    assert!(
        err.to_string().contains("shutting down"),
        "unexpected wait shutdown error: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(200),
        "shutdown must wake and drain active outside waits promptly instead of sleeping 500 ms (took {elapsed:?})"
    );
}
