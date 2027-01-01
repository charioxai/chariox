//! Row 787: a home prompt the worker never received settles, and its late submit is refused.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

/// A home and a worker kernel joined by a real relay, with one leased agent placed on the worker.
struct NotReceivedWorld {
    test_root: std::path::PathBuf,
    registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    relay_url: String,
    server_shutdown_tx: oneshot::Sender<()>,
    server_task: tokio::task::JoinHandle<()>,
    home_config: DaemonConfig,
    app_home: Arc<Mutex<DaemonApp>>,
    state_home: Arc<RwLock<RelayClientState>>,
    shutdown_home_tx: watch::Sender<bool>,
    connector_home: tokio::task::JoinHandle<()>,
    worker_config: DaemonConfig,
    worker_kernel: Option<WorkerKernel>,
    home_session_id: String,
    lease: crate::execution_lease::ExecutionLease,
    leased_agent: crate::execution_lease::LeasedAgent,
}

/// The worker kernel's running app and its relay connector.
struct WorkerKernel {
    app: Arc<Mutex<DaemonApp>>,
    shutdown_tx: watch::Sender<bool>,
    connector: tokio::task::JoinHandle<()>,
}

impl WorkerKernel {
    async fn start(config: &DaemonConfig) -> Self {
        // A restart: background tasks of the stopped kernel may still hold its durable state.
        let app = Arc::new(Mutex::new(
            crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
        ));
        let state = app.lock().await.relay_client_state();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app),
            state,
            shutdown_rx,
        ));
        Self {
            app,
            shutdown_tx,
            connector,
        }
    }

    async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        self.connector.await.expect("worker connector should stop");
        self.app
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("worker provider process should stop");
    }
}

impl NotReceivedWorld {
    async fn start(name: &str) -> Self {
        let test_root = std::env::temp_dir().join(format!(
            "{name}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        std::fs::create_dir(&test_root).expect("isolated test root should be created");
        let listener = RelayServer::new(RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: Some("secret".to_string()),
        })
        .bind_listener()
        .await
        .expect("relay listener should bind");
        let addr = listener.local_addr().expect("relay listener address");
        let server = Arc::new(RelayServer::new(RelayConfig {
            host: addr.ip().to_string(),
            port: addr.port(),
            shared_token: Some("secret".to_string()),
        }));
        let registry = server.registry();
        let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
        let server_task = {
            let server = Arc::clone(&server);
            tokio::spawn(async move {
                server
                    .run_listener_until(listener, async {
                        let _ = server_shutdown_rx.await;
                    })
                    .await
                    .expect("relay server should run");
            })
        };
        let relay_url = format!("ws://{}:{}", addr.ip(), addr.port());
        let home_config = not_received_kernel_config(&test_root, &relay_url, "home", false);
        let app_home = Arc::new(Mutex::new(
            DaemonApp::bootstrap(home_config.clone()).expect("home should bootstrap"),
        ));
        let state_home = Arc::new(RwLock::new(RelayClientState::default()));
        let (shutdown_home_tx, shutdown_home_rx) = watch::channel(false);
        let connector_home = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app_home),
            Arc::clone(&state_home),
            shutdown_home_rx,
        ));
        let worker_config = not_received_kernel_config(&test_root, &relay_url, "worker", true);
        let worker_kernel = Some(WorkerKernel::start(&worker_config).await);
        wait_for_daemon_registration(registry.clone(), &home_config.daemon_id).await;
        wait_for_daemon_registration(registry.clone(), &worker_config.daemon_id).await;
        let worker = ClientTarget {
            daemon_id: Some(worker_config.daemon_id.clone()),
            daemon_alias: None,
        };

        let (home_session_id, home_agent_id) = {
            let mut app = app_home.lock().await;
            create_test_session_with_alias(&mut app, "workspace-not-received", "worktree", "home")
        };
        let lease = match send_peer_request_via_relay(
            &app_home,
            &state_home,
            worker.clone(),
            RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: home_config.daemon_id.clone(),
                home_session_id: home_session_id.clone(),
                home_agent_id,
                home_agent_metaagent: false,
                owner_user_id: "user-home".to_string(),
            },
        )
        .await
        .expect("worker should create the execution lease")
        {
            RelayPeerResponse::ExecutionLeaseCreated { lease, .. } => lease,
            other => panic!("unexpected lease response: {other:?}"),
        };
        let leased_agent = match send_peer_request_via_relay(
            &app_home,
            &state_home,
            worker,
            RelayPeerRequest::SpawnLeasedAgent {
                lease_id: lease.id.clone(),
                provider: "managed-dev-stub".to_string(),
                account_profile: "default".to_string(),
                model: Some("native-tui-idle".to_string()),
                effort: None,
                service_tier: None,
                service_tier_inherited: None,
                execution_mode: None,
                permission_level: None,
                workspace_live_sync_mode: None,
                worktree_id: None,
                worktree_placement: None,
            },
        )
        .await
        .expect("worker should spawn the leased agent")
        {
            RelayPeerResponse::LeasedAgentSpawned { leased_agent } => leased_agent,
            other => panic!("unexpected leased-agent response: {other:?}"),
        };
        Self {
            test_root,
            registry,
            relay_url,
            server_shutdown_tx,
            server_task,
            home_config,
            app_home,
            state_home,
            shutdown_home_tx,
            connector_home,
            worker_config,
            worker_kernel,
            home_session_id,
            lease,
            leased_agent,
        }
    }

    fn worker(&self) -> ClientTarget {
        ClientTarget {
            daemon_id: Some(self.worker_config.daemon_id.clone()),
            daemon_alias: None,
        }
    }

    fn profile(&self) -> crate::transport::relay_peer::RelayAgentExecutionProfile {
        crate::transport::relay_peer::RelayAgentExecutionProfile {
            provider: self.leased_agent.provider.clone(),
            account_profile: self.leased_agent.account_profile.clone(),
            model: self.leased_agent.model.clone(),
            effort: self.leased_agent.effort.clone(),
            service_tier: self.leased_agent.service_tier.clone(),
        }
    }

    fn reconcile(&self, home_prompt_id: &str) -> RelayPeerRequest {
        self.reconcile_under(home_prompt_id, &self.lease.id)
    }

    fn reconcile_under(&self, home_prompt_id: &str, execution_lease_id: &str) -> RelayPeerRequest {
        RelayPeerRequest::ReconcileLeasedPromptReceipt {
            leased_agent_id: self.leased_agent.id.clone(),
            home_prompt_id: home_prompt_id.to_string(),
            execution_lease_id: execution_lease_id.to_string(),
        }
    }

    async fn send(
        &self,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, crate::error::DaemonError> {
        send_peer_request_via_relay(&self.app_home, &self.state_home, self.worker(), request).await
    }

    async fn submit(&self, home_prompt_id: &str, prompt: &str) {
        self.send(leased_prompt_submission_request(
            &self.leased_agent.id,
            self.profile(),
            &self.home_session_id,
            &self.lease.home_agent_id,
            home_prompt_id,
            prompt,
        ))
        .await
        .expect("worker should accept the prompt");
    }

    /// Stops the worker kernel and boots it again from its state: like any restart, the worker
    /// no longer holds the leased agent, while its retained receipts and caller bindings remain.
    async fn restart_worker(&mut self) {
        self.worker_kernel
            .take()
            .expect("the worker kernel is running")
            .stop()
            .await;
        for _ in 0..80 {
            if self
                .registry
                .read()
                .await
                .daemon(&self.worker_config.daemon_id)
                .is_none()
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        self.worker_kernel = Some(WorkerKernel::start(&self.worker_config).await);
        wait_for_daemon_registration(self.registry.clone(), &self.worker_config.daemon_id).await;
    }

    async fn stop(self) {
        let _ = self.shutdown_home_tx.send(true);
        self.connector_home
            .await
            .expect("home connector should stop");
        if let Some(worker_kernel) = self.worker_kernel {
            worker_kernel.stop().await;
        }
        let _ = self.server_shutdown_tx.send(());
        self.server_task.await.expect("relay server should stop");
        std::fs::remove_dir_all(self.test_root).expect("isolated test artifacts should clean up");
    }
}

fn not_received_kernel_config(
    test_root: &std::path::Path,
    relay_url: &str,
    name: &str,
    accept_remote_leases: bool,
) -> DaemonConfig {
    let mut config = isolate_test_config(DaemonConfig::for_tests(), test_root, name);
    config.daemon_id = format!("not-received-{name}");
    config.host_machine_id = format!("not-received-{name}-machine");
    config.relay_url = Some(relay_url.to_string());
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    config.accept_remote_leases = accept_remote_leases;
    config
}

fn receipt_of(response: RelayPeerResponse) -> crate::transport::relay_peer::LeasedPromptReceipt {
    match response {
        RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(receipt),
        } => receipt,
        other => panic!("unexpected receipt response: {other:?}"),
    }
}

fn not_received_receipt(
    home_prompt_id: &str,
    execution_lease_id: &str,
) -> crate::transport::relay_peer::LeasedPromptReceipt {
    crate::transport::relay_peer::LeasedPromptReceipt {
        home_prompt_id: home_prompt_id.to_string(),
        worker_provider_run_id: String::new(),
        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
            crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
        ),
        target_home_prompt_id: None,
        execution_lease_id: Some(execution_lease_id.to_string()),
    }
}

#[test]
fn a_prompt_the_worker_never_received_is_fenced_and_its_late_submit_refused() {
    run_async_with_large_test_stack(
        "prompt-not-received-fence",
        a_prompt_the_worker_never_received_is_fenced_and_its_late_submit_refused_async,
    );
}

async fn a_prompt_the_worker_never_received_is_fenced_and_its_late_submit_refused_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let world = NotReceivedWorld::start("prompt-not-received").await;

    // A prompt that did reach the worker keeps its own receipt.
    world
        .submit("home-prompt-received", "received prompt\n")
        .await;
    let received = receipt_of(
        world
            .send(world.reconcile("home-prompt-received"))
            .await
            .expect("worker should reconcile the received prompt"),
    );
    assert_eq!(
        received.phase,
        crate::transport::relay_peer::LeasedPromptReceiptPhase::Active
    );

    // One that never arrived is recorded as not received, once and for good.
    let missing = "home-prompt-never-received";
    let fenced = receipt_of(
        world
            .send(world.reconcile(missing))
            .await
            .expect("worker should reconcile the missing prompt"),
    );
    assert_eq!(fenced, not_received_receipt(missing, &world.lease.id));
    let again = receipt_of(
        world
            .send(world.reconcile(missing))
            .await
            .expect("worker should answer the same reconciliation again"),
    );
    assert_eq!(again, fenced);

    // Its submit, arriving late, is not admitted.
    let late = world
        .send(leased_prompt_submission_request(
            &world.leased_agent.id,
            world.profile(),
            &world.home_session_id,
            &world.lease.home_agent_id,
            missing,
            "late prompt\n",
        ))
        .await
        .expect_err("a late submit of a not-received prompt must be refused");
    assert!(
        late.to_string().contains("fences this home prompt"),
        "unexpected refusal: {late}"
    );

    world.stop().await;
}

// Live cell F after C: the home's submit was lost, and the worker restarted and no longer holds
// the leased agent. The worker answers the reconciliation itself, encrypted for the home, so the
// home settles on an authenticated answer for the exact prompt and lease, never on a relay error.
#[test]
fn a_restarted_worker_that_lost_the_leased_agent_answers_its_prompt_not_received() {
    run_async_with_large_test_stack(
        "prompt-not-received-agent-lost",
        a_restarted_worker_that_lost_the_leased_agent_answers_its_prompt_not_received_async,
    );
}

async fn a_restarted_worker_that_lost_the_leased_agent_answers_its_prompt_not_received_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let mut world = NotReceivedWorld::start("prompt-agent-lost").await;
    world
        .submit("home-prompt-admitted", "admitted prompt\n")
        .await;

    world.restart_worker().await;
    match world
        .send(RelayPeerRequest::GetLeasedPromptReceipt {
            leased_agent_id: world.leased_agent.id.clone(),
            home_prompt_id: "home-prompt-only-read".to_string(),
        })
        .await
    {
        Err(crate::error::DaemonError::RelayTransport { code, .. }) => {
            assert_eq!(code, "leased_agent_not_found");
        }
        other => panic!("the restarted worker no longer holds the leased agent, got {other:?}"),
    }

    let lost = "home-prompt-lost-with-the-agent";
    let answer = receipt_of(
        world
            .send(world.reconcile(lost))
            .await
            .expect("the worker answers the reconciliation of a prompt for its lost agent"),
    );
    assert_eq!(answer, not_received_receipt(lost, &world.lease.id));
    assert_eq!(
        receipt_of(
            world
                .send(world.reconcile(lost))
                .await
                .expect("the same reconciliation is answered again"),
        ),
        answer
    );

    // The answer is for the exact lease: one the home does not hold is refused, not answered.
    assert!(world
        .send(world.reconcile_under(lost, "another-execution-lease"))
        .await
        .is_err());

    // A prompt the worker admitted before it restarted keeps its own receipt.
    let admitted = receipt_of(
        world
            .send(world.reconcile("home-prompt-admitted"))
            .await
            .expect("the worker answers with the retained receipt"),
    );
    assert_eq!(
        admitted.phase,
        crate::transport::relay_peer::LeasedPromptReceiptPhase::Active
    );
    assert!(!admitted.worker_provider_run_id.is_empty());

    // Another authenticated home cannot reconcile the leased agent's prompts.
    let other_home_config =
        not_received_kernel_config(&world.test_root, &world.relay_url, "other-home", false);
    assert_ne!(
        other_home_config.relay_public_key,
        world.home_config.relay_public_key
    );
    let app_other_home = Arc::new(Mutex::new(
        DaemonApp::bootstrap(other_home_config.clone()).expect("other home should bootstrap"),
    ));
    let state_other_home = Arc::new(RwLock::new(RelayClientState::default()));
    let (shutdown_other_home_tx, shutdown_other_home_rx) = watch::channel(false);
    let connector_other_home = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app_other_home),
        Arc::clone(&state_other_home),
        shutdown_other_home_rx,
    ));
    wait_for_daemon_registration(world.registry.clone(), &other_home_config.daemon_id).await;
    match send_peer_request_via_relay(
        &app_other_home,
        &state_other_home,
        world.worker(),
        world.reconcile("home-prompt-of-another-home"),
    )
    .await
    {
        Err(crate::error::DaemonError::RelayTransport { code, .. }) => {
            assert_eq!(code, "unauthorized");
        }
        other => panic!("a different home must be refused, got {other:?}"),
    }
    let _ = shutdown_other_home_tx.send(true);
    connector_other_home
        .await
        .expect("other home connector should stop");

    world.stop().await;
}

// The worker restarted after it durably recorded a prompt's admission as Dispatching and before
// it recorded the outcome. No admission can finish it any more, so the worker settles it, once
// and durably, by what its receipt shows: before the provider run was bound the prompt never
// reached the provider; after it, the turn may have started and was interrupted.
#[test]
fn a_worker_restarted_at_the_dispatching_boundary_settles_its_interrupted_admission() {
    run_async_with_large_test_stack(
        "prompt-admission-interrupted",
        a_worker_restarted_at_the_dispatching_boundary_settles_its_interrupted_admission_async,
    );
}

async fn a_worker_restarted_at_the_dispatching_boundary_settles_its_interrupted_admission_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let mut world = NotReceivedWorld::start("prompt-admission-interrupted").await;
    let before_provider = "home-prompt-dispatching-before-provider";
    let maybe_started = "home-prompt-dispatching-maybe-started";
    {
        let worker = world
            .worker_kernel
            .as_ref()
            .expect("the worker kernel is running");
        let mut app = worker.app.lock().await;
        let mut lease_runtime = crate::app::RemoteLeaseRuntime::new(&mut app);
        // The admission's own durable writes, up to where the worker stopped.
        for home_prompt_id in [before_provider, maybe_started] {
            lease_runtime
                .begin_leased_prompt_receipt(&world.leased_agent.id, home_prompt_id)
                .expect("the Dispatching receipt is durable");
        }
        lease_runtime
            .update_leased_prompt_receipt(
                &world.leased_agent.id,
                maybe_started,
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Dispatching,
                Some("worker-run-maybe-started"),
            )
            .expect("the bound provider run is durable");
    }
    world.restart_worker().await;

    let interrupted = crate::transport::relay_peer::LeasedPromptReceipt {
        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
            crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
        ),
        ..not_received_receipt(maybe_started, &world.lease.id)
    };
    for _ in 0..2 {
        assert_eq!(
            receipt_of(
                world
                    .send(world.reconcile(before_provider))
                    .await
                    .expect("the worker settles an admission that never reached the provider"),
            ),
            not_received_receipt(before_provider, &world.lease.id)
        );
        assert_eq!(
            receipt_of(
                world
                    .send(world.reconcile(maybe_started))
                    .await
                    .expect("the worker settles an admission that may have started"),
            ),
            interrupted
        );
        assert!(world
            .send(world.reconcile_under(maybe_started, "another-execution-lease"))
            .await
            .is_err());
        // The settlement is durable: the next restart answers the same.
        world.restart_worker().await;
    }

    world.stop().await;
}

// An idle leased agent has no prompt receipt; after a restart only the lease retained with its
// caller binding says which lease it belonged to.
#[test]
fn a_restarted_worker_answers_an_idle_lost_agent_only_for_its_retained_lease() {
    run_async_with_large_test_stack(
        "prompt-not-received-idle-lease",
        a_restarted_worker_answers_an_idle_lost_agent_only_for_its_retained_lease_async,
    );
}

async fn a_restarted_worker_answers_an_idle_lost_agent_only_for_its_retained_lease_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let mut world = NotReceivedWorld::start("prompt-idle-lease").await;
    world.restart_worker().await;

    let prompt = "home-prompt-of-an-idle-agent";
    assert!(world
        .send(world.reconcile_under(prompt, "another-execution-lease"))
        .await
        .is_err());
    assert_eq!(
        receipt_of(
            world
                .send(world.reconcile(prompt))
                .await
                .expect("the worker answers for the lease it retained"),
        ),
        not_received_receipt(prompt, &world.lease.id)
    );

    world.stop().await;
}

/// Row 3317: the home says whether a guest's words are in the turn of its leased agent, with the prompt or with a
/// message into the running turn. The worker keeps it on its own agent, where every reach is judged.
#[test]
fn row_3317_the_worker_knows_that_a_leased_turn_is_a_guests() {
    run_async_with_large_test_stack("leased-turn-of-a-guest", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = NotReceivedWorld::start("leased-turn-of-a-guest").await;
        let marked = || async {
            let worker = world.worker_kernel.as_ref().expect("the worker runs");
            let app = worker.app.lock().await;
            let leased = app.leased_agents.get(&world.leased_agent.id);
            let backing = leased.expect("leased here").backing_agent_id.clone();
            let agent = app.agents().get_agent(&backing).expect("its agent");
            agent.guest().is_some()
        };
        world.submit("owners-turn", "for the owner\n").await;
        assert!(!marked().await, "the owner's turn");

        let steer = |for_a_guest| RelayPeerRequest::SteerLeasedPrompt {
            leased_agent_id: world.leased_agent.id.clone(),
            steer_id: format!("steer-{for_a_guest}"),
            target_home_prompt_id: "owners-turn".to_string(),
            prompt: "one more thing\n".to_string(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            for_a_guest,
        };
        let _ = world.send(steer(false)).await;
        assert!(!marked().await, "the owner writes into it");
        let _ = world.send(steer(true)).await;
        assert!(marked().await, "a guest writes into it");
        let _ = world.send(steer(false)).await;
        assert!(marked().await, "their words stay in this turn");

        // The turn ends; the next one is the owner's again.
        {
            let worker = world.worker_kernel.as_ref().expect("the worker runs");
            let mut app = worker.app.lock().await;
            let leased = app.leased_agents.get_mut(&world.leased_agent.id);
            leased.expect("leased here").active_home_prompt_id = None;
        }
        let _ = world
            .send(leased_prompt_submission_request(
                &world.leased_agent.id,
                world.profile(),
                &world.home_session_id,
                &world.lease.home_agent_id,
                "owners-next-turn",
                "for the owner again\n",
            ))
            .await;
        assert!(!marked().await, "the owner's next turn");
        world.stop().await;
    });
}
