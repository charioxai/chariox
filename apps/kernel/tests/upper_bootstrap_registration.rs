use chariox_kernel::{DaemonApp, DaemonConfig};

#[test]
fn bootstrap_fails_clearly_until_upper_services_are_registered() {
    let error = match DaemonApp::bootstrap(DaemonConfig::for_tests()) {
        Ok(_) => panic!("DaemonApp::bootstrap without explicit registration must fail"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("upper kernel services were not registered before DaemonApp::bootstrap"),
        "unexpected error: {error}"
    );

    chariox_kernel::register_upper_app_bootstrap();
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests())
        .expect("DaemonApp::bootstrap must succeed after explicit registration");
    drop(app);
}
