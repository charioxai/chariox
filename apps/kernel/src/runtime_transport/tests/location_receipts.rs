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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn location_current_transport_reply_never_persists_across_off_and_restart() {
    let root = TestTempDir::new("location-transport-receipt");
    let bus = PrivateBus::start(root.path(), "system");
    let flags = Arc::new(AtomicU32::new(1));
    let fixes = Arc::new(AtomicU32::new(0));
    let modem = bus.serve("org.freedesktop.ModemManager1").await;
    modem
        .object_server()
        .at(
            "/org/freedesktop/ModemManager1/Modem/0",
            LocationReceiptModem {
                flags: Arc::clone(&flags),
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

    let mut config = DaemonConfig::for_tests();
    config.user_config_path = root.path().join("config/chariox.toml");
    let boot = |config: &DaemonConfig, bus: &PrivateBus, root: &Path| {
        let mut daemon = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        use crate::app::DaemonAppUpperExt as _;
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
    };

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
