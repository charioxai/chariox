// The worker runs a leased agent, so the model comes from the worker's own catalog: home's can
// lack the provider or list other models.
use super::*;

#[tokio::test]
async fn a_leased_agent_runs_a_model_the_worker_serves() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("leased-model");
    let user_home = root.path().join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    std::env::set_var("HOME", &user_home);
    let mut config = crate::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    crate::test_support::seed_default_account_models(
        &*app.lock().await,
        "codex",
        &["worker-model"],
    );
    let runtime = owned_runtime_state(&app).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let lease = runtime
        .create_relay_execution_lease("home", "room", "agent-home-1", false, owner)
        .await
        .unwrap();
    let spawn = |model: Option<&str>| {
        runtime.create_relay_leased_agent(
            &lease.id,
            "codex",
            "default",
            model.map(str::to_string),
            Some("high".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(user_home.display().to_string()),
            None,
        )
    };
    let chosen = spawn(None).await.unwrap();
    assert_eq!(chosen.model.as_deref(), Some("worker-model"));
    // A provider-qualified name from home resolves to the worker's catalog id.
    let qualified = spawn(Some("codex/worker-model")).await.unwrap();
    assert_eq!(qualified.model.as_deref(), Some("worker-model"));
    let refused = spawn(Some("home-only-model"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("home-only-model") && refused.contains("worker-model"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_leased_agent_drops_inherited_unsupported_service_tier_and_rejects_named_ones() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("leased-service-tier");
    let user_home = root.path().join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    std::env::set_var("HOME", &user_home);
    let mut config = crate::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    crate::test_support::seed_default_account_models(
        &*app.lock().await,
        "codex",
        &["worker-model"],
    );
    let runtime = owned_runtime_state(&app).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let lease = runtime
        .create_relay_execution_lease("home", "room", "agent-home-1", false, owner)
        .await
        .unwrap();

    // Inherited room-default tier unsupported by worker-model is dropped instead of failing spawn.
    let inherited = runtime
        .create_relay_leased_agent(
            &lease.id,
            "codex",
            "default",
            Some("worker-model".to_string()),
            Some("high".to_string()),
            None,
            Some("priority".to_string()),
            Some(true),
            None,
            None,
            None,
            Some(user_home.display().to_string()),
            None,
        )
        .await
        .expect("inherited unsupported tier should be dropped on worker spawn");
    assert_eq!(inherited.model.as_deref(), Some("worker-model"));
    assert_eq!(inherited.service_tier, None);

    // Explicitly named unsupported tier is rejected on the worker.
    let refused = runtime
        .create_relay_leased_agent(
            &lease.id,
            "codex",
            "default",
            Some("worker-model".to_string()),
            Some("high".to_string()),
            None,
            Some("priority".to_string()),
            None,
            None,
            None,
            None,
            Some(user_home.display().to_string()),
            None,
        )
        .await
        .expect_err("explicit unsupported tier should be rejected on worker spawn")
        .to_string();
    assert!(refused.contains("priority"), "{refused}");

    // Explicit "standard" is accepted and echoed back so the home agent stores it.
    let standard = runtime
        .create_relay_leased_agent(
            &lease.id,
            "codex",
            "default",
            Some("worker-model".to_string()),
            Some("high".to_string()),
            None,
            Some("standard".to_string()),
            None,
            None,
            None,
            None,
            Some(user_home.display().to_string()),
            None,
        )
        .await
        .expect("explicit standard tier should succeed on worker spawn");
    assert_eq!(standard.service_tier.as_deref(), Some("standard"));

    // Home agent persists the worker's resolved service_tier (clearing inherited tiers when dropped).
    let mut app_locked = app.lock().await;
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app_locked)
        .create_session(root.session_request())
        .expect("session should be created");
    let home_agent = crate::app::KernelSessionService::new(&mut app_locked)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex")
                .with_model("worker-model")
                .with_service_tier("priority")
                .with_service_tier_inherited(true),
        )
        .expect("home agent should spawn");
    assert_eq!(home_agent.service_tier(), Some("priority"));
    assert!(home_agent.service_tier_inherited());
    let updated = app_locked
        .agents_mut()
        .set_worker_model_selection(
            home_agent.id(),
            inherited.model.clone(),
            inherited.effort.clone(),
            inherited.service_tier.clone(),
        )
        .expect("home agent should record worker's resolved selection");
    assert_eq!(updated.service_tier(), None);
    assert!(!updated.service_tier_inherited());
}
