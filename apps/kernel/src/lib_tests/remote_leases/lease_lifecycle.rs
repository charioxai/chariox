use super::*;
use crate::app::{LeaseCallerBinding, LeasedAgentCleanupPhase, ProviderCleanupFailurePoint};

#[test]
fn execution_leases_are_enabled_by_default_and_can_be_disabled() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "session-1", "agent-1", false, "user-home")
        .expect("execution lease should be created by default");
    assert_eq!(lease.worker_kernel_id, config.daemon_id);
    assert_eq!(lease.machine_id, config.host_machine_id);
    assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 1);

    RemoteLeaseRuntime::new(&mut app)
        .destroy_execution_lease(&lease.id)
        .expect("execution lease should be removed");
    assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 0);

    let mut disabled_config = DaemonConfig::for_tests();
    disabled_config.accept_remote_leases = false;
    let mut disabled =
        DaemonApp::bootstrap(disabled_config).expect("daemon bootstrap should succeed");
    let error = RemoteLeaseRuntime::new(&mut disabled)
        .create_execution_lease("home-kernel", "session-1", "agent-1", false, "user-home")
        .expect_err("remote leases should honor explicit disablement");
    match error {
        DaemonError::RemoteLeasesDisabled { .. } => {}
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn execution_lease_capacity_does_not_count_idle_leased_agents() {
    for role in [
        crate::config::KernelRuntimeRole::General,
        crate::config::KernelRuntimeRole::RemoteLeaseWorker,
    ] {
        let mut config = DaemonConfig::for_tests();
        config.kernel_runtime_role = role;
        config.remote_lease_capacity = Some(1);
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");

        for index in 0..3 {
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease(
                    "home-kernel",
                    &format!("session-{index}"),
                    &format!("agent-{index}"),
                    false,
                    "user-home",
                )
                .expect("an idle leased agent must not consume capacity");
            RemoteLeaseRuntime::new(&mut app)
                .create_leased_agent(
                    &lease.id, "dev-stub", "default", None, None, None, None, None, None, None,
                )
                .expect("leased agent should create");
            assert!(
                app.relay_registration_source()
                    .registration()
                    .accepting_remote_leases
            );
        }
        assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 3);
        assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 3);
    }

    let mut disabled_config = DaemonConfig::for_tests();
    disabled_config.accept_remote_leases = false;
    disabled_config.remote_lease_capacity = Some(1);
    let mut disabled =
        DaemonApp::bootstrap(disabled_config).expect("daemon bootstrap should succeed");
    assert!(
        !disabled
            .relay_registration_source()
            .registration()
            .accepting_remote_leases
    );
    let error = RemoteLeaseRuntime::new(&mut disabled)
        .create_execution_lease("home-kernel", "session-1", "agent-1", false, "user-home")
        .expect_err("disabled remote leases must still refuse");
    assert!(matches!(error, DaemonError::RemoteLeasesDisabled { .. }));
}

#[test]
fn expired_worker_execution_lease_reconciliation_cleans_up_once_and_reopens_capacity() {
    let mut config = DaemonConfig::for_tests();
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(1);
    let mut app = DaemonApp::bootstrap(config).expect("worker should boot");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            false,
            "user-home",
        )
        .expect("execution lease should create");
    let _tmp = crate::test_support::TestTempDir::new("expired-worker-lease");
    let worktree = _tmp.join(format!(
        "chariox-expired-worker-lease-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            Some(worktree.display().to_string()),
            None,
        )
        .expect("leased agent should create");

    let reaped = RemoteLeaseRuntime::new(&mut app)
        .reconcile_expired_execution_leases(
            lease
                .created_at_ms
                .saturating_add(crate::app::REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS)
                .saturating_add(1),
        )
        .expect("expired lease reconciliation should complete");

    assert_eq!(reaped, vec![lease.id.clone()]);
    assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 0);
    assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 0);
    assert!(app
        .attachments
        .get_attachment(&leased_agent.backing_attachment_id)
        .is_err());
    assert!(app
        .agents
        .get_agent(&leased_agent.backing_agent_id)
        .is_err());
    assert!(app
        .sessions()
        .get_session(&leased_agent.backing_session_id)
        .is_err());
    let registration = app.relay_registration_source().registration();
    assert!(registration.accepting_remote_leases);
    assert_eq!(registration.leased_agent_count, 0);

    assert!(RemoteLeaseRuntime::new(&mut app)
        .reconcile_expired_execution_leases(u64::MAX)
        .expect("repeated reconciliation should be idempotent")
        .is_empty());
    assert!(
        app.relay_registration_source()
            .registration()
            .accepting_remote_leases
    );
    std::fs::remove_dir_all(worktree).expect("leased worktree should clean up");
}

#[test]
fn unexpired_worker_execution_lease_reconciliation_leaves_runtime_untouched() {
    let mut config = DaemonConfig::for_tests();
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(1);
    let mut app = DaemonApp::bootstrap(config).expect("worker should boot");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            false,
            "user-home",
        )
        .expect("execution lease should create");

    assert!(RemoteLeaseRuntime::new(&mut app)
        .reconcile_expired_execution_leases(
            lease
                .created_at_ms
                .saturating_add(crate::app::REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS)
                .saturating_sub(1),
        )
        .expect("unexpired lease reconciliation should complete")
        .is_empty());
    assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 1);
}

#[test]
fn leased_agents_require_existing_lease_and_can_be_destroyed() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(1);
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let caller = LeaseCallerBinding {
        home_kernel_id: "home-kernel".to_string(),
        authenticated_machine_id: "home-machine".to_string(),
        owner_user_id: "user-home".to_string(),
        realm_id: "realm-home".to_string(),
        public_key_thumbprint: "key-home".to_string(),
    };
    RemoteLeaseRuntime::new(&mut app)
        .bind_execution_lease_caller(&lease.id, caller.clone())
        .expect("execution lease caller should bind");
    let _tmp = crate::test_support::TestTempDir::new("leased-agent-worktree");
    let worktree = _tmp.join(format!(
        "chariox-leased-agent-worktree-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            None,
            Some(worktree.display().to_string()),
            None,
        )
        .expect("leased agent should be created");
    assert_eq!(leased_agent.lease_id, lease.id);
    assert_eq!(leased_agent.home_agent_id, "agent-home-1");
    assert_eq!(leased_agent.provider, "opencode");
    let backing_session = app
        .sessions()
        .get_session(&leased_agent.backing_session_id)
        .expect("backing session should exist");
    assert!(backing_session.is_hidden());
    assert_eq!(
        backing_session.worktree_id(),
        worktree.display().to_string()
    );
    assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 1);
    RemoteLeaseRuntime::new(&mut app)
        .authorize_leased_agent_caller(&leased_agent.id, &caller)
        .expect("leased agent should inherit the execution lease caller");
    let mut replacement_key = caller.clone();
    replacement_key.public_key_thumbprint = "replacement-key".to_string();
    assert!(matches!(
        RemoteLeaseRuntime::new(&mut app)
            .authorize_leased_agent_caller(&leased_agent.id, &replacement_key),
        Err(DaemonError::LeaseCallerUnauthorized { .. })
    ));
    let mut replacement_machine = caller.clone();
    replacement_machine.authenticated_machine_id = "replacement-machine".to_string();
    assert!(matches!(
        RemoteLeaseRuntime::new(&mut app)
            .authorize_leased_agent_caller(&leased_agent.id, &replacement_machine),
        Err(DaemonError::LeaseCallerUnauthorized { .. })
    ));

    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&leased_agent.id)
        .expect("leased agent should be removed");
    assert!(app
        .agents
        .get_agent(&leased_agent.backing_agent_id)
        .is_err());
    assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 0);
    RemoteLeaseRuntime::new(&mut app)
        .authorize_leased_agent_caller(&leased_agent.id, &caller)
        .expect("owner should retain idempotent deletion authority");
    assert!(matches!(
        RemoteLeaseRuntime::new(&mut app)
            .authorize_leased_agent_caller(&leased_agent.id, &replacement_key),
        Err(DaemonError::LeaseCallerUnauthorized { .. })
    ));
}

#[test]
fn leased_agent_cleanup_is_retryable_and_retains_authority_and_capacity() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
    config.remote_lease_capacity = Some(1);
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let caller = LeaseCallerBinding {
        home_kernel_id: "home-kernel".to_string(),
        authenticated_machine_id: "home-machine".to_string(),
        owner_user_id: "user-home".to_string(),
        realm_id: "realm-home".to_string(),
        public_key_thumbprint: "key-home".to_string(),
    };
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_bound_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
            caller.clone(),
        )
        .expect("bound execution lease should create atomically");
    let _tmp = crate::test_support::TestTempDir::new("leased-agent-draining");
    let worktree = _tmp.join(format!(
        "chariox-leased-agent-draining-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent_for_caller(
            &lease.id,
            &caller,
            "opencode",
            "default",
            None,
            None,
            None,
            None,
            None,
            Some(worktree.display().to_string()),
            None,
        )
        .expect("leased agent should create");

    for phase in [
        LeasedAgentCleanupPhase::Provider,
        LeasedAgentCleanupPhase::Attachment,
        LeasedAgentCleanupPhase::Agent,
        LeasedAgentCleanupPhase::BackingSessionEnd,
        LeasedAgentCleanupPhase::BackingTerminals,
        LeasedAgentCleanupPhase::BackingSessionDelete,
    ] {
        RemoteLeaseRuntime::new(&mut app)
            .inject_next_leased_agent_cleanup_failure(&leased_agent.id, phase);
        let error = RemoteLeaseRuntime::new(&mut app)
            .destroy_leased_agent_for_caller(&leased_agent.id, &caller)
            .expect_err("injected cleanup failure must remain retryable");
        assert!(matches!(error, DaemonError::AgentWorkerCleanup { .. }));
        assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 1);
        assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 1);
        RemoteLeaseRuntime::new(&mut app)
            .authorize_leased_agent_caller(&leased_agent.id, &caller)
            .expect("draining agent must retain authenticated caller binding");
    }

    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent_for_caller(&leased_agent.id, &caller)
        .expect("cleanup retry should finish");
    assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 0);
    RemoteLeaseRuntime::new(&mut app)
        .destroy_execution_lease_for_caller(&lease.id, &caller)
        .expect("lease cleanup should finish");
    assert!(
        app.relay_registration_source()
            .registration()
            .accepting_remote_leases
    );
    std::fs::remove_dir_all(worktree).expect("leased worktree should clean up");
}

#[test]
fn partial_provider_cleanup_retries_ended_runs_before_releasing_capacity() {
    for failure_point in [
        ProviderCleanupFailurePoint::ActivePointer,
        ProviderCleanupFailurePoint::ProcessRemoval,
    ] {
        let mut config = DaemonConfig::for_tests();
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        config.remote_lease_capacity = Some(1);
        let mut app = DaemonApp::bootstrap(config).expect("worker boots");
        let caller = LeaseCallerBinding {
            home_kernel_id: "home-kernel".to_string(),
            authenticated_machine_id: "home-machine".to_string(),
            owner_user_id: "user-home".to_string(),
            realm_id: "realm-home".to_string(),
            public_key_thumbprint: "key-home".to_string(),
        };
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_bound_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "user-home",
                caller.clone(),
            )
            .expect("lease creates");
        let _tmp = crate::test_support::TestTempDir::new("provider-cleanup-retry");
        let worktree = _tmp.join(format!(
            "chariox-provider-cleanup-retry-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&worktree).expect("worktree creates");
        let first = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent_for_caller(
                &lease.id,
                &caller,
                "dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                Some(worktree.display().to_string()),
                None,
            )
            .expect("leased agent creates");
        let second = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent_for_caller(
                &lease.id,
                &caller,
                "dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                Some(worktree.display().to_string()),
                None,
            )
            .expect("sibling leased agent creates");
        // Lease destruction walks leased agents in id order and ids are
        // random: fail the one that sorts first so the sibling always remains.
        let (leased_agent, sibling) = if first.id < second.id {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(sibling.backing_session_id, leased_agent.backing_session_id);
        // Lease cleanup follows BTreeMap key order. IDs include a timestamp XOR,
        // so creation order does not guarantee which sibling is cleaned first.
        let (leased_agent, sibling) = if leased_agent.id < sibling.id {
            (leased_agent, sibling)
        } else {
            (sibling, leased_agent)
        };

        // Cleanup walks the lease's ordered IDs. Fail its first member so the
        // fixture proves that both members remain when provider cleanup rejects.
        let (leased_agent, sibling) = if leased_agent.id < sibling.id {
            (leased_agent, sibling)
        } else {
            (sibling, leased_agent)
        };

        let run_id = format!("provider-cleanup-{failure_point:?}");
        let request = crate::provider::LaunchProviderRequest::new(
            &leased_agent.backing_session_id,
            "dev-stub",
            "dev-stub",
            "default",
            "test-model",
        )
        .with_agent_id(&leased_agent.backing_agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            &run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "provider-cleanup-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run);
        app.sessions_mut()
            .set_active_provider_run(&leased_agent.backing_session_id, Some(run_id.clone()))
            .expect("provider pointer sets");
        {
            let mut tracking = app.provider_process_tracking.write();
            tracking
                .run_processes
                .insert(run_id.clone(), "process-key".to_string());
            tracking.processes.insert(
                "process-key".to_string(),
                crate::app::TrackedProviderProcess {
                    process_id: "tracked-process".to_string(),
                    pid: None,
                    identity: None,
                    endpoint_identity: None,
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "provider-cleanup-test".to_string(),
                    started_at_ms: crate::session::unix_epoch_ms(),
                    owner_provider_run_ids: vec![run_id.clone()],
                },
            );
        }
        RemoteLeaseRuntime::new(&mut app)
            .inject_next_leased_agent_provider_cleanup_failure(&leased_agent.id, failure_point);

        let error = RemoteLeaseRuntime::new(&mut app)
            .destroy_execution_lease_for_caller(&lease.id, &caller)
            .expect_err("partial provider cleanup must stop lease destruction");
        assert!(matches!(error, DaemonError::AgentWorkerCleanup { .. }));
        assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 1);
        // Leased-agent ids are random, so the sibling may be destroyed before
        // the failing agent stops the loop; the failing agent always remains
        // (the retry below destroys it).
        let remaining = RemoteLeaseRuntime::new(&mut app).leased_agent_count();
        assert!(
            (1..=2).contains(&remaining),
            "remaining leased agents: {remaining}"
        );
        assert_eq!(
            app.relay_registration_source()
                .registration()
                .leased_agent_count,
            remaining as u32
        );

        RemoteLeaseRuntime::new(&mut app)
            .destroy_leased_agent_for_caller(&leased_agent.id, &caller)
            .expect("provider cleanup retry succeeds");
        let tracking = app.provider_process_tracking.snapshot();
        assert!(!tracking.run_processes.contains_key(&run_id));
        assert!(!tracking.processes.contains_key("process-key"));
        let backing_session = app.sessions().get_session(&sibling.backing_session_id);
        if remaining == 2 {
            // The sibling still uses the shared backing session.
            assert_eq!(
                backing_session
                    .expect("shared backing session remains")
                    .active_provider_run_id(),
                None
            );
        } else {
            // The sibling went first; the retry removed the last user.
            assert!(
                backing_session.is_err(),
                "unused backing session is deleted"
            );
        }
        RemoteLeaseRuntime::new(&mut app)
            .destroy_execution_lease_for_caller(&lease.id, &caller)
            .expect("remaining agent and lease cleanup succeeds");
        assert!(
            app.relay_registration_source()
                .registration()
                .accepting_remote_leases
        );
        std::fs::remove_dir_all(worktree).expect("worktree removes");
    }
}

#[test]
fn leased_agents_project_workspace_live_sync_mode_to_backing_session() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let _tmp = crate::test_support::TestTempDir::new("leased-agent-wls-mode");
    let worktree = _tmp.join(format!(
        "chariox-leased-agent-wls-mode-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            Some(crate::config::WorkspaceLiveSyncMode::Tracked),
            Some(worktree.display().to_string()),
            None,
        )
        .expect("leased agent should be created");
    let backing_session = app
        .sessions()
        .get_session(&leased_agent.backing_session_id)
        .expect("backing session should exist");
    assert_eq!(
        backing_session.workspace_live_sync_mode(),
        Some(crate::config::WorkspaceLiveSyncMode::Tracked)
    );

    let reused_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            Some(crate::config::WorkspaceLiveSyncMode::Managed),
            Some(worktree.display().to_string()),
            None,
        )
        .expect("leased agent should reuse backing session");
    assert_eq!(
        reused_agent.backing_session_id,
        leased_agent.backing_session_id
    );
    let backing_session = app
        .sessions()
        .get_session(&reused_agent.backing_session_id)
        .expect("backing session should exist");
    assert_eq!(
        backing_session.workspace_live_sync_mode(),
        Some(crate::config::WorkspaceLiveSyncMode::Managed)
    );
}

#[test]
fn destroying_one_shared_session_leased_agent_preserves_other_leases() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let _tmp = crate::test_support::TestTempDir::new("shared-leased-agent-worktree");
    let worktree = _tmp.join(format!(
        "chariox-shared-leased-agent-worktree-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
    let first = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            None,
            Some(worktree.display().to_string()),
            None,
        )
        .expect("first leased agent should be created");
    let second = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            None,
            Some(worktree.display().to_string()),
            None,
        )
        .expect("second leased agent should reuse backing session");
    assert_eq!(first.backing_session_id, second.backing_session_id);

    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&first.id)
        .expect("first leased agent should be destroyed");
    assert!(app.agents.get_agent(&first.backing_agent_id).is_err());
    assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 1);
    app.sessions()
        .get_session(&second.backing_session_id)
        .expect("shared backing session should remain for second lease");
    app.agents
        .get_agent(&second.backing_agent_id)
        .expect("second backing agent should remain");
}

#[test]
fn leased_agents_reject_missing_working_directory() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let _tmp = crate::test_support::TestTempDir::new("missing-leased-agent-worktree");
    let missing = _tmp.join(format!(
        "chariox-missing-leased-agent-worktree-{}",
        crate::session::unix_epoch_ms()
    ));
    let error = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            None,
            Some(missing.display().to_string()),
            None,
        )
        .expect_err("missing worker directory should be rejected");
    assert!(error.to_string().contains("remote working directory"));
}

#[test]
fn leased_agents_materialize_remote_git_worktree_before_creation() {
    crate::test_support::isolated_env_test!();
    let _tmp = crate::test_support::TestTempDir::new("remote-git-worktree-base");
    let root = _tmp.join(format!(
        "chariox-remote-git-worktree-base-{}",
        crate::session::unix_epoch_ms()
    ));
    let _tmp = crate::test_support::TestTempDir::new("remote-git-worktree-target");
    let target = _tmp.join(format!(
        "chariox-remote-git-worktree-target-{}",
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::create_dir_all(&root).expect("repo root should exist");
    run_test_git(&root, &["init", "-b", "main"]);
    run_test_git(&root, &["config", "user.email", "chariox@example.test"]);
    run_test_git(&root, &["config", "user.name", "Chariox Test"]);
    std::fs::write(root.join("README.md"), "remote worktree\n").expect("readme should write");
    run_test_git(&root, &["add", "README.md"]);
    run_test_git(&root, &["commit", "-m", "init"]);

    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-1",
            "agent-home-1",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent_from_base_directory(
            &root,
            &lease.id,
            "opencode",
            "default",
            Some("kimi2.5".to_string()),
            None,
            None,
            None,
            None,
            Some(target.display().to_string()),
            Some(GitWorktreePlacement {
                target_directory: Some(target.display().to_string()),
                branch: Some("feature/remote-worktree".to_string()),
                from_ref: Some("main".to_string()),
            }),
        )
        .expect("leased agent should be created in materialized worktree");

    assert!(target.join("README.md").exists());
    let backing_session = app
        .sessions()
        .get_session(&leased_agent.backing_session_id)
        .expect("backing session should exist");
    assert_eq!(backing_session.worktree_id(), target.display().to_string());
    let _ = std::fs::remove_dir_all(&target);
    let _ = std::fs::remove_dir_all(&root);
}

fn open_leased_room_terminal(
    app: &DaemonApp,
    backing_session_id: &str,
    worktree: &std::path::Path,
) {
    app.room_terminals()
        .open(crate::room_terminal::OpenRoomTerminal {
            stdin: None,
            project_environment: Default::default(),
            scope: crate::room_terminal::TerminalScope::room(backing_session_id),
            working_directory: worktree.to_path_buf(),
            cols: 80,
            rows: 24,
            title: None,
            opened_by: crate::room_terminal::TerminalActor::User,
            command: None,
        })
        .expect("terminal opens in the leased agent's Room");
    assert_eq!(app.room_terminals().list(backing_session_id).len(), 1);
}

#[tokio::test]
async fn destroying_a_leased_agent_or_its_lease_stops_its_room_terminals() {
    for expire in [false, true] {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.kernel_runtime_role = crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        config.remote_lease_capacity = Some(1);
        let mut app = DaemonApp::bootstrap(config).expect("worker should boot");
        let caller = LeaseCallerBinding {
            home_kernel_id: "home-kernel".to_string(),
            authenticated_machine_id: "home-machine".to_string(),
            owner_user_id: "user-home".to_string(),
            realm_id: "realm-home".to_string(),
            public_key_thumbprint: "key-home".to_string(),
        };
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_bound_execution_lease(
                "home-kernel",
                "session-1",
                "agent-home-1",
                false,
                "user-home",
                caller.clone(),
            )
            .expect("bound execution lease should create");
        let _tmp = crate::test_support::TestTempDir::new("leased-terminal");
        let worktree = _tmp.join(format!(
            "chariox-leased-terminal-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&worktree).expect("leased worktree should exist");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent_for_caller(
                &lease.id,
                &caller,
                "opencode",
                "default",
                None,
                None,
                None,
                None,
                None,
                Some(worktree.display().to_string()),
                None,
            )
            .expect("leased agent should create");
        open_leased_room_terminal(&app, &leased_agent.backing_session_id, &worktree);

        if expire {
            RemoteLeaseRuntime::new(&mut app)
                .reconcile_expired_execution_leases(
                    lease
                        .created_at_ms
                        .saturating_add(crate::app::REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS)
                        .saturating_add(1),
                )
                .expect("expired lease reconciliation should complete");
        } else {
            RemoteLeaseRuntime::new(&mut app)
                .destroy_leased_agent_for_caller(&leased_agent.id, &caller)
                .expect("leased agent destroys");
        }

        assert!(
            app.room_terminals()
                .list(&leased_agent.backing_session_id)
                .is_empty(),
            "terminals must end with the leased agent's Room (expire={expire})"
        );
        std::fs::remove_dir_all(worktree).expect("leased worktree should clean up");
    }
}

/// MP-08 / MP-09 / MP-10 / MP-11 F6: the hidden backing session of a leased agent is projected, so
/// daemon health does not report its agent as a record without a projected session.
#[test]
fn a_leased_agents_backing_session_passes_the_projection_invariants() {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-home",
            "agent-home",
            false,
            "user-home",
        )
        .expect("execution lease should be created");
    let leased_agent = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("sonnet".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("leased agent should be created");

    let snapshot = app.session_state_projection_store().invariant_snapshot(
        &app.agent_runtime_projection_store(),
        &app.agents().list_agents(),
        &std::collections::BTreeMap::new(),
        &[],
    );

    assert!(
        snapshot.mismatches.is_empty(),
        "the backing agent {} is healthy: {:?}",
        leased_agent.backing_agent_id,
        snapshot.mismatches
    );
}
