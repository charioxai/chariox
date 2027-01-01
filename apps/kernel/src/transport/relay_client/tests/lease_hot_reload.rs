//! Row 832: a hot reload of a worker kernel keeps the agent it runs for another kernel. The
//! running leased turn ends once at the home, and the home's next prompt runs on the same lease,
//! leased agent and backing agent (the same provider thread), with no new lease.
//! Real local relay, home and worker kernels with the supplementary managed-dev-stub provider;
//! the worker's program is replaced in process: its kernel stops under a prepared hot reload and
//! the next kernel starts from the handover it left.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Worker programs started so far.
static PROGRAMS: AtomicU64 = AtomicU64::new(0);

#[test]
fn a_worker_hot_reload_keeps_the_leased_agent_and_its_lease() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-hot-reload", worker_hot_reload_keeps_lease_async);
}

struct Worker {
    app: Arc<Mutex<DaemonApp>>,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    // Restart recovery and the output pump, which end with the worker.
    _recovery: Box<dyn std::any::Any + Send + Sync>,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The worker kernel as `run` starts it: handed-over clients first, then the output pump, restart
/// recovery and the relay connector on one router. The pump also finishes the end of a turn that
/// could not be published at once; until then the agent's queue waits. In this test both programs
/// share one process, so the next one waits for the background tasks of the stopped one to let go
/// of the durable state.
async fn start_worker(config: &DaemonConfig) -> Worker {
    let app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    // A program counts its prompts on from the last one's, which it reads from a file. A test build
    // starts at 1 each time: the next program would give a new prompt the id of the turn it
    // recovers, and end both.
    app.prompt_id_allocator().observe_prompt_id(&format!(
        "prompt-{}",
        PROGRAMS.fetch_add(1, Ordering::Relaxed) * 100
    ));
    crate::app::daemon_lifecycle::adopt_handed_over_clients(&app);
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
    );
    let output = router.runtime_state();
    let output = AbortOnDrop(tokio::spawn(async move {
        output.run_provider_output_pump().await
    }));
    let recovery = router.runtime_state().spawn_durable_restart_recovery();
    let (stop, stop_rx) = watch::channel(false);
    let task = tokio::spawn({
        let app = Arc::clone(&app);
        async move {
            let state = app.lock().await.relay_client_state();
            crate::transport::relay_client::run_daemon_relay_connector_with_router(
                router, state, stop_rx,
            )
            .await;
        }
    });
    Worker {
        app,
        stop,
        task,
        _recovery: Box::new((recovery, output)),
    }
}

/// The worker's lease, leased agent, backing Room and backing agent with its provider thread.
async fn worker_lease_view(
    worker: &Worker,
    leased_agent_id: &str,
) -> (
    usize,
    crate::execution_lease::LeasedAgent,
    crate::agent::AgentInstance,
) {
    let mut app = worker.app.lock().await;
    let runtime = RemoteLeaseRuntime::new(&mut app);
    let lease_count = runtime.execution_lease_count();
    let leased = runtime
        .leased_agent_snapshot_for_test(leased_agent_id)
        .expect("the worker runs the leased agent");
    let backing = app
        .agents()
        .get_agent(&leased.backing_agent_id)
        .expect("the worker keeps the backing agent");
    app.sessions()
        .get_session(&leased.backing_session_id)
        .expect("the worker keeps the backing Room");
    (lease_count, leased, backing)
}

async fn submit(
    router: &crate::runtime::router::CommandRouter,
    session_id: &str,
    attachment_id: &str,
    agent_id: &str,
    text: &str,
) -> crate::session::PromptSubmissionOutcome<crate::local::PromptReceipt> {
    let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        notify: None,
        session_id: session_id.to_string(),
        attachment_id: attachment_id.to_string(),
        target_agent_id: Some(agent_id.to_string()),
        prompt: format!("{text}\n"),
        attachments: Vec::new(),
    });
    let command = KernelCommand::from_local_request(text, None, None, &request);
    let LocalDaemonResponse::PromptSubmitted { outcome, .. } = router
        .dispatch(command, request)
        .await
        .expect("the home takes the prompt")
    else {
        panic!("the home answers a prompt submission with its state");
    };
    outcome
}

/// What the worker holds of the leased agent: its record, its turn and its provider run.
async fn worker_turn_state(worker: &Worker, leased_agent_id: &str) -> String {
    let mut app = worker.app.lock().await;
    let Some(leased) =
        RemoteLeaseRuntime::new(&mut app).leased_agent_snapshot_for_test(leased_agent_id)
    else {
        return "no such leased agent".to_string();
    };
    let (room, agent) = (&leased.backing_session_id, &leased.backing_agent_id);
    let turn = app.prompt_owner_active_prompt_for_agent(room, agent);
    let next = app.prompt_owner_peek_next_queued_prompt(room, agent);
    let run = app
        .providers
        .get_run_for_agent(room, agent)
        .map(|run| (run.id().to_string(), run.state()));
    format!("turn {turn:?}; next in line {next:?}; run {run:?}; {leased:?}")
}

/// Waits until the worker runs `home_prompt_id` on the leased agent.
async fn wait_for_worker_turn(worker: &Worker, leased_agent_id: &str, home_prompt_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        {
            let mut app = worker.app.lock().await;
            if let Some(leased) =
                RemoteLeaseRuntime::new(&mut app).leased_agent_snapshot_for_test(leased_agent_id)
            {
                let running = app
                    .prompt_owner_active_prompt_for_agent(
                        &leased.backing_session_id,
                        &leased.backing_agent_id,
                    )
                    .unwrap()
                    .is_some_and(|prompt| {
                        prompt.status() == crate::session::PromptStatus::Running
                            && prompt.durable_delivery_phase()
                                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    });
                if running && leased.active_home_prompt_id.as_deref() == Some(home_prompt_id) {
                    return;
                }
            }
        }
        if Instant::now() >= deadline {
            let state = worker_turn_state(worker, leased_agent_id).await;
            panic!("the worker runs home prompt `{home_prompt_id}`: {state}");
        }
        sleep(Duration::from_millis(25)).await;
    }
}

async fn worker_hot_reload_keeps_lease_async() {
    let _relay_guard = relay_client_test_guard().await;
    let _home_dir = RelayTestHome::new();
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: Some("lease-hot-reload".into()),
    });
    let listener = server.bind_listener().await.unwrap();
    let addr = listener.local_addr().unwrap();
    let registry = server.registry();
    let (relay_stop, relay_stop_rx) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = relay_stop_rx.await;
            })
            .await
            .unwrap();
    });
    let relay_url = format!("ws://{addr}");
    let mut worker_config = DaemonConfig::for_tests();
    worker_config.daemon_id = "lease-hot-reload-worker".into();
    worker_config.host_machine_id = "lease-hot-reload-machine".into();
    worker_config.relay_url = Some(relay_url.clone());
    worker_config.relay_token = Some("lease-hot-reload".into());
    worker_config.relay_heartbeat_ms = 50;
    worker_config.accept_remote_leases = true;
    let worker = start_worker(&worker_config).await;
    wait_for_daemon_registration(registry.clone(), &worker_config.daemon_id).await;

    let mut home_config = DaemonConfig::for_tests();
    home_config.daemon_id = "lease-hot-reload-home".into();
    home_config.host_machine_id = "lease-hot-reload-home-machine".into();
    home_config.relay_url = Some(relay_url);
    home_config.relay_token = Some("lease-hot-reload".into());
    home_config.relay_heartbeat_ms = 50;
    let home = Arc::new(Mutex::new(
        DaemonApp::bootstrap(home_config.clone()).unwrap(),
    ));
    let home_relay_state = home.lock().await.relay_client_state();
    let (home_stop, home_stop_rx) = watch::channel(false);
    let home_connector = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&home),
        home_relay_state,
        home_stop_rx,
    ));
    wait_for_daemon_registration(registry.clone(), &home_config.daemon_id).await;
    refresh_remote_inventory_projection_for_app_with_relay_state(&home)
        .await
        .unwrap();
    let room_dir = crate::test_support::TestWorktree::new("lease-hot-reload-room");
    let (session_id, attachment_id, child_id) = {
        let mut app = home.lock().await;
        let mut rooms = crate::app::KernelSessionService::new(&mut app);
        let (room, _) = rooms.create_session(room_dir.session_request()).unwrap();
        let attachment = rooms
            .attach(AttachRequest::new(
                room.id(),
                "lease-hot-reload-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .unwrap();
        let child = rooms
            .spawn_agent(
                CreateAgentRequest::new(room.id(), "managed-dev-stub")
                    .with_alias("w1")
                    .with_model("native-tui-idle")
                    .with_kernel(&worker_config.daemon_id),
            )
            .expect("the child is spawned on the worker");
        (
            room.id().to_string(),
            attachment.id().to_string(),
            child.id().to_string(),
        )
    };
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&home), 1);
    let binding = home
        .lock()
        .await
        .agents()
        .get_agent(&child_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();

    // A turn is running on the worker when its program is replaced.
    let outcome = submit(
        &router,
        &session_id,
        &attachment_id,
        &child_id,
        "first turn",
    )
    .await;
    let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
        panic!("the prompt starts on the idle remote agent: {outcome:?}");
    };
    let first = prompt.id().to_string();
    wait_for_worker_turn(&worker, &binding.leased_agent_id, &first).await;
    let (lease_count, leased_before, backing_before) =
        worker_lease_view(&worker, &binding.leased_agent_id).await;
    assert_eq!(lease_count, 1);

    let prepared = crate::hot_reload::PreparedForTests::new();
    let _ = worker.stop.send(true);
    let _ = worker.task.await;
    worker
        .app
        .lock()
        .await
        .shutdown_cleanup()
        .expect("the worker stops for the hot reload");
    drop(worker.app);
    drop(worker._recovery);
    crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
    let worker = start_worker(&worker_config).await;
    {
        let app = worker.app.lock().await;
        let backing = app
            .sessions()
            .get_session(&leased_before.backing_session_id)
            .expect("the next program has the backing Room");
        let active_run = backing.active_provider_run_id().map(str::to_string);
        assert!(
            active_run
                .as_deref()
                .is_none_or(|run_id| app.providers.get_run(run_id).is_ok()),
            "the backing Room names no run the next program does not have: {active_run:?}"
        );
    }

    // The turn that ran across the swap ends once at the home, on the same binding.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let settled = home
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent(&session_id, &child_id)
            .unwrap()
            .is_none_or(|prompt| prompt.id() != first);
        if settled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the turn that ran across the worker's hot reload ends at the home"
        );
        sleep(Duration::from_millis(50)).await;
    }
    let rebound = home
        .lock()
        .await
        .agents()
        .get_agent(&child_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();
    assert_eq!(
        (&rebound.execution_lease_id, &rebound.leased_agent_id),
        (&binding.execution_lease_id, &binding.leased_agent_id),
        "the home keeps the child's lease: the worker's hot reload is no reason to lease again"
    );

    // The next prompt runs on the same lease, leased agent and provider thread.
    submit(
        &router,
        &session_id,
        &attachment_id,
        &child_id,
        "second turn",
    )
    .await;
    let second = next_home_turn(&home, &session_id, &child_id, "second turn").await;
    wait_for_worker_turn(&worker, &binding.leased_agent_id, &second).await;
    let (lease_count, leased_after, backing_after) =
        worker_lease_view(&worker, &binding.leased_agent_id).await;
    let after = home
        .lock()
        .await
        .agents()
        .get_agent(&child_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();

    for app in [&worker.app, &home] {
        app.lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
    }
    let _ = worker.stop.send(true);
    let _ = worker.task.await;
    let _ = home_stop.send(true);
    let _ = home_connector.await;
    let _ = relay_stop.send(());
    let _ = relay_task.await;

    assert_eq!(lease_count, 1, "no second lease on the worker");
    assert_eq!(
        (&after.execution_lease_id, &after.leased_agent_id),
        (&binding.execution_lease_id, &binding.leased_agent_id)
    );
    assert_eq!(
        (
            &leased_after.lease_id,
            &leased_after.backing_session_id,
            &leased_after.backing_agent_id,
        ),
        (
            &leased_before.lease_id,
            &leased_before.backing_session_id,
            &leased_before.backing_agent_id,
        ),
        "the leased agent runs on in the same backing Room and agent"
    );
    assert_eq!(
        backing_after.provider_resume_state(),
        backing_before.provider_resume_state(),
        "the backing agent keeps its provider thread"
    );
}
