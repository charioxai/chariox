//! A card change wakes the App event pump, whose pass carries the change to another
//! machine. An idle kernel must run that pass at once, not at its next idle tick.
use super::*;

/// A running kernel right after an idle tick, so its next one is over 4 s away.
struct IdleKernel {
    state: crate::runtime::state::KernelRuntimeState,
    shutdown: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<Result<(), DaemonError>>,
}

async fn idle_kernel(prepare: impl FnOnce(&DaemonApp)) -> IdleKernel {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(daemon_config_for_runtime_mcp_listener(&mcp_listener)).unwrap(),
    ));
    prepare(&*app.lock().await);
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

    just_after_an_idle_tick(&state).await;
    IdleKernel {
        state,
        shutdown: shutdown_tx,
        server,
    }
}

/// Returns when the pump has just slept through a whole idle interval and has over 4 s to go.
async fn just_after_an_idle_tick(state: &crate::runtime::state::KernelRuntimeState) {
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_of_the_app_event_pump_rouses_an_idle_transport_pump() {
    let IdleKernel {
        state,
        shutdown,
        server,
    } = idle_kernel(|_| {}).await;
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
    let _ = shutdown.send(());
    let _ = server.await;
}

/// Row 1772: the person waits for the card, so neither a new request of an App nor the next
/// one in line may wait for the idle tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_kernel_shows_an_apps_request_and_the_next_in_line_at_once() {
    use crate::durable_state::app_file_grants::{FileGrantCommand, FilePick, PickState};
    use crate::durable_state::app_host_actions::{HostActionCommand, HostOffer};
    let session_id = format!("app-requests-{:016x}", rand::random::<u64>());
    let mut store = None;
    let IdleKernel {
        state,
        shutdown,
        server,
    } = idle_kernel(|app| {
        let mut session = crate::session::RuntimeSession::new(
            session_id.clone(),
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.set_owner_user_id("alice");
        app.sessions_mut().restore_session(session);
        let durable = app.durable_state_store();
        rusqlite::Connection::open(durable.path()).unwrap().execute_batch(
            "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
             VALUES('docs','com.example.docs','alice',3,3,'{}')",
        ).unwrap();
        store = Some(durable);
    })
    .await;
    let store = store.unwrap();
    let expires_ms = crate::session::unix_epoch_ms() + 300_000;
    let offer = |id: &str| {
        store
            .app_host_action(HostActionCommand::Create(HostOffer {
                operation_id: id.into(),
                owner: "alice".into(),
                installation: "docs".into(),
                generation: 3,
                action: crate::local::AppHostAction::OpenLink {
                    url: "https://example.org/a".into(),
                },
                expires_ms,
            }))
            .unwrap();
    };
    let shown = |card: &'static str| {
        let (state, session_id) = (state.clone(), session_id.clone());
        async move {
            let asked = std::time::Instant::now();
            timeout(Duration::from_millis(1_500), async {
                // A plain read: `session_snapshot` publishes the Room, which itself wakes the pump.
                while !state
                    .session_with_agents(&session_id)
                    .unwrap()
                    .active_interactions()
                    .iter()
                    .any(|interaction| interaction.id() == card)
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "{card} is not shown after {} ms",
                    asked.elapsed().as_millis()
                )
            });
        }
    };

    offer("first");
    shown("app_host_first").await;
    // One link of an App is asked at a time; the answer to it brings the next.
    offer("second");
    just_after_an_idle_tick(&state).await;
    store
        .app_host_action(HostActionCommand::Decline {
            owner: "alice".into(),
            operation_id: "first".into(),
            now_ms: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    shown("app_host_second").await;
    just_after_an_idle_tick(&state).await;
    store
        .app_file_grant(FileGrantCommand::Create(FilePick {
            operation_id: "file-pick-now".into(),
            owner: "alice".into(),
            installation: "docs".into(),
            generation: 3,
            accept: vec![],
            multiple: false,
            state: PickState::Pending,
            expires_ms,
            grants: vec![],
        }))
        .unwrap();
    shown("app_file_pick_file-pick-now").await;
    let _ = shutdown.send(());
    let _ = server.await;
}
