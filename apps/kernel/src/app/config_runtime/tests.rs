use super::*;
use crate::app::DaemonApp;
use crate::error::DaemonError;

#[test]
fn new_room_defaults_announce_config_changes() {
    let mut config = crate::config::DaemonConfig::for_tests();
    let root = crate::test_temp_dir::TestTempDir::new("new-room-defaults");
    config.user_config_path = root.join("config.toml");
    let mut app = DaemonApp::bootstrap(config).unwrap();
    for (path, value) in [
        ("providers.default", "claude"),
        ("providers.model", "claude-haiku-5-5"),
        ("providers.effort", "low"),
    ] {
        let before = app.provider_catalog_projection.change_sequence();
        app.set_user_config_value(path, value).unwrap();
        assert!(
            app.provider_catalog_projection.change_sequence() > before,
            "{path} must reach every client's launch defaults"
        );
        let before = app.provider_catalog_projection.change_sequence();
        app.unset_user_config_value(path).unwrap();
        assert!(
            app.provider_catalog_projection.change_sequence() > before,
            "unsetting {path} must reach every client too"
        );
    }
}

#[test]
fn configure_relay_and_managed_slice_validate_before_mutating_state() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_temp_dir::TestTempDir::new("configure-relay-validate-first");
    std::env::set_var("CHARIOX_HOME", root.path());
    std::env::set_var(crate::provider::DEV_STUB_ENV, "1");

    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let notifications = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notifications_hook = std::sync::Arc::clone(&notifications);
    app.config_projection_store().observe_updates(move |_| {
        notifications_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    let err = app
        .configure_relay(Some("ws://127.0.0.1:47000".into()), None)
        .expect_err("relay_url without relay_token must fail validation");
    assert!(matches!(
        err,
        DaemonError::InvalidConfig {
            field: "relay_token",
            ..
        }
    ));
    assert_eq!(app.config().relay_url, None);
    assert_eq!(app.config().relay_token, None);
    assert_eq!(app.config_projection_store().snapshot().relay_url, None);

    let err = app
        .configure_relay(
            Some("wss://relay.example.test".into()),
            Some("synthetic-token".into()),
        )
        .expect_err("hosted relay must be rejected when dev-stub is enabled");
    assert!(matches!(
        err,
        DaemonError::InvalidConfig {
            field: crate::provider::DEV_STUB_ENV,
            ..
        }
    ));
    assert_eq!(app.config().relay_url, None);
    assert_eq!(app.config().relay_token, None);

    let err = app
        .configure_managed_slice_relay(
            "wss://relay.example.test".into(),
            "synthetic-token".into(),
            "synthetic-recovery".into(),
            "synthetic-owner-key".into(),
        )
        .expect_err("hosted managed slice relay must be rejected when dev-stub is enabled");
    assert!(matches!(
        err,
        DaemonError::InvalidConfig {
            field: crate::provider::DEV_STUB_ENV,
            ..
        }
    ));
    assert_eq!(app.config().relay_url, None);
    assert_eq!(app.config().relay_token, None);
    assert_eq!(app.config().managed_slice_relay_recovery_token, None);
    assert_eq!(app.config().managed_slice_relay_owner_public_key, None);
    assert_eq!(
        notifications.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "failed relay configuration must not notify projection observers"
    );
    assert!(!root.join("kernel/cloud-relay.json").exists());
    assert!(!root.join("daemon/config.json").exists());
}

#[test]
fn configure_relay_with_cloud_profile_validates_atomically_before_mutating_state() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_temp_dir::TestTempDir::new("configure-relay-cloud-atomic");
    std::env::set_var("CHARIOX_HOME", root.path());
    std::env::set_var(crate::provider::DEV_STUB_ENV, "1");

    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
    let mut app = DaemonApp::bootstrap(config).unwrap();
    app.configure_relay(
        Some("ws://127.0.0.1:47000".into()),
        Some("synthetic-private-token".into()),
    )
    .unwrap();

    let projection = app.config_projection_store();
    let notifications = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notifications_hook = std::sync::Arc::clone(&notifications);
    projection.observe_updates(move |_| {
        notifications_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::clone(&app),
        4,
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let daemon_id = projection.snapshot().daemon_id;
    let err = runtime
        .block_on(router.runtime_state().configure_relay_with_cloud_profile(
            None,
            None,
            Some(crate::config::PersistedCloudRelayProfile {
                api_url: "https://cloud.example.test".into(),
                relay_url: "wss://relay.example.test".into(),
                account_id: "account-1".into(),
                user_id: "user-1".into(),
                realm_id: "realm-1".into(),
                kernel_id: Some(daemon_id),
                kernel_credential: Some("synthetic-kernel-credential".into()),
                ..Default::default()
            }),
            true,
        ))
        .expect_err(
            "clearing private relay while applying hosted profile must fail with dev-stub",
        );
    assert!(matches!(
        err,
        DaemonError::InvalidConfig {
            field: crate::provider::DEV_STUB_ENV,
            ..
        }
    ));
    assert_eq!(
        notifications.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "failed combined update must not partially publish cleared relay state"
    );
    let projected = projection.snapshot();
    assert_eq!(projected.relay_url.as_deref(), Some("ws://127.0.0.1:47000"));
    assert_eq!(
        projected.relay_token.as_deref(),
        Some("synthetic-private-token")
    );
    assert_eq!(projected.cloud_relay, None);
    let locked = runtime.block_on(app.lock());
    assert_eq!(
        locked.config().relay_url.as_deref(),
        Some("ws://127.0.0.1:47000")
    );
    assert_eq!(
        locked.config().relay_token.as_deref(),
        Some("synthetic-private-token")
    );
    assert_eq!(locked.config().cloud_relay, None);
}
