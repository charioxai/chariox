//! A card change wakes the App event pump, whose pass carries the change to another
//! machine. An idle kernel must run that pass at once, not at its next idle tick.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_of_the_app_event_pump_rouses_an_idle_transport_pump() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(daemon_config_for_runtime_mcp_listener(&mcp_listener)).unwrap(),
    ));
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    let state = router.runtime_state().clone();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let server = tokio::spawn(run_kernel_websocket_server_with_bound_listeners(
        router,
        listener,
        adopt_std_listener(mcp_listener, "test MCP").unwrap(),
        KernelLocalAuth::Unconfigured,
        async {
            let _ = shutdown_rx.await;
        },
    ));

    // Settle until the pump sleeps on its idle tick: 1.5 s without a pass.
    let mut seen = state.transport_pump_iterations_for_test();
    timeout(Duration::from_secs(30), async {
        loop {
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            let now = state.transport_pump_iterations_for_test();
            if now == seen {
                break;
            }
            seen = now;
        }
    })
    .await
    .expect("the kernel goes idle");
    // Start right after an idle tick, so the next one is a whole idle interval away.
    timeout(Duration::from_secs(10), async {
        while state.transport_pump_iterations_for_test() == seen {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the idle tick fires");
    // That tick's pass has ended once the count holds still for longer than the 500 ms the
    // pump waits between looks at a pass in flight; the idle sleep then has over 4 s to run.
    let mut ticked = state.transport_pump_iterations_for_test();
    loop {
        tokio::time::sleep(Duration::from_millis(800)).await;
        let now = state.transport_pump_iterations_for_test();
        if now == ticked {
            break;
        }
        ticked = now;
    }

    let before = state.transport_pump_iterations_for_test();
    let woken = std::time::Instant::now();
    state.app_control().event_pump().wake();
    timeout(Duration::from_millis(1_500), async {
        while state.transport_pump_iterations_for_test() == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the transport pump slept through the App event pump's wake for {} ms",
            woken.elapsed().as_millis()
        )
    });
    let _ = shutdown_tx.send(());
    let _ = server.await;
}
