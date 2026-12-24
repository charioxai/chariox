//! Row 770: a remote child spawned with no folder runs in the folder the worker made for it,
//! and keeps it when its binding is renewed after the worker kernel restarted.
//! Real local relay and worker kernel with the supplementary managed-dev-stub provider.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

#[test]
fn a_remote_child_without_a_folder_is_renewed_in_its_own_folder_after_the_worker_restarts() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-fresh-dir-after-restart", renewal_keeps_folder_async);
}

fn start_worker(
    config: &DaemonConfig,
) -> (
    Arc<Mutex<DaemonApp>>,
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let worker = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn({
        let worker = worker.clone();
        async move {
            let state = worker.lock().await.relay_client_state();
            run_daemon_relay_connector(worker, state, stop_rx).await;
        }
    });
    (worker, stop_tx, task)
}

async fn renewal_keeps_folder_async() {
    let _relay_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    // The worker makes a child's folder under its user's home.
    let user_home = crate::test_support::TestWorktree::new("lease-fresh-dir-user");
    std::env::set_var("HOME", user_home.path());
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".into(),
        port: 0,
        shared_token: Some("lease-fresh-dir-test".into()),
    });
    let listener = server.bind_listener().await.unwrap();
    let addr = listener.local_addr().unwrap();
    let registry = server.registry();
    let (stop_tx, stop_rx) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = stop_rx.await;
            })
            .await
            .unwrap();
    });
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "lease-fresh-dir-worker".into();
    config.host_machine_id = "lease-fresh-dir-machine".into();
    config.relay_url = Some(format!("ws://{addr}"));
    config.relay_token = Some("lease-fresh-dir-test".into());
    config.accept_remote_leases = true;
    let (worker, worker_stop, worker_task) = start_worker(&config);
    wait_for_daemon_registration(registry.clone(), &config.daemon_id).await;
    let mut home_config = DaemonConfig::for_tests();
    home_config.relay_url = config.relay_url.clone();
    home_config.relay_token = config.relay_token.clone();
    let mut home = DaemonApp::bootstrap(home_config).unwrap();
    let room_dir = crate::test_support::TestWorktree::new("lease-fresh-dir-room");
    let room = crate::app::KernelSessionService::new(&mut home)
        .create_session(room_dir.session_request())
        .unwrap()
        .0;
    // `agent spawn --kernel <worker>` with no folder.
    let child = home
        .spawn_worker_agent(
            CreateAgentRequest::new(room.id(), "managed-dev-stub"),
            &config.daemon_id,
            &|| Ok(()),
        )
        .expect("the child is spawned on the worker");
    let folders =
        RemoteLeaseRuntime::new(&mut *worker.lock().await).leased_agent_working_directories();
    let [folder] = folders.as_slice() else {
        panic!("one leased agent on the worker: {folders:?}");
    };
    assert!(
        folder.contains("/chariox-workspaces/"),
        "the worker made the child a folder of its own: {folder}"
    );

    // The worker restarts: its leases are gone, the child's folder stays on disk.
    let _ = worker_stop.send(true);
    let _ = worker_task.await;
    drop(worker);
    let (worker, worker_stop, worker_task) = start_worker(&config);
    wait_for_daemon_registration(registry, &config.daemon_id).await;
    let presence = relay_discovery::list_live_kernels_for_machine(&config, &config.host_machine_id)
        .await
        .unwrap()
        .into_iter()
        .find(|k| k.kernel_id == config.daemon_id)
        .unwrap();
    let renewed = home.refresh_remote_agent_binding_to_worker_kernel(child.id(), &presence);
    let renewed_folders =
        RemoteLeaseRuntime::new(&mut *worker.lock().await).leased_agent_working_directories();
    let _ = worker_stop.send(true);
    let _ = worker_task.await;
    let _ = stop_tx.send(());
    let _ = relay_task.await;
    let renewed = renewed.expect("the binding is renewed on the restarted worker");
    assert_eq!(
        renewed_folders.as_slice(),
        std::slice::from_ref(folder),
        "the renewed child works on in the folder the worker made for it"
    );
    assert_eq!(
        renewed
            .remote_execution()
            .unwrap()
            .worker_worktree_id
            .as_ref(),
        Some(folder),
        "the binding keeps that folder for the next renewal"
    );
}
