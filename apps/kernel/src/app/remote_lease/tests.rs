use super::*;
use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::provider::ProviderRunState;
mod auth_admission;
mod catalog_admission;
mod codex_account_adoption;
mod profile_admission;
mod skill_names;

#[test]
fn codex_leased_agent_creation_refuses_endpoint_capacity_before_mutation() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    std::env::set_var("CHARIOX_CODEX_PORT_RANGE", "22020-22020");
    let (mut app, stub) = leased_agent_fixture(false);
    let create = |app: &mut DaemonApp| {
        RemoteLeaseRuntime::new(app).create_leased_agent(
            &stub.lease_id,
            "codex",
            "default",
            Some("gpt-6-luna".into()),
            Some("low".into()),
            None,
            None,
            None,
            None,
            None,
        )
    };
    let account = app
        .provider_account_profile_registry()
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            "Capacity test",
        )
        .unwrap()
        .profile_id;
    let prepared = RemoteLeaseRuntime::new(&mut app)
        .prepare_leased_agent_profile(
            &stub.id,
            "codex".into(),
            account.clone(),
            Some("gpt-6-luna".into()),
            Some("low".into()),
            None,
            false,
        )
        .unwrap();
    let first = create(&mut app).expect("first endpoint slot should be available");
    let sessions_before = app.sessions.list_sessions().len();
    let agents_before = app.leased_agents.len();
    let error = create(&mut app)
        .expect_err("MP-08/MP-09/MP-10/MP-11: excess endpoint must be refused at creation");
    assert!(
        matches!(&error, DaemonError::MachineRequest { code, .. } if code == "provider_capacity_reached")
    );
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_capacity_reached");
    let remote =
        crate::transport::kernel_protocol::map_kernel_error(&DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: mapped.code.clone(),
            message: mapped.message.clone(),
            retryable: false,
        });
    assert_eq!(remote.code, mapped.code);
    assert_eq!(remote.message, mapped.message);
    assert!(!remote.retryable);
    assert_eq!(app.leased_agents.len(), agents_before);
    assert_eq!(app.sessions.list_sessions().len(), sessions_before);
    assert!(app.leased_agents.contains_key(&first.id));
    for error in [
        RemoteLeaseRuntime::new(&mut app)
            .commit_leased_agent_profile(prepared)
            .unwrap_err(),
        RemoteLeaseRuntime::new(&mut app)
            .update_leased_agent_profile(
                &stub.id,
                "codex".into(),
                account,
                Some("gpt-6-luna".into()),
                Some("low".into()),
            )
            .unwrap_err(),
    ] {
        assert!(
            matches!(error, DaemonError::MachineRequest { code, .. } if code == "provider_capacity_reached")
        );
    }
    assert_eq!(
        app.leased_agents.get(&stub.id).unwrap().provider,
        "managed-dev-stub"
    );
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&first.id)
        .unwrap();
    assert!(
        create(&mut app).is_ok(),
        "removing an agent must free its endpoint slot"
    );
}

#[test]
fn leased_profile_update_rejects_a_missing_or_foreign_account_without_retiring_provider() {
    eprintln!("case leased_profile_update_rejects_missing_account_without_retiring_provider");
    assert_leased_profile_account_rejection(false);
    eprintln!(
        "case leased_profile_update_rejects_another_owners_account_without_retiring_provider"
    );
    assert_leased_profile_account_rejection(true);
}

fn assert_leased_profile_account_rejection(wrong_owner: bool) {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    let requested_account = if wrong_owner {
        app.provider_account_profile_registry()
            .create_managed("unrelated-owner", "codex", "Unrelated")
            .unwrap()
            .profile_id
    } else {
        "missing-worker-account".into()
    };
    let run = app
        .providers_mut()
        .launch_run_detached(
            crate::provider::LaunchProviderRequest::new(
                &leased_agent.backing_session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "old-model",
            )
            .with_agent_id(&leased_agent.backing_agent_id),
        )
        .unwrap();
    let before = serde_json::to_value(
        app.agents()
            .get_agent(&leased_agent.backing_agent_id)
            .unwrap(),
    )
    .unwrap();
    let result = RemoteLeaseRuntime::new(&mut app).update_leased_agent_profile(
        &leased_agent.id,
        "codex".into(),
        requested_account.clone(),
        Some("new-model".into()),
        Some("low".into()),
    );
    assert!(
        result.is_err(),
        "worker must validate its account before accepting a profile change"
    );
    assert!(!result.unwrap_err().to_string().contains(&requested_account));
    assert_eq!(
        serde_json::to_value(
            app.agents()
                .get_agent(&leased_agent.backing_agent_id)
                .unwrap()
        )
        .unwrap(),
        before
    );
    assert_eq!(
        app.providers().get_run(run.id()).unwrap().state(),
        ProviderRunState::Running
    );
    assert_eq!(
        app.leased_agents
            .get(&leased_agent.id)
            .unwrap()
            .account_profile,
        leased_agent.account_profile
    );
}

#[test]
fn leased_profile_update_resolves_default_to_lease_owners_stable_account() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    let profile = app
        .provider_account_profile_registry()
        .get(crate::session::DEFAULT_LOCAL_USER_ID, "codex", "default")
        .unwrap();
    let updated = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_profile(
            &leased_agent.id,
            "codex".into(),
            "default".into(),
            Some("new-model".into()),
            Some("low".into()),
        )
        .unwrap();
    assert_ne!(updated.account_profile, "default");
    assert_eq!(updated.account_profile, profile.profile_id);
    assert_eq!(
        app.agents()
            .get_agent(&leased_agent.backing_agent_id)
            .unwrap()
            .provider_account_profile(),
        profile.profile_id
    );
}

#[test]
fn leased_profile_confirmation_is_idempotent_during_an_active_prompt() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    let run = app
        .providers_mut()
        .launch_run_detached(
            crate::provider::LaunchProviderRequest::new(
                &leased_agent.backing_session_id,
                "dev-stub",
                &leased_agent.provider,
                &leased_agent.account_profile,
                leased_agent.model.as_deref().unwrap(),
            )
            .with_agent_id(&leased_agent.backing_agent_id),
        )
        .unwrap();
    sync_active_prompt(&mut app, &leased_agent);
    let before = serde_json::to_value(&leased_agent).unwrap();
    let confirmed = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_profile(
            &leased_agent.id,
            leased_agent.provider.clone(),
            leased_agent.account_profile.clone(),
            leased_agent.model.clone(),
            leased_agent.effort.clone(),
        )
        .expect("a retry may confirm the exact profile without interrupting its active turn");
    assert_eq!(serde_json::to_value(confirmed).unwrap(), before);
    assert_eq!(
        app.providers().get_run(run.id()).unwrap().state(),
        ProviderRunState::Running
    );
    assert_eq!(
        app.prompt_owner_active_prompt_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        )
        .unwrap()
        .unwrap()
        .id(),
        "active-prompt"
    );
    for (provider, account, model, effort) in [
        (
            "other-provider".to_string(),
            leased_agent.account_profile.clone(),
            leased_agent.model.clone(),
            leased_agent.effort.clone(),
        ),
        (
            leased_agent.provider.clone(),
            "other-account".to_string(),
            leased_agent.model.clone(),
            leased_agent.effort.clone(),
        ),
        (
            leased_agent.provider.clone(),
            leased_agent.account_profile.clone(),
            Some("other-model".into()),
            leased_agent.effort.clone(),
        ),
        (
            leased_agent.provider.clone(),
            leased_agent.account_profile.clone(),
            leased_agent.model.clone(),
            Some("high".into()),
        ),
    ] {
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .update_leased_agent_profile(&leased_agent.id, provider, account, model, effort,)
                .is_err(),
            "confirmation must never permit a changed profile during a turn"
        );
        assert_eq!(
            serde_json::to_value(app.leased_agents.get(&leased_agent.id).unwrap()).unwrap(),
            before
        );
        assert_eq!(
            app.providers().get_run(run.id()).unwrap().state(),
            ProviderRunState::Running
        );
    }
}

#[test]
fn leased_profile_confirmation_rejects_backing_agent_profile_drift() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    let backing = app
        .agents()
        .get_agent(&leased_agent.backing_agent_id)
        .unwrap();
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            &leased_agent.backing_agent_id,
            &leased_agent.provider,
            leased_agent.model.clone(),
            leased_agent.effort.clone(),
            Some("different-account".into()),
            backing.provider_resume_state().clone(),
        )
        .unwrap();
    let result = RemoteLeaseRuntime::new(&mut app).update_leased_agent_profile(
        &leased_agent.id,
        leased_agent.provider.clone(),
        leased_agent.account_profile.clone(),
        leased_agent.model.clone(),
        leased_agent.effort.clone(),
    );
    assert!(
        result.is_err(),
        "confirmation must check the backing agent, not only the lease record"
    );
    assert_eq!(
        app.agents()
            .get_agent(&leased_agent.backing_agent_id)
            .unwrap()
            .provider_account_profile(),
        "different-account"
    );
}

#[test]
fn leased_agent_config_update_ignores_legacy_processing_without_active_prompt() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    app.agents_mut()
        .set_agent_processing(&leased_agent.backing_agent_id, true)
        .expect("backing agent processing should update");

    let updated = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_config(
            &leased_agent.id,
            crate::provider::AgentExecutionMode::Plan,
            crate::provider::AgentPermissionLevel::Required,
        )
        .expect("stale processing alone should not block leased config update");

    assert_eq!(
        updated.execution_mode,
        Some(crate::provider::AgentExecutionMode::Plan)
    );
    assert_eq!(
        updated.permission_level,
        Some(crate::provider::AgentPermissionLevel::Required)
    );
}

#[test]
fn leased_agent_meta_mode_update_ignores_legacy_processing_without_active_prompt() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    app.agents_mut()
        .set_agent_processing(&leased_agent.backing_agent_id, true)
        .expect("backing agent processing should update");

    let updated = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_meta_mode(&leased_agent.id, true)
        .expect("stale processing alone should not block leased meta-mode update");

    assert_eq!(updated.id, leased_agent.id);
    assert!(app
        .agents()
        .get_agent(&leased_agent.backing_agent_id)
        .expect("backing agent should exist")
        .is_metaagent());
}

#[test]
fn leased_agent_config_update_is_taken_while_a_turn_runs() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    sync_active_prompt(&mut app, &leased_agent);

    let updated = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_config(
            &leased_agent.id,
            crate::provider::AgentExecutionMode::Plan,
            crate::provider::AgentPermissionLevel::Required,
        )
        .expect("a running turn takes a config update");

    assert_eq!(
        updated.execution_mode,
        Some(crate::provider::AgentExecutionMode::Plan)
    );
}

#[test]
fn leased_agent_meta_mode_update_still_waits_for_the_turn() {
    let (mut app, leased_agent) = leased_agent_fixture(false);
    sync_active_prompt(&mut app, &leased_agent);

    let error = RemoteLeaseRuntime::new(&mut app)
        .update_leased_agent_meta_mode(&leased_agent.id, true)
        .expect_err("active prompt ownership should block a meta-mode update");

    assert_active_turn_error(error, "update leased agent meta mode");
}

fn leased_agent_fixture(home_agent_metaagent: bool) -> (DaemonApp, LeasedAgent) {
    leased_agent_fixture_with_config(
        home_agent_metaagent,
        crate::config::DaemonConfig::for_tests(),
    )
}

#[test]
fn mp11_leased_computer_grant_matches_every_lease_coordinate() {
    let (mut app, leased) = leased_agent_fixture(false);
    let grant = crate::transport::relay_peer::LeasedComputerGrant {
        epoch: "epoch".into(),
        home_kernel_id: "home-kernel".into(),
        home_session_id: "home-session".into(),
        home_agent_id: "home-agent".into(),
        leased_agent_id: leased.id.clone(),
        desktop_kernel_id: app.config.daemon_id.clone(),
        target: crate::local::KernelDesktopTarget {
            surface_id: "desktop".into(),
            generation: "generation".into(),
        },
    };
    assert_eq!(
        RemoteLeaseRuntime::new(&mut app)
            .leased_computer_agent(&leased.id, Some(&grant))
            .unwrap()
            .id(),
        leased.backing_agent_id
    );
    for field in [
        "home_kernel_id",
        "home_session_id",
        "home_agent_id",
        "leased_agent_id",
        "desktop_kernel_id",
    ] {
        let mut value = serde_json::to_value(&grant).unwrap();
        value[field] = "foreign".into();
        let forged = serde_json::from_value(value).unwrap();
        assert!(
            RemoteLeaseRuntime::new(&mut app)
                .leased_computer_agent(&leased.id, Some(&forged))
                .is_err(),
            "MP-11: {field}"
        );
    }
    app.sessions_mut()
        .end_session(&leased.backing_session_id)
        .unwrap();
    assert!(RemoteLeaseRuntime::new(&mut app)
        .leased_computer_agent(&leased.id, Some(&grant))
        .is_err());
}
fn leased_agent_fixture_with_config(
    home_agent_metaagent: bool,
    mut config: crate::config::DaemonConfig,
) -> (DaemonApp, LeasedAgent) {
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "home-session",
            "home-agent",
            home_agent_metaagent,
            crate::session::DEFAULT_LOCAL_USER_ID,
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
    (app, leased_agent)
}

fn sync_active_prompt(app: &mut DaemonApp, leased_agent: &LeasedAgent) {
    let prompt = crate::session::PromptQueueItem::new(
        "active-prompt",
        &leased_agent.backing_attachment_id,
        &leased_agent.backing_agent_id,
        "active prompt",
        crate::session::PromptStatus::Running,
    );
    app.prompt_owner_sync_external_active_prompt(
        &leased_agent.backing_session_id,
        &leased_agent.backing_agent_id,
        Some(prompt),
    )
    .expect("active prompt should sync");
}

fn assert_active_turn_error(error: DaemonError, operation: &'static str) {
    match error {
        DaemonError::LocalTransport {
            operation: actual,
            message,
        } => {
            assert_eq!(actual, operation);
            assert!(message.contains("has an active turn"));
        }
        other => panic!("expected active turn error, got {other:?}"),
    }
}
