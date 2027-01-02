// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Home-side queue settlement for prompts sent to a leased worker agent.

use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::session::{
    DurablePromptDeliveryPhase, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
};
use crate::transport::relay_peer::{RelayPeerEvent, RelayProjectedCompletion};

struct RemoteQueueFixture {
    config_home: DaemonConfig,
    config_worker: DaemonConfig,
    app_home: Arc<Mutex<DaemonApp>>,
    app_worker: Arc<Mutex<DaemonApp>>,
    state_home: Arc<tokio::sync::RwLock<RelayClientState>>,
    router: Arc<crate::runtime::router::CommandRouter>,
    session_id: String,
    attachment_id: String,
    agent_id: String,
    leased_agent_id: String,
    shutdown_home: watch::Sender<bool>,
    shutdown_worker: watch::Sender<bool>,
    connector_home: tokio::task::JoinHandle<()>,
    connector_worker: tokio::task::JoinHandle<()>,
    registry: Arc<tokio::sync::RwLock<chariox_relay::server::RelayRegistry>>,
    server_shutdown: oneshot::Sender<()>,
    server_task: tokio::task::JoinHandle<()>,
}

impl RemoteQueueFixture {
    async fn start(name: &str) -> Self {
        Self::start_with_relay_timeout(name, 60_000).await
    }

    async fn start_with_relay_timeout(name: &str, relay_request_timeout_ms: u64) -> Self {
        let server = RelayServer::new(RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: Some("secret".to_string()),
        });
        let listener = server
            .bind_listener()
            .await
            .expect("relay listener should bind");
        let addr = listener.local_addr().expect("listener should have addr");
        let registry = server.registry();
        let (server_shutdown, server_shutdown_rx) = oneshot::channel::<()>();
        let server_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        });
        let relay_url = format!("ws://{}:{}", addr.ip(), addr.port());

        let mut config_worker = DaemonConfig::for_tests();
        config_worker.daemon_id = format!("{name}-worker");
        config_worker.host_machine_id = format!("{name}-worker-machine");
        config_worker.machine_name_for_tests = Some(format!("{name}-builder"));
        config_worker.relay_url = Some(relay_url.clone());
        config_worker.relay_token = Some("secret".to_string());
        config_worker.relay_heartbeat_ms = 50;
        config_worker.relay_request_timeout_ms = relay_request_timeout_ms;
        config_worker.accept_remote_leases = true;
        let app_worker = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config_worker.clone()).expect("worker daemon should bootstrap"),
        ));
        let state_worker = app_worker.lock().await.relay_client_state();
        let (shutdown_worker, shutdown_worker_rx) = watch::channel(false);
        let connector_worker = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app_worker),
            state_worker,
            shutdown_worker_rx,
        ));
        wait_for_daemon_registration(registry.clone(), &config_worker.daemon_id).await;

        let mut config_home = DaemonConfig::for_tests();
        config_home.daemon_id = format!("{name}-home");
        config_home.host_machine_id = format!("{name}-home-machine");
        config_home.relay_url = Some(relay_url);
        config_home.relay_token = Some("secret".to_string());
        config_home.relay_heartbeat_ms = 50;
        let app_home = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config_home.clone()).expect("home daemon should bootstrap"),
        ));
        let state_home = app_home.lock().await.relay_client_state();
        let (shutdown_home, shutdown_home_rx) = watch::channel(false);
        let connector_home = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app_home),
            Arc::clone(&state_home),
            shutdown_home_rx,
        ));
        wait_for_daemon_registration(registry.clone(), &config_home.daemon_id).await;
        refresh_remote_inventory_projection_for_app_with_relay_state(&app_home)
            .await
            .expect("home remote inventory should refresh");

        let (session_id, attachment_id, agent_id, leased_agent_id) = {
            let mut app = app_home.lock().await;
            let session_id = create_test_session(&mut app, "workspace-home", "worktree-home");
            let attachment_id = attach_test_client(
                &mut app,
                &session_id,
                "home-client",
                ClientCapabilityLevel::InteractiveStructured,
            );
            // The idle stub keeps each worker turn open until the test settles it.
            let agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&session_id, "managed-dev-stub")
                        .with_model("native-tui-idle")
                        .with_kernel(&config_worker.daemon_id),
                )
                .expect("remote agent should spawn");
            let leased_agent_id = agent
                .remote_execution()
                .expect("agent should be leased to the worker")
                .leased_agent_id
                .clone();
            (
                session_id,
                attachment_id,
                agent.id().to_string(),
                leased_agent_id,
            )
        };
        let router = Arc::new(
            crate::runtime::router::CommandRouter::with_interactive_capacity(
                Arc::clone(&app_home),
                1,
            ),
        );
        Self {
            config_home,
            config_worker,
            app_home,
            app_worker,
            state_home,
            router,
            session_id,
            attachment_id,
            agent_id,
            leased_agent_id,
            shutdown_home,
            shutdown_worker,
            connector_home,
            connector_worker,
            registry,
            server_shutdown,
            server_task,
        }
    }

    async fn dispatch(&self, command_id: &str, request: LocalDaemonRequest) -> LocalDaemonResponse {
        let command = KernelCommand::from_local_request(command_id, None, None, &request);
        self.router
            .dispatch(command, request)
            .await
            .unwrap_or_else(|error| panic!("{command_id} should succeed: {error}"))
    }

    async fn submit(
        &self,
        attachment_id: &str,
        prompt: &str,
    ) -> PromptSubmissionOutcome<crate::local::PromptReceipt> {
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            session_id: self.session_id.clone(),
            attachment_id: attachment_id.to_string(),
            target_agent_id: Some(self.agent_id.clone()),
            prompt: prompt.to_string(),
            attachments: Vec::new(),
        });
        let LocalDaemonResponse::PromptSubmitted { outcome, .. } = self
            .dispatch(&format!("submit-{}", prompt.trim()), request)
            .await
        else {
            panic!("prompt submission should answer with PromptSubmitted");
        };
        outcome
    }

    /// Submits from a short-lived client that disconnects before its prompt
    /// runs, as one-shot CLI drivers do.
    async fn submit_and_detach(&self, client_id: &str, prompt: &str) {
        let attachment_id = attach_test_client(
            &mut *self.app_home.lock().await,
            &self.session_id,
            client_id,
            ClientCapabilityLevel::FullTerminal,
        );
        assert!(matches!(
            self.submit(&attachment_id, prompt).await,
            PromptSubmissionOutcome::Queued { .. }
        ));
        self.dispatch(
            &format!("detach-{client_id}"),
            LocalDaemonRequest::DetachFromSession(DetachFromSessionRequest { attachment_id }),
        )
        .await;
    }

    async fn home_active_prompt(&self) -> Option<PromptQueueItem> {
        self.app_home
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent(&self.session_id, &self.agent_id)
            .expect("home prompt state should load")
    }

    async fn binding(&self) -> crate::agent::RemoteAgentBinding {
        let app = self.app_home.lock().await;
        let agent = app
            .agents()
            .get_agent(&self.agent_id)
            .expect("home agent should load");
        agent
            .remote_execution()
            .cloned()
            .expect("the agent should run on the worker")
    }

    async fn worker_active_home_prompt_id(&self) -> Option<String> {
        // A restart can replace the lease created by the fixture.
        let binding = self.binding().await;
        let mut worker = self.app_worker.lock().await;
        RemoteLeaseRuntime::new(&mut worker)
            .leased_agent_snapshot_for_test(&binding.leased_agent_id)?
            .active_home_prompt_id
    }

    /// Settles the worker's active turn and returns its provider run id.
    async fn complete_worker_turn(&self) -> String {
        let mut worker = self.app_worker.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut worker)
            .leased_agent_snapshot_for_test(&self.leased_agent_id)
            .expect("worker leased agent should exist");
        let run_id = worker
            .providers()
            .get_run_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
            .expect("worker run should exist")
            .id()
            .to_string();
        worker
            .complete_active_prompt(
                &leased.backing_session_id,
                &leased.backing_agent_id,
                Some(&run_id),
            )
            .expect("worker turn should settle");
        run_id
    }

    /// Waits until the worker runs the home prompt with this text.
    async fn wait_for_delivered_prompt(&self, text: &str) -> PromptQueueItem {
        for _ in 0..400 {
            if let Some(active) = self.home_active_prompt().await {
                if active.prompt() == text
                    && active.durable_delivery_phase()
                        == Some(DurablePromptDeliveryPhase::Delivered)
                    && self.worker_active_home_prompt_id().await.as_deref() == Some(active.id())
                {
                    return active;
                }
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "`{text}` was not delivered to the worker; home active prompt: {:?}, worker home prompt: {:?}",
            self.home_active_prompt().await,
            self.worker_active_home_prompt_id().await,
        );
    }

    async fn queued_prompt_texts(&self) -> Vec<String> {
        let app = self.app_home.lock().await;
        let session = app
            .sessions()
            .get_session(&self.session_id)
            .expect("home session should load");
        app.prompt_state_owner()
            .state_parts(&session, &self.agent_id)
            .1
            .iter()
            .map(|prompt| prompt.prompt().to_string())
            .collect()
    }

    async fn shutdown(self) {
        let _ = self.shutdown_home.send(true);
        let _ = self.shutdown_worker.send(true);
        self.connector_home
            .await
            .expect("home connector should join");
        self.connector_worker
            .await
            .expect("worker connector should join");
        let _ = self.server_shutdown.send(());
        self.server_task.await.expect("relay server should join");
    }
}

#[test]
fn remote_completion_dispatches_prompts_queued_by_detached_clients() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queue-completion", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("remote-queue-completion").await;

        let PromptSubmissionOutcome::Started { prompt: first } = fixture
            .submit(&fixture.attachment_id, "FIRST_REMOTE_TURN\n")
            .await
        else {
            panic!("first remote prompt should start");
        };
        fixture
            .wait_for_delivered_prompt("FIRST_REMOTE_TURN\n")
            .await;
        fixture
            .submit_and_detach("one-shot-a", "QUEUED_AFTER_DETACH_A\n")
            .await;
        fixture
            .submit_and_detach("one-shot-b", "QUEUED_AFTER_DETACH_B\n")
            .await;

        // The worker finishes the first turn and reports it to the home.
        let worker_run_id = fixture.complete_worker_turn().await;
        let event = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: fixture.session_id.clone(),
            home_agent_id: fixture.agent_id.clone(),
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
                message_id: "first-remote-turn-completed".to_string(),
                completed_at_ms: crate::session::unix_epoch_ms(),
                home_prompt_id: Some(first.id().to_string()),
                provider_termination: None,
            }],
        };
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &fixture.config_worker.relay_private_key,
            &fixture.config_home.relay_public_key,
            &serde_json::to_vec(&event).expect("projection should serialize"),
        )
        .expect("projection should encrypt");
        handle_daemon_peer_event(
            &fixture.router,
            &fixture.state_home,
            &fixture.config_worker.daemon_id,
            None,
            encrypted,
        )
        .await
        .expect("worker completion should project to the home");

        let promoted = fixture
            .wait_for_delivered_prompt("QUEUED_AFTER_DETACH_A\n")
            .await;
        assert_eq!(promoted.status(), PromptStatus::Running);
        assert_eq!(
            fixture.queued_prompt_texts().await,
            vec!["QUEUED_AFTER_DETACH_B\n".to_string()],
            "only the promoted prompt may leave the queue"
        );

        // The home keeps draining the promoted worker turn, so its completion
        // settles it and promotes the last queued prompt without a push.
        fixture.complete_worker_turn().await;
        fixture
            .wait_for_delivered_prompt("QUEUED_AFTER_DETACH_B\n")
            .await;
        assert!(fixture.queued_prompt_texts().await.is_empty());

        fixture.shutdown().await;
    });
}

#[test]
fn remote_cancel_reconciles_a_prompt_the_worker_never_started() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queue-cancel", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("remote-queue-cancel").await;

        // Leave the home holding an admitted prompt whose worker dispatch has
        // not run yet, the state a lost or delayed dispatch leaves behind.
        let (stuck, held_dispatch) = {
            let mut app = fixture.app_home.lock().await;
            let queued = PromptQueueItem::new(
                "pending-draft:stuck",
                &fixture.attachment_id,
                &fixture.agent_id,
                "STUCK_HOME_PROMPT\n",
                PromptStatus::Queued,
            );
            app.prompt_owner_submit_prepared_prompt(&fixture.session_id, queued, true)
                .expect("stuck prompt should queue");
            let (stuck, intent) = crate::app::KernelAgentService::new(&mut app)
                .admit_next_queued_remote_prompt(&fixture.session_id, &fixture.agent_id, None)
                .expect("stuck prompt should be admitted")
                .expect("stuck prompt should become active");
            (stuck, intent.dispatch)
        };
        assert_eq!(stuck.status(), PromptStatus::Dispatching);
        assert_eq!(
            stuck.durable_delivery_phase(),
            Some(DurablePromptDeliveryPhase::Accepted)
        );
        assert_eq!(held_dispatch.prompt_id, stuck.id());
        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "QUEUED_BEHIND_STUCK\n")
                .await,
            PromptSubmissionOutcome::Queued { .. }
        ));

        // The worker never received this prompt, so cancellation cannot ask it
        // to stop anything: the home durably records the intent and holds the
        // prompt until its dispatch observes it.
        let LocalDaemonResponse::PromptCancelled { cancellation } = fixture
            .dispatch(
                "cancel-stuck",
                LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
                    session_id: fixture.session_id.clone(),
                    attachment_id: fixture.attachment_id.clone(),
                    target_agent_id: Some(fixture.agent_id.clone()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                }),
            )
            .await
        else {
            panic!("cancellation should answer with PromptCancelled");
        };
        assert_eq!(cancellation.prompt.id(), stuck.id());
        assert_eq!(cancellation.prompt.status(), PromptStatus::Cancelling);

        // The held dispatch now runs. It must settle the cancelled prompt
        // without submitting it and hand the queue to the next prompt, so the
        // agent is not left blocked behind a turn its worker never started.
        fixture
            .router
            .runtime_state()
            .spawn_remote_prompt_dispatch(held_dispatch);
        let promoted = fixture
            .wait_for_delivered_prompt("QUEUED_BEHIND_STUCK\n")
            .await;
        assert_ne!(promoted.id(), stuck.id());
        assert!(fixture.queued_prompt_texts().await.is_empty());
        let settlement = fixture
            .app_home
            .lock()
            .await
            .operational_history_store()
            .load_prompt_settlement_event(&fixture.session_id, &fixture.agent_id, stuck.id())
            .expect("settlement history should load")
            .expect("the cancelled prompt should have a durable settlement");
        assert_eq!(
            settlement
                .metadata
                .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                .and_then(serde_json::Value::as_str),
            Some("cancelled")
        );
        {
            let mut worker = fixture.app_worker.lock().await;
            assert!(
                !RemoteLeaseRuntime::new(&mut worker)
                    .leased_prompt_receipt_recorded(&fixture.leased_agent_id, stuck.id()),
                "the cancelled prompt must never reach the worker"
            );
        }

        fixture.shutdown().await;
    });
}

mod held_after_worker_restart;
mod leased_popup;
mod steer_order;
mod steer_refused_by_worker;

/// Row 2087: a message that waits behind a running turn is sent after both machines were updated,
/// though the binding still names the format the worker spoke when the lease was made.
#[test]
fn a_message_queued_before_both_machines_were_updated_is_sent_when_the_turn_ends() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queue-after-update", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("remote-queue-after-update").await;

        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "RUNNING_THROUGH_THE_UPDATE\n")
                .await,
            PromptSubmissionOutcome::Started { .. }
        ));
        fixture
            .wait_for_delivered_prompt("RUNNING_THROUGH_THE_UPDATE\n")
            .await;
        for prompt in ["QUEUED_A\n", "QUEUED_B\n"] {
            assert!(matches!(
                fixture.submit(&fixture.attachment_id, prompt).await,
                PromptSubmissionOutcome::Queued { .. }
            ));
        }
        let mut before_update = fixture.binding().await;
        before_update.relay_peer_protocol_version =
            Some(crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1);
        fixture
            .app_home
            .lock()
            .await
            .agents()
            .bind_remote_execution(&fixture.agent_id, before_update.clone())
            .expect("the binding from before the update should be stored");

        for prompt in ["QUEUED_A\n", "QUEUED_B\n"] {
            fixture.complete_worker_turn().await;
            fixture.wait_for_delivered_prompt(prompt).await;
        }
        assert!(fixture.queued_prompt_texts().await.is_empty());
        let after = fixture.binding().await;
        assert_eq!(after.leased_agent_id, before_update.leased_agent_id);
        assert_eq!(
            after.relay_peer_protocol_version,
            Some(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION)
        );

        fixture.shutdown().await;
    });
}

/// Row 2087: a worker that is about to replace its program has already put the home's reader away
/// and answers one more read with "attachment not found". The turn runs on in the next program, so
/// the home keeps reading: it sees the turn end, and the message behind it is sent.
#[test]
fn a_turn_is_read_to_its_end_after_its_worker_put_the_reader_away_for_an_update() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queue-reader-away", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("remote-queue-reader-away").await;

        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "RUNNING_THROUGH_THE_UPDATE\n")
                .await,
            PromptSubmissionOutcome::Started { .. }
        ));
        fixture
            .wait_for_delivered_prompt("RUNNING_THROUGH_THE_UPDATE\n")
            .await;
        assert!(matches!(
            fixture.submit(&fixture.attachment_id, "QUEUED_A\n").await,
            PromptSubmissionOutcome::Queued { .. }
        ));

        let reader = {
            let mut worker = fixture.app_worker.lock().await;
            let leased = RemoteLeaseRuntime::new(&mut worker)
                .leased_agent_snapshot_for_test(&fixture.leased_agent_id)
                .expect("worker leased agent should exist");
            let mut sessions = worker.sessions_mut();
            worker
                .attachments()
                .detach(&mut sessions, &leased.backing_attachment_id)
                .expect("the worker should put the home's reader away")
        };
        // The home reads a running turn twice a second, so it meets the missing reader here.
        sleep(Duration::from_millis(1500)).await;
        {
            let worker = fixture.app_worker.lock().await;
            let mut sessions = worker.sessions_mut();
            worker
                .attachments()
                .restore_attachment(&mut sessions, reader)
                .expect("the next program should bring the reader back");
        }

        fixture.complete_worker_turn().await;
        fixture.wait_for_delivered_prompt("QUEUED_A\n").await;
        assert!(fixture.queued_prompt_texts().await.is_empty());

        fixture.shutdown().await;
    });
}

/// Row 2087: the earlier projection drain can exit during promotion after
/// the worker loses a lease. The successor's dispatch must start its own
/// drain so completion settles on home without a further user prompt.
#[test]
fn inline_promoted_successor_after_stale_lease_starts_projection_drain_and_settles() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queue-inline-drain", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let fixture = RemoteQueueFixture::start("remote-queue-inline-drain").await;

        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "FIRST_BEFORE_UPDATE\n")
                .await,
            PromptSubmissionOutcome::Started { .. }
        ));
        fixture
            .wait_for_delivered_prompt("FIRST_BEFORE_UPDATE\n")
            .await;
        assert!(matches!(
            fixture
                .submit(&fixture.attachment_id, "QUEUED_INLINE_AFTER_UPDATE\n")
                .await,
            PromptSubmissionOutcome::Queued { .. }
        ));

        // Hold the projection serial lock so the prior projection drain cannot race into a
        // worker RPC while we forget the worker lease, then hold the worker app lock across
        // inline promotion so the worker lease refresh pauses while the promoted successor
        // is Accepted/Dispatching. Once the successor is promoted, releasing the serial lock
        // lets the prior drain tick, observe Accepted/Dispatching, and exit cleanly.
        let stale_binding = fixture.binding().await;
        let stale_run = stale_binding
            .active_worker_provider_run_id
            .clone()
            .expect("active worker run");
        let runtime_state = fixture.router.runtime_state().clone();
        let drain_key = (fixture.session_id.clone(), fixture.agent_id.clone());
        let serial_guard = runtime_state
            .owned
            .remote_prompt_projection_serial
            .lock(&fixture.session_id, &fixture.agent_id)
            .await;
        let mut worker_guard = fixture.app_worker.lock().await;
        RemoteLeaseRuntime::new(&mut worker_guard).forget_live_leases_for_test();

        let recovery_state = runtime_state.clone();
        let recovery_session_id = fixture.session_id.clone();
        let recovery_agent_id = fixture.agent_id.clone();
        let recovery_binding = stale_binding.clone();
        let recovery_run = stale_run.clone();
        let recovery = tokio::spawn(async move {
            recovery_state
                .end_accepted_remote_prompt_run(
                    &recovery_session_id,
                    &recovery_agent_id,
                    &recovery_binding,
                    &recovery_run,
                    "worker restarted during update",
                    "leased_agent_not_found",
                )
                .await
        });

        let promoted_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if fixture
                .home_active_prompt()
                .await
                .is_some_and(|prompt| prompt.prompt() == "QUEUED_INLINE_AFTER_UPDATE\n")
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < promoted_deadline,
                "timed out waiting for inline successor promotion: {:?}",
                fixture.home_active_prompt().await
            );
            sleep(Duration::from_millis(20)).await;
        }
        drop(serial_guard);

        let drain_exit_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let drain_active = runtime_state
                .owned
                .remote_prompt_projection_drains
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&drain_key);
            if !drain_active {
                break;
            }
            assert!(
                tokio::time::Instant::now() < drain_exit_deadline,
                "prior projection drain did not exit while inline successor was Accepted/Dispatching"
            );
            sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !runtime_state
                .owned
                .remote_prompt_projection_drains
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&drain_key),
            "no projection drain may be active before the worker acknowledges delivery"
        );
        drop(worker_guard);

        recovery
            .await
            .expect("stale-lease recovery task should join")
            .expect("stale turn ends and promotes queued successor inline");

        // Settlement starts ordinary dispatch. It returns before the worker
        // acknowledges the new prompt and the new binding reaches home.
        let promoted = fixture
            .wait_for_delivered_prompt("QUEUED_INLINE_AFTER_UPDATE\n")
            .await;
        let refreshed_binding = fixture.binding().await;
        assert_ne!(
            refreshed_binding.leased_agent_id, stale_binding.leased_agent_id,
            "stale lease must be replaced after worker restart"
        );
        assert_eq!(promoted.prompt(), "QUEUED_INLINE_AFTER_UPDATE\n");
        assert_eq!(promoted.status(), PromptStatus::Running);
        assert_eq!(
            promoted.durable_delivery_phase(),
            Some(DurablePromptDeliveryPhase::Delivered)
        );
        assert!(fixture.queued_prompt_texts().await.is_empty());

        // Complete the worker turn on the refreshed lease WITHOUT submitting any follow-up
        // prompt on home: dispatch must have armed the projection drain
        // so home settles the turn cleanly.
        {
            let mut worker = fixture.app_worker.lock().await;
            let leased = RemoteLeaseRuntime::new(&mut worker)
                .leased_agent_snapshot_for_test(&refreshed_binding.leased_agent_id)
                .expect("refreshed worker leased agent should exist");
            let run_id = worker
                .providers()
                .get_run_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
                .expect("refreshed worker run should exist")
                .id()
                .to_string();
            worker
                .complete_active_prompt(
                    &leased.backing_session_id,
                    &leased.backing_agent_id,
                    Some(&run_id),
                )
                .expect("refreshed worker turn should settle");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if fixture.home_active_prompt().await.is_none() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "inline-promoted turn stayed Running on home without draining: {:?}",
                fixture.home_active_prompt().await
            );
            sleep(Duration::from_millis(50)).await;
        }

        fixture.shutdown().await;
    });
}
