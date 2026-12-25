use crate::local::{GetAppSetRequest, LocalDaemonRequest, LocalDaemonResponse};

#[test]
fn an_app_set_describes_each_active_installation_of_its_owner_only() {
    let root = std::env::temp_dir().join(format!("chariox-app-set-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let mut config = crate::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("state.db").display().to_string());
    let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
    let store = harness.with_app(|app| app.durable_state_store());
    // Installs `installed` (com.example.state) for alice, with its release.
    crate::durable_state::app_state::fixture_event_catalog(&store);
    let (bytes, publisher) = crate::durable_state::app_state::fixture_event_package();
    let verified = chariox_app_package::verify(
        &bytes,
        &chariox_app_package::VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher],
        ),
    )
    .unwrap();
    chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
            chariox_app_runtime::release_store::StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let set = |user: &str| match harness
        .dispatch_as_user(user, LocalDaemonRequest::GetAppSet(GetAppSetRequest {}))
        .unwrap()
    {
        LocalDaemonResponse::AppSet {
            schema,
            installations,
        } => (schema, installations),
        response => panic!("unexpected response: {response:?}"),
    };
    let (schema, installations) = set("alice");
    assert_eq!(schema, "chariox.app-set.v1");
    assert_eq!(installations.len(), 1);
    let installation = &installations[0];
    assert_eq!(
        (
            installation.installation_id.as_str(),
            installation.app_id.as_str()
        ),
        ("installed", "com.example.state")
    );
    assert!(installation.release.package_digest.starts_with("sha256:"));
    assert!(installation.capabilities.is_object());
    assert!(installation.automations.is_empty());
    assert!(installation.inbox_routes.is_empty());
    assert!(installation.connections.is_empty());
    // Another owner's set does not include it.
    assert!(set("bob").1.is_empty());
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}
