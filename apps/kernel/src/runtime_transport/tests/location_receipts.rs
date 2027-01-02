use super::*;
use crate::device::test_bus::PrivateBus;
use crate::device::DeviceServices;
use crate::local::{
    DeviceCommand, DeviceRequest, DeviceResult, LocalDaemonResponse, LocationCommand,
    LocationResult,
};
use crate::test_support::TestTempDir;
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;
use std::sync::atomic::{AtomicU32, Ordering};
use zbus::zvariant::{OwnedValue, Value as ZValue};

struct LocationReceiptModem {
    flags: Arc<AtomicU32>,
    fixes: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Location")]
impl LocationReceiptModem {
    #[zbus(property)]
    fn capabilities(&self) -> u32 {
        5
    }
    #[zbus(property)]
    fn enabled(&self) -> u32 {
        self.flags.load(Ordering::SeqCst)
    }
    #[zbus(property)]
    fn signals_location(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn gps_refresh_rate(&self) -> u32 {
        30
    }
    #[zbus(property)]
    fn supported_assistance_data(&self) -> u32 {
        0
    }
    fn setup(&self, flags: u32, signal: bool) {
        assert!(!signal);
        self.flags.store(flags, Ordering::SeqCst);
    }
    fn set_gps_refresh_rate(&self, _interval: u32) {}
    async fn get_location(&self) -> std::collections::HashMap<u32, OwnedValue> {
        self.fixes.fetch_add(1, Ordering::SeqCst);
        let utc = chrono::Utc::now().format("%H%M%S%.3f");
        let gga = format!("$GNGGA,{utc},0100.000,N,00200.000,W,1,09,0.8,0,M,0,M,,");
        std::collections::HashMap::from([(4, OwnedValue::try_from(ZValue::from(gga)).unwrap())])
    }
}

fn location_request(command: LocationCommand) -> LocalDaemonRequest {
    LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Location(command),
    })
}

fn decode_location_reply(frame: KernelOutgoingFrame) -> Result<Box<LocationResult>, String> {
    let KernelOutgoingFrame::Response {
        response, error, ..
    } = frame
    else {
        panic!("expected transport response frame, got {frame:?}");
    };
    if let Some(error) = error {
        return Err(error.message);
    }
    let value = (*response).expect("successful transport frame should carry a payload");
    let decoded: LocalDaemonResponse =
        serde_json::from_value(value).expect("transport payload should decode");
    match decoded {
        LocalDaemonResponse::Device {
            result: DeviceResult::Location { location },
        } => Ok(location),
        other => panic!("expected Device::Location response, got {other:?}"),
    }
}

async fn dispatch_local_terminal_request(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    request_id: &str,
    command_id: &str,
    request: LocalDaemonRequest,
) -> KernelOutgoingFrame {
    let (priority_tx, mut priority_rx) = mpsc::channel(8);
    let (event_tx, _event_rx) = mpsc::channel(8);
    let outgoing = KernelOutgoingSender::new(priority_tx, event_tx);
    let (close_tx, _close_rx) = mpsc::unbounded_channel();
    let connection_state = Arc::new(Mutex::new(ConnectionState {
        same_computer: true,
        local_terminal_id: "location-receipt-test".into(),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: Default::default(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));
    let payload = serde_json::to_vec(&KernelIncomingFrame::Request {
        request_id: request_id.to_string(),
        command_id: Some(command_id.to_string()),
        causation_id: None,
        correlation_id: None,
        kernel: None,
        request,
    })
    .expect("transport request should encode");
    handle_incoming_payload(
        IncomingConnection {
            runtime: &runtime,
            router: &router,
            connection_state: &connection_state,
            inbound_request_admission: &InboundRequestAdmission::new(
                process_inbound_request_limit(),
            ),
            connection_inbound_request_permits: &Arc::new(Semaphore::new(
                CONNECTION_INBOUND_REQUEST_LIMIT,
            )),
            outgoing_tx: &outgoing,
            close_tx: &close_tx,
            close_requested: &Arc::new(AtomicBool::new(false)),
            connection_class: KernelConnectionClass::Terminal,
            peer: None,
            access_job_token: None,
            agent_holder: None,
            bound_grant: &Arc::default(),
        },
        &payload,
    )
    .await;
    timeout(Duration::from_secs(10), priority_rx.recv())
        .await
        .expect("transport response should arrive")
        .expect("transport response channel should remain open")
}

fn assert_no_persisted_coordinates(command_cache_path: &Path) {
    let persisted = std::fs::read_to_string(command_cache_path).unwrap_or_default();
    for needle in [
        "loc-current-1",
        "10000000",
        "-20000000",
        "latitude_e7",
        "longitude_e7",
    ] {
        assert!(
            !persisted.contains(needle),
            "durable command cache leaked {needle} in {persisted}"
        );
    }
}

/// How often it was asked for a fix, and its connection, which has to stay open.
async fn serve_modem(bus: &PrivateBus) -> (Arc<AtomicU32>, zbus::Connection) {
    let fixes = Arc::new(AtomicU32::new(0));
    let modem = bus.serve("org.freedesktop.ModemManager1").await;
    modem
        .object_server()
        .at(
            "/org/freedesktop/ModemManager1/Modem/0",
            LocationReceiptModem {
                flags: Arc::new(AtomicU32::new(1)),
                fixes: Arc::clone(&fixes),
            },
        )
        .await
        .unwrap();
    modem
        .object_server()
        .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
        .await
        .unwrap();
    (fixes, modem)
}

fn boot(
    config: &DaemonConfig,
    bus: &PrivateBus,
    root: &Path,
) -> (Arc<CommandRouter>, Arc<KernelTransportRuntime>) {
    let mut daemon = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    daemon.set_device_services(Arc::new(DeviceServices::new(bus.environment(root))));
    let app = Arc::new(Mutex::new(daemon));
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    let event_counter_path = root.join("transport/event-counter.json");
    let runtime = Arc::new(
        KernelTransportRuntime::new_with_persistent_event_ids(
            router.transport_health_store(),
            event_counter_path,
        )
        .expect("transport runtime should initialize"),
    );
    (router, runtime)
}

/// Row 2776: an outside agent that the owner accepted tracks the location under the owner's switch
/// for agents, and only until the owner takes the acceptance back. Tracking that the owner began
/// goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracking_by_an_accepted_outside_agent_ends_with_the_acceptance() {
    let root = TestTempDir::new("location-outside-agent");
    let bus = PrivateBus::start(root.path(), "system");
    let (_fixes, _modem) = serve_modem(&bus).await;
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = root.path().join("config/chariox.toml");
    let (router, runtime) = boot(&config, &bus, root.path());
    let state = router.runtime_state();
    let folder = root.path().join("room").to_string_lossy().into_owned();
    std::fs::create_dir_all(&folder).unwrap();
    let room = state
        .owned
        .session_store
        .write()
        .create_session(crate::session::CreateSessionRequest::new(
            folder.clone(),
            folder,
        ))
        .unwrap();
    let ask = |outside: Option<&str>, command: LocationCommand| {
        let request = location_request(command);
        let id = format!("track-{:016x}", rand::random::<u64>());
        let mut command =
            crate::runtime::command::KernelCommand::from_local_request(id, None, None, &request);
        command.caller.connection_class = Some(match outside {
            Some(_) => KernelConnectionClass::ExternalAgent,
            None => KernelConnectionClass::Terminal,
        });
        command.caller.caller_id = outside.unwrap_or("local-terminal:1").into();
        command.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
        let router = Arc::clone(&router);
        async move {
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::Device {
                    result: DeviceResult::Location { location },
                }) => Ok(location.tracking),
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error.to_string()),
            }
        }
    };
    let start = || LocationCommand::Start { interval_s: 60 };
    ask(None, LocationCommand::SetEnabled { enabled: true })
        .await
        .unwrap();
    ask(None, LocationCommand::SetAgents { allowed: true })
        .await
        .unwrap();

    for begun_by_the_owner in [false, true] {
        let accepted = state.insert_access_grant_for_test(room.id());
        assert!(ask(Some(&accepted), start()).await.unwrap());
        if begun_by_the_owner {
            ask(None, LocationCommand::Stop {}).await.unwrap();
            ask(None, start()).await.unwrap();
        }
        state
            .revoke_kernel_access(
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
                Some(&accepted),
                "test_done",
            )
            .unwrap();
        let goes_on = tokio::time::timeout(Duration::from_secs(5), async {
            while ask(None, LocationCommand::Status {}).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_err();
        assert_eq!(goes_on, begun_by_the_owner);
        ask(Some(&accepted), start())
            .await
            .expect_err("the owner took the acceptance back");
    }
    ask(None, LocationCommand::Stop {}).await.unwrap();
    state.shutdown_cleanup().await.unwrap();
    drop(runtime);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn location_current_transport_reply_never_persists_across_off_and_restart() {
    let root = TestTempDir::new("location-transport-receipt");
    let bus = PrivateBus::start(root.path(), "system");
    let (fixes, _modem) = serve_modem(&bus).await;

    let mut config = DaemonConfig::for_tests();
    config.user_config_path = root.path().join("config/chariox.toml");

    let command_cache_path = root.path().join("transport/command-results.jsonl");
    let (router, runtime) = boot(&config, &bus, root.path());

    let enabled = decode_location_reply(
        dispatch_local_terminal_request(
            Arc::clone(&runtime),
            Arc::clone(&router),
            "req-enable",
            "loc-enable-1",
            location_request(LocationCommand::SetEnabled { enabled: true }),
        )
        .await,
    )
    .expect("enable reply should succeed");
    assert!(enabled.enabled);

    let location = decode_location_reply(
        dispatch_local_terminal_request(
            Arc::clone(&runtime),
            Arc::clone(&router),
            "req-current-1",
            "loc-current-1",
            location_request(LocationCommand::Current {}),
        )
        .await,
    )
    .expect("current fix reply should succeed");
    assert_eq!(location.points.len(), 1);
    assert_eq!(location.points[0].latitude_e7, 10_000_000);
    assert_eq!(location.points[0].longitude_e7, -20_000_000);
    assert_eq!(fixes.load(Ordering::SeqCst), 1);

    // Same-process retry keeps in-memory deduplication without re-querying GPS.
    let retry = decode_location_reply(
        dispatch_local_terminal_request(
            Arc::clone(&runtime),
            Arc::clone(&router),
            "req-current-retry",
            "loc-current-1",
            location_request(LocationCommand::Current {}),
        )
        .await,
    )
    .expect("same-process retry should succeed");
    assert_eq!(retry.points, location.points);
    assert_eq!(fixes.load(Ordering::SeqCst), 1);

    // Nothing coordinate-bearing may enter command-results.jsonl.
    assert_no_persisted_coordinates(&command_cache_path);

    let disabled = decode_location_reply(
        dispatch_local_terminal_request(
            Arc::clone(&runtime),
            Arc::clone(&router),
            "req-disable",
            "loc-disable-1",
            location_request(LocationCommand::SetEnabled { enabled: false }),
        )
        .await,
    )
    .expect("disable reply should succeed");
    assert!(!disabled.enabled);
    router.runtime_state().shutdown_cleanup().await.unwrap();
    drop(runtime);
    drop(router);

    assert_no_persisted_coordinates(&command_cache_path);

    // After kernel restart with Location off, re-sending the old command_id must not replay
    // coordinates from disk and must instead see Location off.
    let (restarted_router, restarted_runtime) = boot(&config, &bus, root.path());
    let after_restart = decode_location_reply(
        dispatch_local_terminal_request(
            Arc::clone(&restarted_runtime),
            Arc::clone(&restarted_router),
            "req-current-after-restart",
            "loc-current-1",
            location_request(LocationCommand::Current {}),
        )
        .await,
    );
    let err = after_restart.expect_err(
        "restarted kernel must refuse Location current when off instead of replaying a receipt",
    );
    assert!(
        err.contains("Turn on Location"),
        "unexpected refusal after restart: {err}"
    );
    assert_no_persisted_coordinates(&command_cache_path);
    assert_eq!(fixes.load(Ordering::SeqCst), 1);
    restarted_router
        .runtime_state()
        .shutdown_cleanup()
        .await
        .unwrap();
}

/// An accepted outside agent starting remote location tracking through the gateway starts the
/// requester lease watcher: the origin renews the target requester past its initial 45-second
/// lease while the grant stays live, and revoking the grant on the origin ends tracking on the
/// target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_location_tracking_by_accepted_outside_agent_renews_past_lease_and_stops_on_revocation(
) {
    use crate::transport::{framed_plaintext, relay_crypto};
    use chariox_relay::protocol::{RelayEnvelope, RelayError, RelayKernelPresence};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let start_request = location_request(LocationCommand::Start { interval_s: 60 });
    assert!(
        crate::runtime::state::ends_with_the_acceptance(&start_request),
        "remote Location Start must trigger requester_watch on the gateway"
    );

    let root = TestTempDir::new("location-remote-outside-renewal");
    let bus = PrivateBus::start(root.path(), "system");
    let (_fixes, _modem) = serve_modem(&bus).await;

    let target_dir = root.path().join("target");
    let origin_dir = root.path().join("origin");
    std::fs::create_dir_all(&target_dir).unwrap();
    std::fs::create_dir_all(&origin_dir).unwrap();

    let mut target_config = DaemonConfig::for_tests();
    target_config.user_config_path = target_dir.join("config/chariox.toml");
    let (target_router, _target_runtime) = boot(&target_config, &bus, &target_dir);
    let target_state = target_router.runtime_state();

    let target_ask = |command: LocationCommand| {
        let request = location_request(command);
        let id = format!("target-loc-{:016x}", rand::random::<u64>());
        let mut command =
            crate::runtime::command::KernelCommand::from_local_request(id, None, None, &request);
        command.caller.connection_class = Some(KernelConnectionClass::Terminal);
        command.caller.caller_id = "local-terminal:1".into();
        command.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
        let router = Arc::clone(&target_router);
        async move {
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::Device {
                    result: DeviceResult::Location { location },
                }) => Ok(location.tracking),
                Ok(other) => panic!("unexpected response: {other:?}"),
                Err(error) => Err(error.to_string()),
            }
        }
    };
    target_ask(LocationCommand::SetEnabled { enabled: true })
        .await
        .unwrap();
    target_ask(LocationCommand::SetAgents { allowed: true })
        .await
        .unwrap();

    // Stand-in loopback relay bridging the origin gateway's E2EE requests into target_router.
    let phone_private_key = relay_crypto::generate_private_key_base64();
    let phone_public_key =
        relay_crypto::public_key_from_private_key_base64(&phone_private_key).unwrap();
    let renewals = Arc::new(AtomicU32::new(0));
    let renewals_for_relay = Arc::clone(&renewals);
    let target_for_relay = Arc::clone(&target_router);
    let key_for_relay = phone_private_key.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}/", listener.local_addr().unwrap());
    let relay_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let target_router = Arc::clone(&target_for_relay);
            let private_key = key_for_relay.clone();
            let renewals = Arc::clone(&renewals_for_relay);
            tokio::spawn(async move {
                let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let Some(Ok(Message::Text(connect))) = socket.next().await else {
                    return;
                };
                let Ok(RelayEnvelope::ClientConnect { target, .. }) =
                    serde_json::from_str(&connect)
                else {
                    return;
                };
                let daemon_public_key =
                    relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
                let connected = RelayEnvelope::ClientConnected {
                    target,
                    daemon_public_key,
                    ice_servers: Vec::new(),
                };
                if socket
                    .send(Message::Text(
                        serde_json::to_string(&connected).unwrap().into(),
                    ))
                    .await
                    .is_err()
                {
                    return;
                }
                while let Some(Ok(Message::Text(raw))) = socket.next().await {
                    let Ok(RelayEnvelope::ClientRequest {
                        request_id,
                        encrypted_request,
                        ..
                    }) = serde_json::from_str(&raw)
                    else {
                        continue;
                    };
                    let decrypted = relay_crypto::decrypt_payload_for_private_key(
                        &private_key,
                        &encrypted_request,
                    )
                    .unwrap();
                    let (json_bytes, _) = framed_plaintext::open(&decrypted.plaintext).unwrap();
                    let envelope: serde_json::Value = serde_json::from_slice(&json_bytes).unwrap();
                    let command_id = envelope["command_id"].as_str().unwrap().to_owned();
                    let request: LocalDaemonRequest =
                        serde_json::from_value(envelope["request"].clone()).unwrap();
                    let sender: crate::local::OnBehalfOf =
                        serde_json::from_value(envelope["on_behalf_of"].clone()).unwrap();
                    if matches!(request, LocalDaemonRequest::RenewKernelSudoRequester(_)) {
                        renewals.fetch_add(1, Ordering::SeqCst);
                    }
                    let outcome = crate::transport::relay_client::forwarded_answer_to(
                        &target_router,
                        crate::session::DEFAULT_LOCAL_USER_ID,
                        &sender,
                        &command_id,
                        request,
                    )
                    .await;
                    let response = match outcome {
                        Ok(value) => {
                            let bytes =
                                framed_plaintext::frame(&serde_json::to_vec(&value).unwrap());
                            RelayEnvelope::ClientResponse {
                                request_id,
                                encrypted_response: Some(
                                    relay_crypto::encrypt_payload_for_peer(
                                        &private_key,
                                        &decrypted.sender_public_key,
                                        &bytes,
                                    )
                                    .unwrap(),
                                ),
                                error: None,
                            }
                        }
                        Err(code) => RelayEnvelope::ClientResponse {
                            request_id,
                            encrypted_response: None,
                            error: Some(RelayError {
                                code: code.clone(),
                                message: code,
                                retryable: false,
                            }),
                        },
                    };
                    if socket
                        .send(Message::Text(
                            serde_json::to_string(&response).unwrap().into(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });

    let mut origin_config = DaemonConfig::for_tests();
    origin_config.user_config_path = origin_dir.join("config/chariox.toml");
    origin_config.relay_url = Some(relay_url);
    origin_config.relay_token = Some("test-relay-token".into());
    origin_config.cloud_relay = None;
    let (origin_router, _origin_runtime) = boot(&origin_config, &bus, &origin_dir);
    let origin_state = origin_router.runtime_state();
    let origin_kernel_id = origin_state.owned.config_projection.snapshot().daemon_id;

    let phone_presence = RelayKernelPresence {
        kernel_id: "phone".into(),
        machine_id: "phone-machine".into(),
        public_key: phone_public_key.clone(),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        capabilities: vec!["kernel_gateway_v1".into(), "run_command_v1".into()],
        available_providers: vec![],
        provider_accounts: vec![],
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        kernel_started_at_ms: None,
    };
    origin_router
        .kernel_gateway()
        .job_targets
        .bind(&crate::local::ControlPlaneMachineTarget {
            kernel_id: "phone".into(),
            machine_id: "phone-machine".into(),
            relay_realm_id: "realm".into(),
            key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &phone_public_key,
            ),
            presence: Some(phone_presence),
        })
        .unwrap();

    let origin_folder = origin_dir.join("room").to_string_lossy().into_owned();
    std::fs::create_dir_all(&origin_folder).unwrap();
    let origin_room = origin_state
        .owned
        .session_store
        .write()
        .create_session(crate::session::CreateSessionRequest::new(
            origin_folder.clone(),
            origin_folder,
        ))
        .unwrap();
    let accepted = origin_state.insert_access_grant_for_test(origin_room.id());
    let origin = origin_state
        .gateway_origin(&accepted)
        .expect("accepted outside agent origin");

    // Start remote location tracking through the real gateway forwarding path.
    crate::runtime::kernel_gateway::forward_audited(
        &origin_router,
        &origin,
        &origin,
        "loc-remote-start-1",
        "phone",
        &start_request,
    )
    .await
    .expect("accepted outside agent can start remote location tracking");
    assert!(target_ask(LocationCommand::Status {}).await.unwrap());

    let remote_key = format!("{origin_kernel_id}:{accepted}");
    let initial_lease = target_state
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .remote_requesters
        .get(&remote_key)
        .expect("target recorded remote requester")
        .lease_until;

    // Wait for the origin's requester_watch to renew the lease past initial_lease (fires every 10s).
    timeout(Duration::from_secs(15), async {
        loop {
            let current_lease = target_state
                .owned
                .kernel_access
                .lock()
                .unwrap()
                .remote_requesters
                .get(&remote_key)
                .map(|r| r.lease_until);
            if current_lease.is_some_and(|lease| lease > initial_lease)
                && renewals.load(Ordering::SeqCst) >= 1
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("requester_watch must renew remote location tracking's lease while the grant is live");

    // Sweeping strictly past the original 45-second lease must keep tracking running because
    // requester_watch renewed it.
    target_state.sweep_silent_machines(initial_lease + Duration::from_secs(1));
    assert!(
        target_ask(LocationCommand::Status {}).await.unwrap(),
        "tracking must stay alive beyond the original lease while the grant is live"
    );

    // Revoking the acceptance on the origin tells the target and ends tracking at once.
    origin_state
        .revoke_kernel_access(
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            Some(&accepted),
            "test_done",
        )
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while target_ask(LocationCommand::Status {}).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("revoking access on origin must stop remote location tracking on target");

    relay_task.abort();
    origin_state.shutdown_cleanup().await.unwrap();
    target_state.shutdown_cleanup().await.unwrap();
}
