//! Row 1758: the home waits for a worker without its app lock. The worker may be waiting for
//! the home at the same moment (a skill receipt, a tool call); with a lock held on each side
//! both stood still until the first request timed out, 60 seconds later.
//! Real local relay and worker kernel with the supplementary managed-dev-stub provider.
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use super::support::*;

#[test]
fn the_home_stays_usable_while_a_worker_does_not_answer() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-without-app-lock", home_stays_usable_async);
}

struct Home {
    app: Arc<Mutex<DaemonApp>>,
    worker: Arc<Mutex<DaemonApp>>,
    router: crate::runtime::router::CommandRouter,
}

impl Home {
    async fn send(
        &self,
        id: &'static str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let source = crate::runtime::command::KernelCommandSource::LocalCli;
        let caller = crate::runtime::command::KernelCaller::for_source(&source)
            .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        let command =
            KernelCommand::from_local_request_with_caller(id, source, caller, None, None, &request);
        self.router.dispatch(command, request).await
    }

    async fn agents_on_the_worker(&self) -> usize {
        RemoteLeaseRuntime::new(&mut *self.worker.lock().await).leased_agent_count()
    }

    /// Runs `work` while the worker is busy and cannot answer, and asks for the home's app lock
    /// all the while, as the home does to answer the worker.
    async fn while_the_worker_is_busy<T: Send + 'static>(
        &self,
        what: &str,
        work: impl std::future::Future<Output = T> + Send + 'static,
    ) -> T {
        let busy = self.worker.lock().await;
        let mut work = tokio::spawn(work);
        for _ in 0..60 {
            let home = tokio::time::timeout(Duration::from_secs(2), self.app.lock()).await;
            assert!(home.is_ok(), "{what} keeps the home's app lock");
            drop(home);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !work.is_finished(),
            "{what} did not wait for the worker, so it proves nothing"
        );
        drop(busy);
        tokio::time::timeout(Duration::from_secs(30), &mut work)
            .await
            .unwrap_or_else(|_| panic!("{what} goes on once the worker answers"))
            .unwrap()
    }
}

async fn home_stays_usable_async() {
    let _relay_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: Some("lease-lock-test".into()),
    });
    let listener = server.bind_listener().await.unwrap();
    let addr = listener.local_addr().unwrap();
    let registry = server.registry();
    let (stop_relay, stop_rx) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = stop_rx.await;
            })
            .await
            .unwrap();
    });
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "lease-lock-worker".into();
    config.host_machine_id = "lease-lock-machine".into();
    config.relay_url = Some(format!("ws://{addr}"));
    config.relay_token = Some("lease-lock-test".into());
    config.accept_remote_leases = true;
    let worker = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
    let worker_state = worker.lock().await.relay_client_state();
    let (stop_worker, worker_stop_rx) = watch::channel(false);
    let worker_task = tokio::spawn(run_daemon_relay_connector(
        worker.clone(),
        worker_state,
        worker_stop_rx,
    ));
    wait_for_daemon_registration(registry, &config.daemon_id).await;
    let mut home_config = DaemonConfig::for_tests();
    home_config.relay_url = config.relay_url.clone();
    home_config.relay_token = config.relay_token.clone();
    home_config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(home_config).unwrap();
    let folder = crate::test_support::TestWorktree::new("lease-lock-room");
    let (room, lead) = crate::app::KernelSessionService::new(&mut app)
        .create_session(folder.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), lead.id());
    let app = Arc::new(Mutex::new(app));
    let home = Arc::new(Home {
        router: crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app.clone(),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
        app,
        worker,
    });

    let spawn: LocalDaemonRequest = serde_json::from_value(serde_json::json!({"SpawnAgent": {
        "session_id": room.id(), "alias": "far", "provider": "managed-dev-stub",
        "model": null, "effort": null, "kernel_ref": config.daemon_id,
        "worktree_id": folder.path(),
    }}))
    .unwrap();
    let sender = home.clone();
    let started = home
        .while_the_worker_is_busy("starting an agent", async move {
            sender.send("lease-lock-spawn", spawn).await
        })
        .await;
    let Ok(LocalDaemonResponse::AgentSpawned { agent, .. }) = started else {
        panic!("the agent starts on the worker: {started:?}");
    };
    let lease = |agent: &crate::agent::AgentInstance| {
        agent.remote_execution().unwrap().execution_lease_id.clone()
    };
    assert_eq!(agent.alias(), Some("far"));

    let state = home.router.runtime_state();
    let agent_id = agent.id().to_string();
    let renewed = home
        .while_the_worker_is_busy("renewing the agent's lease", async move {
            state
                .refresh_remote_agent_binding_authorized(&agent_id)
                .await
        })
        .await
        .expect("the lease is renewed");
    assert_ne!(lease(&renewed), lease(&agent));

    // Both twins pass the plan; the home refuses the second only once the worker has set it up.
    // No Room agent is left to settle that delegate, so its parent must not go on owing it.
    let twin = || {
        let mut request = CreateAgentRequest::new(room.id(), "managed-dev-stub")
            .with_alias("twin")
            .with_parent_agent_id(lead.id());
        request.kernel_ref = Some(config.daemon_id.clone());
        request.worktree_id = Some(folder.path().display().to_string());
        request
    };
    let (first, second) = (twin(), twin());
    let before = home.agents_on_the_worker().await;
    let state = home.router.runtime_state();
    let twins = home
        .while_the_worker_is_busy("starting two agents of one name", async move {
            tokio::join!(state.spawn_agent(first), state.spawn_agent(second))
        })
        .await;
    let ((Ok(kept), Err(refused)) | (Err(refused), Ok(kept))) = twins else {
        panic!("one twin starts and one is refused: {twins:?}");
    };
    assert!(
        matches!(refused, DaemonError::AgentAliasConflict { .. }),
        "the parent reads why: {refused}"
    );
    let owed: Vec<_> = {
        let app = home.app.lock().await;
        let tasks = app
            .durable_state_store()
            .agent_tasks(Some(room.id()), Some(lead.id()))
            .unwrap();
        tasks
            .into_iter()
            .flat_map(|task| task.obligations)
            .filter(|obligation| obligation.requires_resolution())
            .map(|obligation| obligation.resource_id)
            .collect()
    };
    assert_eq!(owed, [Some(kept.id().to_string())]);
    assert_eq!(
        home.agents_on_the_worker().await,
        before + 1,
        "the refused twin is released on the worker"
    );

    let delete: LocalDaemonRequest = serde_json::from_value(serde_json::json!({"DestroyAgent": {
        "session_id": room.id(), "agent_id": agent.id(),
    }}))
    .unwrap();
    let sender = home.clone();
    let deleted = home
        .while_the_worker_is_busy("deleting the agent", async move {
            sender.send("lease-lock-delete", delete).await
        })
        .await;
    assert!(deleted.is_ok(), "the agent is deleted: {deleted:?}");
    assert!(home
        .app
        .lock()
        .await
        .agents()
        .get_agent(agent.id())
        .is_err());

    let _ = stop_worker.send(true);
    worker_task.await.unwrap();
    home.worker
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .unwrap();
    let _ = stop_relay.send(());
    relay_task.await.unwrap();
}
