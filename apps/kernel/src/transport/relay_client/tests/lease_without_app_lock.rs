//! Row 1758: the home waits for a worker without its app lock. The worker may be waiting for
//! the home at the same moment (a skill receipt, a tool call); with a lock held on each side
//! both stood still until the first request timed out, 60 seconds later.
//! Real local relay and worker kernel with the supplementary managed-dev-stub provider.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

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

/// A home and a worker, both connected to one relay, and a Room at home.
struct Connected {
    home: Arc<Home>,
    room: crate::session::RuntimeSession,
    lead: crate::agent::AgentInstance,
    folder: crate::test_support::TestWorktree,
    worker_id: String,
    stop_worker: watch::Sender<bool>,
    worker_task: tokio::task::JoinHandle<()>,
    stop_relay: oneshot::Sender<()>,
    relay_task: tokio::task::JoinHandle<()>,
}

impl Connected {
    fn borrow(&self, alias: &str) -> LocalDaemonRequest {
        serde_json::from_value(serde_json::json!({"SpawnAgent": {
            "session_id": self.room.id(), "alias": alias, "provider": "managed-dev-stub",
            "model": null, "effort": null, "kernel_ref": self.worker_id,
            "worktree_id": self.folder.path(),
        }}))
        .unwrap()
    }

    async fn into_restart(self, expected: &str) -> (DaemonConfig, String, String) {
        let config = self.home.app.lock().await.config().clone();
        let room = self.room.id().to_owned();
        self.stop().await;
        (config, room, expected.to_owned())
    }

    async fn stop(self) {
        let _ = self.stop_worker.send(true);
        self.worker_task.await.unwrap();
        self.home
            .worker
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .unwrap();
        let _ = self.stop_relay.send(());
        self.relay_task.await.unwrap();
    }
}

// Drop the first runtime, including outstanding actor tasks, before opening its database again.
async fn check_after_restart(
    absent: Option<&str>,
    before: impl std::future::Future<Output = (DaemonConfig, String, String)> + Send + 'static,
) {
    let (config, room, expected) = tokio::task::spawn_blocking(move || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(32 * 1024 * 1024)
            .build()
            .unwrap()
            .block_on(before)
    })
    .await
    .unwrap();
    let restarted = DaemonApp::bootstrap(config).expect("restart the home");
    let agents = restarted.agents().get_session_agents(&room);
    let restored: Vec<_> = agents
        .iter()
        .filter(|agent| agent.remote_execution().is_some())
        .map(|agent| agent.id())
        .collect();
    assert_eq!(restored, [expected.as_str()]);
    if let Some(name) = absent {
        assert!(!agents.iter().any(|agent| agent.alias() == Some(name)));
    }
}

async fn connected() -> Connected {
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
    Connected {
        home,
        room,
        lead,
        folder,
        worker_id: config.daemon_id,
        stop_worker,
        worker_task,
        stop_relay,
        relay_task,
    }
}

async fn home_stays_usable_async() {
    let _relay_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let connected = connected().await;
    let Connected {
        home,
        room,
        lead,
        folder,
        worker_id,
        ..
    } = &connected;

    let spawn = connected.borrow("far");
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
        request.kernel_ref = Some(worker_id.clone());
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

    connected.stop().await;
}

#[test]
fn row2774_an_explicit_choice_after_a_borrow_still_wins() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("late-borrow-choice", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let Connected {
            home, room, lead, ..
        } = &connected;
        let busy = home.worker.lock().await;
        let sender = home.clone();
        let request = connected.borrow("far");
        let mut borrow = Box::pin(sender.send("late-borrow-spawn", request));
        assert!(futures_util::poll!(&mut borrow).is_pending());
        let choose = serde_json::from_value(serde_json::json!({"FocusAgent": {
            "session_id": room.id(), "agent_id": lead.id(),
        }}))
        .unwrap();
        let mut choose = Box::pin(home.send("choose", choose));
        tokio::select! {
            result = &mut borrow => panic!("worker was held: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), &mut choose) => {
                result.expect("the choice must not wait for the worker").unwrap();
            }
        }
        drop(busy);
        let result = borrow.await;
        assert!(
            matches!(result, Ok(LocalDaemonResponse::AgentSpawned { .. })),
            "{result:?}"
        );
        let session = home
            .router
            .runtime_state()
            .owned
            .session_store
            .get_session(room.id())
            .unwrap();
        assert_eq!(session.focused_agent_id(), Some(lead.id()));
        drop(choose);
        connected.stop().await;
    });
}

fn a_slice(app: &DaemonApp) -> crate::slice::SliceRecord {
    let config = app.config();
    app.slices()
        .create(
            &config.daemon_id,
            &config.host_machine_id,
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: "desktop".into(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".into(),
                display_mode: crate::slice::SliceDisplayMode::Headed,
                display_backend: Default::default(),
                workspace_id: None,
                worktree_id: None,
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: 1,
            },
        )
        .unwrap()
}

#[test]
fn row2774_repeating_a_borrow_by_its_command_key_makes_one_agent() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-repeat", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        check_after_restart(None, async {
            let connected = connected().await;
            let home = &connected.home;
            let request = connected.borrow("once");
            let send = |id: &'static str| {
                let source = crate::runtime::command::KernelCommandSource::LocalCli;
                let caller = crate::runtime::command::KernelCaller::for_source(&source)
                    .with_connection_class(crate::local::KernelConnectionClass::Terminal);
                let mut command = KernelCommand::from_local_request_with_caller(
                    id, source, caller, None, None, &request,
                );
                command.idempotency_key = Some("same-borrow".into());
                home.router.dispatch(command, request.clone())
            };
            let answers = tokio::join!(send("first"), send("retry"));
            let (
                Ok(LocalDaemonResponse::AgentSpawned { agent: one, .. }),
                Ok(LocalDaemonResponse::AgentSpawned { agent: two, .. }),
            ) = answers
            else {
                panic!("both commands receive the placed agent: {answers:?}");
            };
            assert_eq!(one.id(), two.id());
            assert_eq!(home.agents_on_the_worker().await, 1);
            connected.into_restart(one.id()).await
        })
        .await;
    });
}

/// The Room goes on during a batch, so its first agent and the Room itself can be deleted while
/// a later one still looks for its machine.
#[test]
fn row2774_a_batch_whose_agent_and_room_are_deleted_leaves_nothing() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-batch-deleted", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let Connected {
            home,
            room,
            lead,
            folder,
            worker_id,
            ..
        } = &connected;
        let slice = a_slice(&*home.app.lock().await);
        let request = |alias: &str, worker: &str| {
            CreateAgentRequest::new(room.id(), "managed-dev-stub")
                .with_owner_user_id(lead.owner_user_id())
                .with_alias(alias)
                .with_kernel(worker)
                .with_worktree(folder.path().display().to_string())
        };
        let requests = vec![
            request("ready", worker_id),
            request("waiting", "no-such-machine"),
        ];
        let state = home.router.runtime_state();
        let owner = lead.owner_user_id().to_string();
        let slices = [Some(slice.id.clone()), None];
        let batch = {
            let (state, owner) = (state.clone(), owner.clone());
            tokio::spawn(async move { state.spawn_agents(requests, &owner, &slices).await })
        };
        let ready = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let agents = state.owned.agent_store.get_session_agents(room.id());
                if let Some(ready) = agents.iter().find(|agent| agent.alias() == Some("ready")) {
                    break ready.id().to_string();
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the first agent of the batch is in the Room");
        state.destroy_agent(&ready, &owner).await.unwrap();
        state.delete_session_id(room.id()).await.unwrap();
        assert!(
            !batch.is_finished(),
            "the batch did not wait for the second machine, so it proves nothing"
        );
        let refused = tokio::time::timeout(Duration::from_secs(60), batch)
            .await
            .expect("the batch ends")
            .unwrap()
            .expect_err("its second machine does not exist");
        assert!(
            !refused.to_string().contains("cleanup incomplete"),
            "nothing is left to clean up: {refused}"
        );
        let slice = state.owned.slice_store.resolve(&slice.id).unwrap();
        assert!(slice.agent_ids.is_empty(), "{:?}", slice.agent_ids);
        assert!(slice.session_ids.is_empty(), "{:?}", slice.session_ids);
        assert_eq!(home.agents_on_the_worker().await, 0);
        connected.stop().await;
    });
}

/// An agent can be deleted between entering the Room and being attached to its slice.
#[test]
fn row2774_a_deleted_agent_is_not_attached_to_a_slice() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-attach-deleted", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let Connected {
            home, room, lead, ..
        } = &connected;
        let slice = a_slice(&*home.app.lock().await);
        let state = home.router.runtime_state();
        let far = home
            .send("attach-deleted-spawn", connected.borrow("far"))
            .await;
        let Ok(LocalDaemonResponse::AgentSpawned { agent, .. }) = far else {
            panic!("the agent starts on the worker: {far:?}");
        };
        state
            .destroy_agent(agent.id(), lead.owner_user_id())
            .await
            .unwrap();
        let _ = state
            .attach_slice_agent(&slice.id, room.id(), agent.id())
            .await;
        let _ = state
            .attach_slice_agents(vec![crate::slice::SliceAgentAttachment {
                slice_ref: slice.id.clone(),
                session_id: room.id().to_string(),
                agent_id: agent.id().to_string(),
            }])
            .await;
        let slice = state.owned.slice_store.resolve(&slice.id).unwrap();
        assert!(slice.agent_ids.is_empty(), "{:?}", slice.agent_ids);
        assert!(slice.session_ids.is_empty(), "{:?}", slice.session_ids);
        connected.stop().await;
    });
}

/// The worker has set the agent up, and the Room is gone before the home takes it.
#[test]
fn row2774_a_copy_whose_room_is_deleted_is_released() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-copy-released", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let Connected { home, room, .. } = &connected;
        let state = home.router.runtime_state();

        let busy = home.worker.lock().await;
        let (sender, borrow) = (home.clone(), connected.borrow("far"));
        let borrow = tokio::spawn(async move { sender.send("copy-released", borrow).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        // The home needs its app lock to put the agent into the Room.
        let home_waits = home.app.lock().await;
        drop(busy);
        tokio::time::timeout(Duration::from_secs(20), async {
            while home.agents_on_the_worker().await == 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the worker sets the agent up");
        assert!(!borrow.is_finished());
        let deleted = state.owned.session_store.get_session(room.id()).unwrap();
        state.owned.delete_session(deleted).unwrap();
        drop(home_waits);

        let refused = tokio::time::timeout(Duration::from_secs(30), borrow)
            .await
            .expect("the borrow ends")
            .unwrap();
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(
            home.agents_on_the_worker().await,
            0,
            "no copy is left on the worker"
        );
        connected.stop().await;
    });
}

#[test]
fn row2774_cancelling_a_pending_borrow_releases_its_own_lease() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("cancel-pending-borrow", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        check_after_restart(Some("withdrawn"), async {
            let connected = connected().await;
            let home = &connected.home;
            let busy = home.worker.lock().await;
            let sender = home.clone();
            let request = connected.borrow("withdrawn");
            let borrowing = tokio::spawn(async move { sender.send("withdraw", request).await });
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(!borrowing.is_finished());
            borrowing.abort();
            assert!(borrowing.await.unwrap_err().is_cancelled());
            drop(busy);
            // A later borrow on the same worker completes after the first command has settled.
            let result = home.send("kept", connected.borrow("kept")).await;
            let Ok(LocalDaemonResponse::AgentSpawned { agent, .. }) = result else {
                panic!("the next borrow must succeed: {result:?}");
            };
            let agents = home
                .router
                .runtime_state()
                .owned
                .agent_store
                .get_session_agents(connected.room.id());
            assert!(!agents.iter().any(|a| a.alias() == Some("withdrawn")));
            assert_eq!(home.agents_on_the_worker().await, 1);
            connected.into_restart(agent.id()).await
        })
        .await;
    });
}

#[test]
fn row2774_two_distinct_commands_for_one_alias_get_one_agent_and_one_conflict() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-same-alias", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let home = &connected.home;
        let one = connected.borrow("shared");
        let mut other = connected.borrow("shared");
        let LocalDaemonRequest::SpawnAgent(request) = &mut other else {
            unreachable!()
        };
        request.kernel_ref = Some("lease-lock-machine".to_owned());
        let sender = home.clone();
        let (one, other) = home
            .while_the_worker_is_busy("two requests for one alias", async move {
                tokio::join!(sender.send("first", one), sender.send("second", other))
            })
            .await;
        let (ok, refusal) = if one.is_ok() {
            (one, other)
        } else {
            (other, one)
        };
        assert!(
            matches!(ok, Ok(LocalDaemonResponse::AgentSpawned { .. })),
            "{ok:?}"
        );
        assert!(
            matches!(refusal, Err(DaemonError::AgentAliasConflict { .. })),
            "{refusal:?}"
        );
        assert_eq!(home.agents_on_the_worker().await, 1);
        connected.stop().await;
    });
}

#[test]
fn row2774_a_batch_selects_its_last_member_unless_the_person_chose() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("borrow-batch-selection", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let connected = connected().await;
        let Connected {
            home,
            room,
            lead,
            folder,
            worker_id,
            ..
        } = &connected;
        let request = |one: &str, two: &str, second: Option<&str>| {
            serde_json::from_value(serde_json::json!({
            "SpawnAgents": {"session_id": room.id(), "agents":[
                {"alias":one,"provider":"managed-dev-stub","kernel_ref":worker_id,"worktree_id":folder.path()},
                {"alias":two,"provider":"managed-dev-stub","kernel_ref":second,"worktree_id":folder.path()}
            ]}
        })).unwrap()
        };
        let state = home.router.runtime_state();
        let result = home
            .send("first-batch", request("one", "two", Some(worker_id)))
            .await;
        let Ok(LocalDaemonResponse::AgentsSpawned { agents, .. }) = result else {
            panic!("{result:?}")
        };
        let current = || state.owned.session_store.get_session(room.id()).unwrap();
        assert_eq!(current().focused_agent_id(), Some(agents[1].id()));

        let busy = home.worker.lock().await;
        let sender = home.clone();
        let batch = sender.send("next-batch", request("three", "four", None));
        tokio::pin!(batch);
        assert!(futures_util::poll!(&mut batch).is_pending());
        let choose = serde_json::from_value(
            serde_json::json!({"FocusAgent":{"session_id":room.id(),"agent_id":lead.id()}}),
        )
        .unwrap();
        home.send("pick", choose).await.unwrap();
        drop(busy);
        batch.await.unwrap();
        assert_eq!(current().focused_agent_id(), Some(lead.id()));
        connected.stop().await;
    });
}

mod borrowed_deletion;
