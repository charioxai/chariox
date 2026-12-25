// The slice pulls what it copies from its home. It has no Cloud profile to discover the home
// with, so the home it is provisioned to is the one kernel it can name as a source.
#[tokio::test]
async fn a_slice_names_its_pinned_home_as_a_transfer_source_without_cloud_discovery() {
    let mut worker = crate::config::DaemonConfig::for_tests();
    let mut home = crate::config::DaemonConfig::for_tests();
    home.daemon_id = "home-kernel".into();
    worker.cloud_relay = None;
    worker.managed_slice_relay_owner_public_key = Some(home.relay_public_key.clone());
    worker.room_environment_worker_binding = Some(crate::config::RoomEnvironmentWorkerBinding {
        home_kernel_id: home.daemon_id.clone(),
        home_public_key: home.relay_public_key.clone(),
        session_id: "home-session".into(),
        slice_id: "owned-slice".into(),
        provisioned_slice_id: Some("owned-slice".into()),
    });
    let app = crate::DaemonApp::bootstrap(worker).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let runtime = router.runtime_state();
    // The transfer's source resolves to the pinned home and links to it...
    assert_eq!(
        runtime
            .resolve_peer_kernel(&home.daemon_id)
            .await
            .expect("the pinned home is a source the slice can reach"),
        Some(home.daemon_id.clone())
    );
    runtime
        .peer_files(&home.daemon_id, &home.daemon_id)
        .expect("the slice pulls from its pinned home");
    // ...and any other kernel still needs the Cloud discovery a slice does not have.
    assert!(runtime
        .resolve_peer_kernel("some-other-kernel")
        .await
        .is_err());
}
