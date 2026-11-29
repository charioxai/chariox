//! Row 787: a home prompt the worker never received settles, and its late submit is refused.
use super::support::*;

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
    let test_root = std::env::temp_dir().join(format!(
        "prompt-not-received-{}-{}",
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
    let kernel = |name: &str, accept_remote_leases: bool| {
        let mut config = isolate_test_config(DaemonConfig::for_tests(), &test_root, name);
        config.daemon_id = format!("not-received-{name}");
        config.host_machine_id = format!("not-received-{name}-machine");
        config.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
        config.relay_token = Some("secret".to_string());
        config.relay_heartbeat_ms = 50;
        config.accept_remote_leases = accept_remote_leases;
        config
    };
    let home_config = kernel("home", false);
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
    let worker_config = kernel("worker", true);
    let app_worker = Arc::new(Mutex::new(
        DaemonApp::bootstrap(worker_config.clone()).expect("worker should bootstrap"),
    ));
    let state_worker = app_worker.lock().await.relay_client_state();
    let (shutdown_worker_tx, shutdown_worker_rx) = watch::channel(false);
    let connector_worker = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app_worker),
        Arc::clone(&state_worker),
        shutdown_worker_rx,
    ));
    wait_for_daemon_registration(registry.clone(), &home_config.daemon_id).await;
    wait_for_daemon_registration(registry.clone(), &worker_config.daemon_id).await;
    let worker = || ClientTarget {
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
        worker(),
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
        worker(),
        RelayPeerRequest::SpawnLeasedAgent {
            lease_id: lease.id.clone(),
            provider: "managed-dev-stub".to_string(),
            account_profile: "default".to_string(),
            model: Some("native-tui-idle".to_string()),
            effort: None,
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
    let profile = crate::transport::relay_peer::RelayAgentExecutionProfile {
        provider: leased_agent.provider.clone(),
        account_profile: leased_agent.account_profile.clone(),
        model: leased_agent.model.clone(),
        effort: leased_agent.effort.clone(),
    };
    let reconcile = |home_prompt_id: &str| RelayPeerRequest::ReconcileLeasedPromptReceipt {
        leased_agent_id: leased_agent.id.clone(),
        home_prompt_id: home_prompt_id.to_string(),
    };
    let receipt_of = |response: RelayPeerResponse| match response {
        RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(receipt),
        } => receipt,
        other => panic!("unexpected receipt response: {other:?}"),
    };

    // A prompt that did reach the worker keeps its own receipt.
    send_peer_request_via_relay(
        &app_home,
        &state_home,
        worker(),
        leased_prompt_submission_request(
            &leased_agent.id,
            profile.clone(),
            &home_session_id,
            &lease.home_agent_id,
            "home-prompt-received",
            "received prompt\n",
        ),
    )
    .await
    .expect("worker should accept the received prompt");
    let received = receipt_of(
        send_peer_request_via_relay(
            &app_home,
            &state_home,
            worker(),
            reconcile("home-prompt-received"),
        )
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
        send_peer_request_via_relay(&app_home, &state_home, worker(), reconcile(missing))
            .await
            .expect("worker should reconcile the missing prompt"),
    );
    assert_eq!(
        fenced,
        crate::transport::relay_peer::LeasedPromptReceipt {
            home_prompt_id: missing.to_string(),
            worker_provider_run_id: String::new(),
            phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
            ),
            target_home_prompt_id: None,
            execution_lease_id: Some(lease.id.clone()),
        }
    );
    let again = receipt_of(
        send_peer_request_via_relay(&app_home, &state_home, worker(), reconcile(missing))
            .await
            .expect("worker should answer the same reconciliation again"),
    );
    assert_eq!(again, fenced);

    // Its submit, arriving late, is not admitted.
    let late = send_peer_request_via_relay(
        &app_home,
        &state_home,
        worker(),
        leased_prompt_submission_request(
            &leased_agent.id,
            profile,
            &home_session_id,
            &lease.home_agent_id,
            missing,
            "late prompt\n",
        ),
    )
    .await
    .expect_err("a late submit of a not-received prompt must be refused");
    assert!(
        late.to_string().contains("fences this home prompt"),
        "unexpected refusal: {late}"
    );

    let _ = shutdown_home_tx.send(true);
    let _ = shutdown_worker_tx.send(true);
    connector_home.await.expect("home connector should stop");
    connector_worker
        .await
        .expect("worker connector should stop");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("relay server should stop");
    std::fs::remove_dir_all(test_root).expect("isolated test artifacts should clean up");
}
