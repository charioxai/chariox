//! "Send now" on a queued message for an agent on another machine, pressed while that machine
//! is still starting the turn: the worker refuses it. The message stays queued at the home and
//! goes out once as the next turn, also when the worker restarts right after its refusal.
use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

const WAITING: &str = "WAITING_MESSAGE_MARKER\n";

impl RemoteQueueFixture {
    pub(super) async fn set_worker_turn(&self, status: PromptStatus) {
        let mut worker = self.app_worker.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut worker)
            .leased_agent_snapshot_for_test(&self.leased_agent_id)
            .expect("worker leased agent should exist");
        let session = worker
            .sessions()
            .get_session(&leased.backing_session_id)
            .expect("worker Room should load");
        worker
            .prompt_state_owner()
            .set_active_prompt_status_for_test(&session, &leased.backing_agent_id, status);
    }

    /// The message reaches the worker's provider before the worker has recorded the turn as running.
    /// A state that a test sets in between is overwritten by that record.
    async fn wait_for_running_worker_turn(&self) {
        for _ in 0..400 {
            let running = {
                let mut worker = self.app_worker.lock().await;
                let leased = RemoteLeaseRuntime::new(&mut worker)
                    .leased_agent_snapshot_for_test(&self.leased_agent_id)
                    .expect("worker leased agent should exist");
                worker
                    .prompt_owner_active_prompt_for_agent(
                        &leased.backing_session_id,
                        &leased.backing_agent_id,
                    )
                    .expect("worker prompt should load")
                    .is_some_and(|active| {
                        active.status() == PromptStatus::Running
                            && active.durable_delivery_phase()
                                == Some(DurablePromptDeliveryPhase::Delivered)
                    })
            };
            if running {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!("the worker should record its turn as running");
    }

    /// The worker writes down its own delivery after the home has. That sets a turn that is still
    /// starting to running, so a test that turns it back must come after it.
    async fn wait_for_the_workers_own_delivery(&self) {
        for _ in 0..400 {
            {
                let mut worker = self.app_worker.lock().await;
                let leased = RemoteLeaseRuntime::new(&mut worker)
                    .leased_agent_snapshot_for_test(&self.leased_agent_id)
                    .expect("worker leased agent should exist");
                let session = worker
                    .sessions()
                    .get_session(&leased.backing_session_id)
                    .expect("worker Room should load");
                if worker
                    .prompt_state_owner()
                    .active_prompt_for_agent(&session, &leased.backing_agent_id)
                    .is_some_and(|prompt| {
                        prompt.durable_delivery_phase()
                            == Some(DurablePromptDeliveryPhase::Delivered)
                    })
                {
                    return;
                }
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!("the worker never wrote down that it delivered its turn");
    }

    async fn worker_deliveries(&self) -> usize {
        self.app_worker
            .lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .filter(|record| String::from_utf8_lossy(&record.bytes).contains(WAITING.trim()))
            .count()
    }

    /// The worker's process ends and starts again on the same state.
    pub(super) async fn restart_worker(&mut self) -> Box<dyn std::any::Any + Send + Sync> {
        let _ = self.shutdown_worker.send(true);
        (&mut self.connector_worker)
            .await
            .expect("old worker connector should stop");
        self.app_worker
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("old worker provider should stop");
        tokio::time::timeout(Duration::from_secs(10), async {
            while self
                .registry
                .read()
                .await
                .daemon(&self.config_worker.daemon_id)
                .is_some()
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the old worker should leave the relay");
        // The home's own app stands in while the old worker's is dropped.
        self.app_worker = Arc::clone(&self.app_home);
        let app =
            crate::test_support::bootstrap_after_test_owner_exit(self.config_worker.clone()).await;
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                Arc::clone(&app),
                crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
            ),
        );
        let recovery = router.runtime_state().spawn_durable_restart_recovery();
        let (stop, stop_rx) = watch::channel(false);
        self.shutdown_worker = stop;
        let state = app.lock().await.relay_client_state();
        self.connector_worker = tokio::spawn(async move {
            crate::transport::relay_client::run_daemon_relay_connector_with_router(
                router, state, stop_rx,
            )
            .await;
        });
        self.app_worker = app;
        wait_for_daemon_registration(self.registry.clone(), &self.config_worker.daemon_id).await;
        Box::new(recovery)
    }

    pub(super) async fn project_first_completion(&self, first: &str, worker_run_id: String) {
        let event = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: self.session_id.clone(),
            home_agent_id: self.agent_id.clone(),
            provider_run_id: worker_run_id,
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                owner_cancellations_delivered: false,
                failure: None,
                message_id: "first-turn-completed".to_string(),
                completed_at_ms: crate::session::unix_epoch_ms(),
                home_prompt_id: Some(first.to_string()),
                provider_termination: None,
            }],
        };
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &self.config_worker.relay_private_key,
            &self.config_home.relay_public_key,
            &serde_json::to_vec(&event).expect("projection should serialize"),
        )
        .expect("projection should encrypt");
        handle_daemon_peer_event(
            &self.router,
            &self.state_home,
            &self.config_worker.daemon_id,
            None,
            encrypted,
        )
        .await
        .expect("worker completion should project to the home");
    }
}

async fn refused_then_delivered_once(name: &str, restart: bool) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let mut fixture = RemoteQueueFixture::start(name).await;
    let PromptSubmissionOutcome::Started { prompt: first } = fixture
        .submit(&fixture.attachment_id, "FIRST_REMOTE_TURN\n")
        .await
    else {
        panic!("first remote prompt should start");
    };
    fixture
        .wait_for_delivered_prompt("FIRST_REMOTE_TURN\n")
        .await;
    let PromptSubmissionOutcome::Queued { prompt: waiting } =
        fixture.submit(&fixture.attachment_id, WAITING).await
    else {
        panic!("the second message should wait");
    };
    fixture.wait_for_running_worker_turn().await;
    fixture.wait_for_the_workers_own_delivery().await;
    fixture.set_worker_turn(PromptStatus::Dispatching).await;
    let request = LocalDaemonRequest::SteerQueuedPrompt(crate::local::SteerQueuedPromptRequest {
        session_id: fixture.session_id.clone(),
        attachment_id: fixture.attachment_id.clone(),
        target_agent_id: fixture.agent_id.clone(),
        prompt_id: waiting.id().to_string(),
    });
    let command = KernelCommand::from_local_request("send-now", None, None, &request);
    let refusal = fixture
        .router
        .dispatch(command, request)
        .await
        .expect_err("a worker that is still starting the turn takes no steer");
    let DaemonError::RemoteQueuedSteerUnconfirmed { held: true, cause } = &refusal else {
        panic!("the message must be held at the home: {refusal:?}");
    };
    assert!(
        cause.to_string().contains("`prompt_steer_rejected`"),
        "the worker itself must refuse, by the code that crosses the relay: {cause}"
    );
    assert_plain_waiting_words(&refusal);
    assert_eq!(fixture.worker_deliveries().await, 0);
    assert_eq!(
        fixture.queued_prompt_texts().await,
        vec![WAITING.to_string()],
        "a refused message stays where it was"
    );

    let mut recovery = None;
    if restart {
        recovery = Some(fixture.restart_worker().await);
        assert_eq!(
            fixture.queued_prompt_texts().await,
            vec![WAITING.to_string()],
            "a worker restart takes nothing out of the home's queue"
        );
    } else {
        fixture.set_worker_turn(PromptStatus::Running).await;
        let run = fixture.complete_worker_turn().await;
        fixture.project_first_completion(first.id(), run).await;
    }
    for _ in 0..2_400 {
        if fixture.worker_deliveries().await > 0 {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    // Long enough for a second copy to show.
    sleep(Duration::from_millis(1_500)).await;
    let seen = (
        fixture.worker_deliveries().await,
        fixture.queued_prompt_texts().await.len(),
    );
    assert_eq!(
        seen,
        (1, 0),
        "the message reaches the agent once and leaves the queue; home active: {:?}",
        fixture.home_active_prompt().await
    );
    drop(recovery);
    fixture
        .app_worker
        .lock()
        .await
        .teardown_provider_processes(Some("managed-dev-stub"), true)
        .expect("clean the fixture's provider processes");
    fixture.shutdown().await;
}

#[test]
fn a_steer_refused_by_a_starting_worker_goes_out_once_as_the_next_turn() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("steer-refused", || {
        refused_then_delivered_once("steer-refused", false)
    });
}

#[test]
fn a_steer_refused_by_a_worker_that_then_restarts_goes_out_once() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("steer-refused-restart", || {
        refused_then_delivered_once("steer-refused-restart", true)
    });
}
