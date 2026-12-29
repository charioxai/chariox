use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::local::{
    ApproveRemoteMachineRequest, ListRemoteMachineKernelsRequest, ListRemoteMachinesRequest,
    LocalDaemonRequest, LocalDaemonResponse, RemoteMachineKernel, RemoteMachineRecord,
    RemoteMachineTrustStatus, LOCAL_DAEMON_PROTOCOL_VERSION,
};

/// Registers like a kernel built before registrations carried their protocol: the field is
/// missing from the wire, not null.
async fn register_kernel_without_protocol(
    relay_url: &str,
    config: &DaemonConfig,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (mut socket, handshake) = connect_async(relay_url)
        .await
        .expect("the old kernel should connect to the relay");
    let register = crate::transport::relay_socket_connect::daemon_register(
        relay_url,
        &handshake,
        chariox_relay::protocol::DaemonRegistration {
            auth_token: "secret".to_string(),
            daemon_id: config.daemon_id.clone(),
            machine_id: config.host_machine_id.clone(),
            machine_alias: Some("old-machine".to_string()),
            os_machine_name: None,
            machine_name_chosen: false,
            os_name: Some("Linux".to_string()),
            kernel_started_at_ms: crate::session::unix_epoch_ms(),
            daemon_alias: None,
            kernel_alias: Some("old-kernel".to_string()),
            public_key: config.relay_public_key.clone(),
            capabilities: vec!["kernel_ws".to_string()],
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            local_protocol: None,
        },
        &config.relay_private_key,
    )
    .expect("the old kernel's registration should be proven");
    let wire = serde_json::to_value(&register).expect("registration should encode");
    assert!(
        wire.pointer("/registration/local_protocol").is_none(),
        "an old kernel's registration has no protocol field: {wire}"
    );
    socket
        .send(Message::Text(wire.to_string().into()))
        .await
        .expect("the old kernel's registration should send");
    socket
}

async fn listed_protocol(app: &Arc<Mutex<DaemonApp>>, machine_ref: &str) -> Option<u32> {
    let (config_projection, inventory) = {
        let app = app.lock().await;
        (
            app.config_projection_store(),
            app.remote_relay_inventory_projection_store(),
        )
    };
    let response =
        crate::runtime::remote_relay_inventory::execute_list_remote_machine_kernels_request(
            Arc::new(RwLock::new(RelayClientState::default())),
            config_projection,
            inventory,
            ListRemoteMachineKernelsRequest {
                machine_ref: machine_ref.to_string(),
            },
        )
        .await
        .expect("the machine's kernels should list");
    let LocalDaemonResponse::RemoteMachineKernelsListed { kernels, .. } = response else {
        panic!("expected the machine's kernels, got {response:?}");
    };
    let [kernel] = kernels.as_slice() else {
        panic!("expected one kernel on {machine_ref}, got {kernels:?}");
    };
    kernel.local_protocol
}

/// Approves a discovered machine the way a client does, through the kernel's command router.
async fn approve_machine(app: &Arc<Mutex<DaemonApp>>, machine_ref: &str) -> RemoteMachineRecord {
    let router = CommandRouter::with_interactive_capacity_from_app(Arc::clone(app), 1);
    let request = LocalDaemonRequest::ApproveRemoteMachine(ApproveRemoteMachineRequest {
        machine_ref: machine_ref.to_string(),
        forgotten_only: false,
    });
    let command = crate::runtime::command::KernelCommand::from_local_request_with_caller(
        "approve-machine",
        crate::runtime::command::KernelCommandSource::LocalCli,
        router
            .local_command_caller(
                crate::runtime::command::KernelCommandSource::LocalCli,
                crate::local::KernelConnectionClass::Terminal,
            )
            .await,
        None,
        None,
        &request,
    );
    let response = router
        .dispatch(command, request)
        .await
        .expect("Approve should answer");
    let LocalDaemonResponse::RemoteMachineApproved { machine } = response else {
        panic!("expected the approved machine, got {response:?}");
    };
    machine
}

/// The kernels each listed machine names in the machine list clients follow.
async fn machine_list_kernels(
    app: &Arc<Mutex<DaemonApp>>,
) -> Vec<(String, Vec<RemoteMachineKernel>)> {
    let (config_projection, inventory) = {
        let app = app.lock().await;
        (
            app.config_projection_store(),
            app.remote_relay_inventory_projection_store(),
        )
    };
    let response = crate::runtime::remote_relay_inventory::execute_list_remote_machines_request(
        Arc::new(RwLock::new(RelayClientState::default())),
        config_projection,
        inventory,
        ListRemoteMachinesRequest,
    )
    .await
    .expect("the machines should list");
    let LocalDaemonResponse::RemoteMachinesListed { machines, .. } = response else {
        panic!("expected the machine list, got {response:?}");
    };
    machines
        .into_iter()
        .map(|machine| (machine.machine_id, machine.kernels))
        .collect()
}

// A client learns each admitted kernel's protocol from the relay's inventory.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_kernel_lists_the_protocol_it_registered_with() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let server = Arc::new(RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    }));
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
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
    let relay_url = format!("ws://{addr}");
    let start_kernel = |daemon_id: &str, machine_id: &str| {
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = daemon_id.to_string();
        config.host_machine_id = machine_id.to_string();
        config.relay_url = Some(relay_url.clone());
        config.relay_token = Some("secret".to_string());
        config.relay_heartbeat_ms = 50;
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
        ));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app),
            Arc::new(RwLock::new(RelayClientState::default())),
            shutdown_rx,
        ));
        (config, app, shutdown_tx, task)
    };

    let (home, home_app, home_shutdown, home_task) = start_kernel("home-kernel", "home-machine");
    let (worker, _worker_app, worker_shutdown, worker_task) =
        start_kernel("worker-kernel", "worker-machine");
    let mut old = DaemonConfig::for_tests();
    old.daemon_id = "old-kernel".to_string();
    old.host_machine_id = "old-machine".to_string();
    let mut old_socket = register_kernel_without_protocol(&relay_url, &old).await;
    let refusal = timeout(Duration::from_secs(2), old_socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        refusal,
        Message::Text(text) if matches!(
            serde_json::from_str::<RelayEnvelope>(&text),
            Ok(RelayEnvelope::Close { reason, .. }) if reason.starts_with("upgrade required: protocol unknown")
        )
    ));
    for daemon_id in [&home.daemon_id, &worker.daemon_id] {
        wait_for_daemon_registration(registry.clone(), daemon_id).await;
    }
    refresh_remote_inventory_projection_for_app_with_relay_state(&home_app)
        .await
        .expect("the home kernel's inventory should refresh");

    assert_eq!(
        listed_protocol(&home_app, &worker.host_machine_id).await,
        Some(LOCAL_DAEMON_PROTOCOL_VERSION),
        "a current kernel lists the protocol it registered with"
    );
    let mut machines = machine_list_kernels(&home_app).await;
    machines.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        machines,
        vec![(
            worker.host_machine_id.clone(),
            vec![RemoteMachineKernel {
                kernel_id: worker.daemon_id.clone(),
                local_protocol: Some(LOCAL_DAEMON_PROTOCOL_VERSION),
            }]
        ),],
        "the machine list names each machine's kernels with their protocols"
    );

    // Approval changes trust only: the kernels the live pass found stay in the answer and the list.
    let worker_kernels = vec![RemoteMachineKernel {
        kernel_id: worker.daemon_id.clone(),
        local_protocol: Some(LOCAL_DAEMON_PROTOCOL_VERSION),
    }];
    let approved = approve_machine(&home_app, &worker.host_machine_id).await;
    assert_eq!(
        (&approved.trust_status, approved.pending, &approved.kernels),
        (&RemoteMachineTrustStatus::Approved, false, &worker_kernels),
        "the approval answer keeps the machine's kernels: {approved:?}"
    );
    let mut machines_after = machine_list_kernels(&home_app).await;
    machines_after.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        machines_after, machines,
        "the machine list keeps every kernel and protocol after an approval"
    );

    drop(old_socket);
    for (shutdown, task) in [(home_shutdown, home_task), (worker_shutdown, worker_task)] {
        let _ = shutdown.send(true);
        task.await.expect("connector should join");
    }
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

// A kernel no client follows keeps the machine list it made when it connected. A client that
// makes it the source of its list later (its previous source dropped) is answered with what the
// relay lists then, not with that stale list, where machines that joined since are missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_list_asked_for_after_it_went_stale_is_the_live_one() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let server = Arc::new(RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    }));
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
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
    let relay_url = format!("ws://{addr}");
    let start_kernel = |daemon_id: &str, machine_id: &str| {
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = daemon_id.to_string();
        config.host_machine_id = machine_id.to_string();
        config.relay_url = Some(relay_url.clone());
        config.relay_token = Some("secret".to_string());
        config.relay_heartbeat_ms = 50;
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
        ));
        let relay_state = Arc::new(RwLock::new(RelayClientState::default()));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&app),
            Arc::clone(&relay_state),
            shutdown_rx,
        ));
        (config, app, relay_state, shutdown_tx, task)
    };
    let (home, home_app, home_relay, home_shutdown, home_task) =
        start_kernel("home-kernel", "home-machine");
    wait_for_daemon_registration(registry.clone(), &home.daemon_id).await;
    let (config_projection, inventory) = {
        let app = home_app.lock().await;
        (
            app.config_projection_store(),
            app.remote_relay_inventory_projection_store(),
        )
    };
    // The pass the home kernel makes when it connects lists no other machine yet.
    timeout(Duration::from_secs(5), async {
        while !inventory.is_fresh(crate::session::unix_epoch_ms(), 60_000) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the home kernel's connect pass should publish");
    assert!(inventory.inventory().machines.is_empty());

    let (worker, _worker_app, _worker_relay, worker_shutdown, worker_task) =
        start_kernel("worker-kernel", "worker-machine");
    wait_for_daemon_registration(registry.clone(), &worker.daemon_id).await;
    // No client follows the home kernel's list, so nothing renews it: it goes stale.
    sleep(Duration::from_millis(1_200)).await;

    let response = crate::runtime::remote_relay_inventory::execute_list_remote_machines_request(
        Arc::clone(&home_relay),
        config_projection,
        inventory,
        ListRemoteMachinesRequest,
    )
    .await
    .expect("the machines should list");
    let LocalDaemonResponse::RemoteMachinesListed { machines, .. } = response else {
        panic!("expected the machine list, got {response:?}");
    };
    assert_eq!(
        machines
            .iter()
            .map(|machine| machine.machine_id.as_str())
            .collect::<Vec<_>>(),
        vec![worker.host_machine_id.as_str()],
        "the answer is what the relay lists now"
    );

    for (shutdown, task) in [(home_shutdown, home_task), (worker_shutdown, worker_task)] {
        let _ = shutdown.send(true);
        task.await.expect("connector should join");
    }
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

/// Registers like a kernel built before the registration proof: the relay cannot read it.
async fn register_kernel_too_old_for_the_relay(relay_url: &str, config: &DaemonConfig) -> String {
    let (mut socket, _) = connect_async(relay_url)
        .await
        .expect("the old kernel should connect to the relay");
    let register = serde_json::json!({
        "kind": "daemon_register",
        "registration": {
            "auth_token": "secret",
            "daemon_id": config.daemon_id,
            "machine_id": config.host_machine_id,
            "machine_alias": "old-machine",
            "public_key": config.relay_public_key,
            "capabilities": ["kernel_ws"],
            "local_protocol": 1011
        }
    });
    socket
        .send(Message::Text(register.to_string().into()))
        .await
        .expect("the old kernel's registration should send");
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("the relay should answer the old registration")
        {
            Some(Ok(Message::Text(text))) => {
                if let Ok(chariox_relay::protocol::RelayEnvelope::Close { reason, .. }) =
                    serde_json::from_str(&text)
                {
                    return reason;
                }
            }
            Some(Ok(_)) => {}
            other => panic!("the relay closed the old kernel without a reason: {other:?}"),
        }
    }
}

// A kernel too old for the relay carries no traffic, but its own machine entry names it with the
// protocol it reported, so clients show Update needed; nothing routes to it or probes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_too_old_for_the_relay_is_listed_on_its_machine_as_update_needed() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let server = Arc::new(RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    }));
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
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
    let relay_url = format!("ws://{addr}");
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "home-kernel".to_string();
    config.host_machine_id = "home-machine".to_string();
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let home_app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let (home_shutdown, shutdown_rx) = watch::channel(false);
    let home_task = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&home_app),
        Arc::new(RwLock::new(RelayClientState::default())),
        shutdown_rx,
    ));
    wait_for_daemon_registration(registry.clone(), &config.daemon_id).await;

    let mut old = DaemonConfig::for_tests();
    old.daemon_id = "old-kernel".to_string();
    old.host_machine_id = "old-machine".to_string();
    let reason = register_kernel_too_old_for_the_relay(&relay_url, &old).await;
    assert!(
        reason.starts_with("update needed: this kernel runs protocol 1011"),
        "the old kernel is told to update: {reason}"
    );
    assert!(
        registry.read().await.daemon(&old.daemon_id).is_none(),
        "the old kernel is not registered"
    );

    refresh_remote_inventory_projection_for_app_with_relay_state(&home_app)
        .await
        .expect("the home kernel's inventory should refresh");
    assert_eq!(
        machine_list_kernels(&home_app).await,
        vec![(
            old.host_machine_id.clone(),
            vec![RemoteMachineKernel {
                kernel_id: old.daemon_id.clone(),
                local_protocol: Some(1011),
            }]
        )],
        "the old kernel's own machine entry names it with the protocol it reported"
    );
    let (_, remote_kernels) = home_app
        .lock()
        .await
        .remote_relay_inventory_projection_store()
        .snapshot();
    assert!(
        remote_kernels
            .iter()
            .all(|kernel| kernel.kernel_id != old.daemon_id),
        "a refused kernel is never a kernel to reach: {remote_kernels:?}"
    );

    let _ = home_shutdown.send(true);
    home_task.await.expect("connector should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

// When a relay refuses an outdated kernel with its `update needed:` close reason,
// RelayStatus must tell the owner to update this kernel instead of checking configuration.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_refused_as_update_needed_tells_the_owner_to_update_this_kernel() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let server = Arc::new(RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    }));
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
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
    let mut old = DaemonConfig::for_tests();
    old.daemon_id = "old-kernel".to_string();
    old.host_machine_id = "old-machine".to_string();
    let real_reason = register_kernel_too_old_for_the_relay(&format!("ws://{addr}"), &old).await;
    assert!(
        real_reason.starts_with("update needed: this kernel runs protocol 1011"),
        "expected real relay update_needed refusal, got: {real_reason}"
    );
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");

    let stand_in_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("stand-in relay listener should bind");
    let stand_in_addr = stand_in_listener
        .local_addr()
        .expect("stand-in listener should have addr");
    let stand_in_reason = real_reason.clone();
    let stand_in_task = tokio::spawn(async move {
        let (stream, _) = stand_in_listener
            .accept()
            .await
            .expect("kernel should connect to stand-in relay");
        let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
            .await
            .expect("stand-in relay handshake should succeed");
        let first = timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("kernel should send registration")
            .expect("socket should stay open")
            .expect("registration frame should read");
        assert!(matches!(
            first,
            Message::Text(text) if matches!(
                serde_json::from_str(&text),
                Ok(RelayEnvelope::DaemonRegister { .. })
            )
        ));
        socket
            .send(Message::Text(
                serde_json::to_string(&RelayEnvelope::Close {
                    reason: stand_in_reason,
                    kernel_reload: false,
                })
                .expect("close envelope should encode")
                .into(),
            ))
            .await
            .expect("close envelope should send");
        let _ = socket.close(None).await;
    });

    let stand_in_url = format!("ws://{stand_in_addr}");
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "outdated-kernel".to_string();
    config.host_machine_id = "outdated-machine".to_string();
    config.relay_url = Some(stand_in_url);
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("daemon should bootstrap"),
    ));
    let relay_state = app.lock().await.relay_client_state();
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        1,
    ));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let connector_task = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router(
            Arc::clone(&router),
            relay_state,
            shutdown_rx,
        ),
    );

    let status = timeout(Duration::from_secs(5), async {
        loop {
            let request = LocalDaemonRequest::RelayStatus(crate::local::RelayStatusRequest);
            let command = crate::runtime::command::KernelCommand::from_local_request(
                "relay-status-after-update-needed",
                None,
                None,
                &request,
            );
            let response = router
                .dispatch(command, request)
                .await
                .expect("RelayStatus should answer");
            let LocalDaemonResponse::RelayStatus { status } = response else {
                panic!("expected RelayStatus response, got {response:?}");
            };
            if status.registration_refused.is_some() {
                return status;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("kernel should record the relay registration refusal");

    assert!(!status.connected);
    let refusal = status
        .registration_refused
        .expect("registration refusal should be present");
    assert_eq!(refusal.reason, real_reason);
    assert_eq!(refusal.next_step, "update this kernel");
    assert_eq!(
        refusal.owner_message(),
        format!("This machine could not connect to Chariox: {real_reason}. Next step: update this kernel.")
    );

    let _ = shutdown_tx.send(true);
    connector_task.await.expect("connector should join");
    stand_in_task.await.expect("stand-in relay should join");
}
