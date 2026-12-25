use super::*;
#[tokio::test]
async fn client_file_watch_budget_is_shared_and_released_with_its_feed() {
    let app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        4,
    );
    let runtime = router.runtime_state();
    let caller = crate::runtime::command::KernelCaller::default();
    let first = runtime.reserve_file_watches(&caller, 40).unwrap();
    assert!(runtime.reserve_file_watches(&caller, 25).is_err());
    let second = runtime.reserve_file_watches(&caller, 24).unwrap();
    drop(first);
    assert!(runtime.reserve_file_watches(&caller, 40).is_ok());
    drop(second);
    assert!(runtime.peer_file_watches.clients.lock().unwrap().is_empty());
    runtime.shutdown_cleanup().await.unwrap();
}
