use crate::app::{DaemonApp, DaemonAppUpperExt as _};
use crate::config::DaemonConfig;

#[test]
fn direct_signal_unavailable_without_a_relay_ends_before_inventory_retries() {
    crate::test_support::isolated_env_test!();
    let config = DaemonConfig::for_tests();
    let app = DaemonApp::bootstrap(config.clone()).unwrap();
    unsafe { std::env::set_var("CHARIOX_DIRECT_PEERS", "worker=127.0.0.1:9") };
    // An address alone does not grant access. In this case discovery must
    // finish without trying the relay inventory or waiting for it.
    let result = app.remote_worker_discovery_config("worker", config.clone());
    assert!(matches!(
        result,
        Err(crate::DaemonError::LocalTransport {
            operation: "connect paired machine",
            ..
        })
    ));
    let mut fallback = config;
    fallback.relay_url = Some("ws://127.0.0.1:9".into());
    let next = app
        .remote_worker_discovery_config("worker", fallback.clone())
        .unwrap();
    assert_eq!(next.relay_url, fallback.relay_url);
}
