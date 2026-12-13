//! Row 730: an unattended workflow launch whose provider or Project Environment needs a locked
//! Vault waits cleanly on the Room's unlock card instead of failing after the 60 s interactive
//! launch timeout.
use super::*;

struct WorkflowVaultFixture {
    _root: crate::test_support::TestWorktree,
    _app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    workflow_id: String,
    endpoint_id: String,
    vault_path: std::path::PathBuf,
}

async fn locked_vault_workflow_fixture(
    label: &str,
    unlock_policy: crate::config::CredentialVaultUnlockPolicy,
    with_project_secrets: bool,
) -> WorkflowVaultFixture {
    let root = crate::test_support::TestWorktree::new(label);
    let vault_path = root.path().join("vault.json");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.unlock_policy = unlock_policy;
    config.user_config.credential_vault.path = vault_path.display().to_string();

    let (app, runtime, session_id, _) = agent_config_runtime_with_config(config.clone()).await;
    let profile = {
        let locked = app.lock().await;
        locked
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Vaulted Workflow Claude",
            )
            .expect("managed Claude profile should create")
    };
    let agent = {
        let mut locked = app.lock().await;
        crate::app::KernelSessionService::new(&mut locked)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "claude")
                    .with_model("claude-haiku-5-5")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .expect("workflow Claude agent should create")
    };
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "workflow vault passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("vault should initialize");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
        "synthetic-workflow-claude-token",
        false,
    )
    .expect("vaulted Claude credential should store");
    {
        let locked = app.lock().await;
        crate::test_support::authenticate_provider_account(
            &locked.provider_account_profile_registry(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
        )
        .expect("Claude profile should mark authenticated");
    }
    // Seed the first-use Claude CLI check so unit tests with a synthetic token never invoke
    // the real `claude` binary against the network.
    let credential_id = crate::provider::provider_account_credential_id(
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
    );
    let _ = runtime
        .owned
        .claude_token_checks
        .check(&credential_id, || async { Ok(()) })
        .await;
    if with_project_secrets {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should exist");
        let project_id = session.project_id().to_string();
        let vault = crate::secret::project_environment_vault(&config).expect("project vault");
        vault
            .set_secret(
                &crate::project_environment::project_environment_vault_service(&project_id),
                "WORKFLOW_API_SECRET",
                "synthetic-project-secret",
            )
            .expect("project secret should store");
        crate::project_environment::ProjectEnvironmentStore::new(
            &runtime
                .owned
                .config_projection
                .snapshot()
                .private_runtime_state_root(),
        )
        .save(
            &project_id,
            0,
            crate::project_environment::ProjectEnvironmentRecord {
                schema: crate::project_environment::PROJECT_ENVIRONMENT_SCHEMA,
                variables: "WORKFLOW_PLAIN_VAR=from-project\n".to_string(),
                secrets: vec!["WORKFLOW_API_SECRET".to_string()],
                ..Default::default()
            },
        )
        .expect("project environment should save");
    }
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("vault should lock");
    crate::secret::clear_vault_secret_process_cache().expect("secret cache should clear");

    let (workflow_id, endpoint_id) = {
        let mut sessions = runtime.owned.session_store.write();
        let workflow = sessions
            .create_workflow(&session_id, Some("unattended-vault-wf".to_string()))
            .expect("workflow should create");
        let node = sessions
            .add_workflow_node(&session_id, workflow.id(), agent.id())
            .expect("workflow node should add");
        let endpoint = sessions
            .create_workflow_endpoint(&session_id, workflow.id(), node.id(), Some("entry".into()))
            .expect("workflow endpoint should create");
        (workflow.id().to_string(), endpoint.id().to_string())
    };

    WorkflowVaultFixture {
        _root: root,
        _app: app,
        runtime,
        session_id,
        agent_id: agent.id().to_string(),
        workflow_id,
        endpoint_id,
        vault_path,
    }
}

async fn invoke_workflow(fx: &WorkflowVaultFixture) -> crate::session::WorkflowRun {
    let (response, _) = fx
        .runtime
        .execute_workflow_invoke_endpoint_request(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: fx.session_id.clone(),
                workflow_ref: fx.workflow_id.clone(),
                endpoint_ref: fx.endpoint_id.clone(),
                queue_ref: None,
                prompt: Some("run unattended check".to_string()),
                publication_invocation: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
        )
        .await;
    match response.expect("workflow endpoint invocation must not fail on locked vault") {
        crate::local::LocalDaemonResponse::WorkflowRunInvoked { workflow_run, .. } => workflow_run,
        other => panic!("expected WorkflowRunInvoked, got {other:?}"),
    }
}

async fn wait_for_vault_unlock_card(
    fx: &WorkflowVaultFixture,
) -> crate::session::RuntimeInteraction {
    for _ in 0..200 {
        if let Some(card) = fx
            .runtime
            .owned
            .session_store
            .get_session(&fx.session_id)
            .expect("session exists")
            .active_interactions()
            .iter()
            .find(|card| card.id().starts_with("vault-unlock-"))
            .cloned()
        {
            return card;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("vault unlock card did not appear in Room");
}

#[tokio::test(start_paused = true)]
async fn unattended_workflow_launch_waits_past_launch_timeout_for_locked_vault() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-waits-past-60s",
        crate::config::CredentialVaultUnlockPolicy::Ttl,
        false,
    )
    .await;
    let started = invoke_workflow(&fx).await;
    let card = wait_for_vault_unlock_card(&fx).await;
    assert_eq!(
        card.timeout_sec(),
        None,
        "unlock card must have no deadline"
    );

    // Advance well past the 60 s interactive launch timeout (2 hours).
    tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)).await;

    let session = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists");
    let run = session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == started.id())
        .expect("workflow run remains recorded");
    assert!(
        !run.status().is_terminal(),
        "unattended workflow launch must keep waiting past 60 s instead of failing: status={:?}, failures={:?}",
        run.status(),
        run.failure_events()
    );
    let provider_run = fx
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&fx.session_id, &fx.agent_id)
        .expect("workflow provider run stays active while waiting");
    assert_eq!(
        provider_run.state(),
        crate::provider::ProviderRunState::Starting,
        "provider run must remain Starting while waiting for Vault unlock"
    );
    let cards: Vec<_> = session
        .active_interactions()
        .iter()
        .filter(|c| c.id().starts_with("vault-unlock-"))
        .collect();
    assert_eq!(cards.len(), 1, "one unlock card stays open in the Room");
    assert!(
        super::super::vault_unlock_requests::agent_waits_on_vault(&fx.session_id, &fx.agent_id),
        "agent must still be tracked as waiting on Vault"
    );

    // Clean up background wait task by cancelling the workflow run before drop.
    let _ = fx
        .runtime
        .execute_workflow_cancel_run_request(crate::local::CancelWorkflowRunRequest {
            session_id: fx.session_id.clone(),
            workflow_run_ref: started.id().to_string(),
        })
        .await;
}

#[tokio::test]
async fn cancelling_vault_unlock_card_fails_waiting_workflow_launch_cleanly() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-cancel-card",
        crate::config::CredentialVaultUnlockPolicy::Ttl,
        false,
    )
    .await;
    let started = invoke_workflow(&fx).await;
    let card = wait_for_vault_unlock_card(&fx).await;

    let owner = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists")
        .owner_user_id()
        .to_string();
    fx.runtime
        .resolve_terminal_runtime_interaction(
            &fx.session_id,
            card.id(),
            "cancel",
            None,
            Some(&owner),
        )
        .await
        .expect("cancelling unlock card should succeed");

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let session = fx
                .runtime
                .owned
                .session_store
                .get_session(&fx.session_id)
                .expect("session exists");
            let failed = session
                .workflow_runs()
                .iter()
                .find(|r| r.id() == started.id())
                .is_some_and(|r| r.status() == crate::session::WorkflowRunStatus::Failed);
            let run_ended = fx
                .runtime
                .owned
                .provider_store
                .get_run_for_agent(&fx.session_id, &fx.agent_id)
                .is_none_or(|r| r.state() == crate::provider::ProviderRunState::Ended);
            if failed && run_ended {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("declining the unlock card must fail the waiting workflow run cleanly");

    assert!(
        !super::super::vault_unlock_requests::agent_waits_on_vault(&fx.session_id, &fx.agent_id),
        "agent must no longer wait on Vault after refusal"
    );
}

#[tokio::test(start_paused = true)]
async fn workflow_launch_with_project_secrets_and_vaulted_claude_waits_past_launch_timeout() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-project-secrets",
        crate::config::CredentialVaultUnlockPolicy::Always,
        true,
    )
    .await;
    // Synchronous workflow admission must NOT fail when Project Secrets need a locked Vault.
    let started = invoke_workflow(&fx).await;
    let card = wait_for_vault_unlock_card(&fx).await;
    assert_eq!(
        card.timeout_sec(),
        None,
        "unlock card must have no deadline"
    );

    // Advance well past 60 s: must keep waiting cleanly, not fail with vault_unlock_card_open.
    tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)).await;

    let session = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists");
    let run = session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == started.id())
        .expect("workflow run remains recorded");
    assert!(
        !run.status().is_terminal(),
        "workflow launch with Project Secrets + vaulted Claude must keep waiting past 60 s: status={:?}, failures={:?}",
        run.status(),
        run.failure_events()
    );
    let _ = fx
        .runtime
        .execute_workflow_cancel_run_request(crate::local::CancelWorkflowRunRequest {
            session_id: fx.session_id.clone(),
            workflow_run_ref: started.id().to_string(),
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelling_workflow_run_while_waiting_on_locked_vault_retires_starting_run() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-cancel-run",
        crate::config::CredentialVaultUnlockPolicy::Ttl,
        false,
    )
    .await;
    let started = invoke_workflow(&fx).await;
    let _card = wait_for_vault_unlock_card(&fx).await;
    assert!(super::super::vault_unlock_requests::agent_waits_on_vault(
        &fx.session_id,
        &fx.agent_id
    ));

    let (response, _) = fx
        .runtime
        .execute_workflow_cancel_run_request(crate::local::CancelWorkflowRunRequest {
            session_id: fx.session_id.clone(),
            workflow_run_ref: started.id().to_string(),
        })
        .await;
    let crate::local::LocalDaemonResponse::WorkflowRunCancelled { workflow_run, .. } =
        response.expect("cancel workflow run should succeed")
    else {
        panic!("expected WorkflowRunCancelled");
    };
    assert_eq!(
        workflow_run.status(),
        crate::session::WorkflowRunStatus::Stopped
    );

    // Idle Starting provider run must be ended immediately so a later Vault unlock cannot launch it.
    let provider_run = fx
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&fx.session_id, &fx.agent_id);
    assert!(
        provider_run.is_none_or(|r| r.state() == crate::provider::ProviderRunState::Ended),
        "cancelling the waiting workflow run must terminate its idle Starting provider run"
    );

    // Wait briefly for the detached launch task to notice retirement and drop AgentVaultWait.
    for _ in 0..50 {
        if !super::super::vault_unlock_requests::agent_waits_on_vault(&fx.session_id, &fx.agent_id)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        !super::super::vault_unlock_requests::agent_waits_on_vault(&fx.session_id, &fx.agent_id),
        "retired Starting run must stop holding AgentVaultWait promptly without waiting for Vault unlock"
    );
}

#[tokio::test(start_paused = true)]
async fn single_use_vault_unlock_resolves_both_claude_token_and_project_secrets() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-single-use-both",
        crate::config::CredentialVaultUnlockPolicy::Always,
        true,
    )
    .await;
    let (provider_run_id, retired) = fx
        .runtime
        .owned
        .workflow_ensure_provider_run(&fx.session_id, &fx.agent_id, false, None)
        .expect("locked vault with Project Secrets must not fail synchronous workflow admission");
    assert!(retired.is_none());
    let run = fx
        .runtime
        .owned
        .provider_store
        .get_run(&provider_run_id)
        .expect("workflow provider run should exist");
    let mut env = fx
        .runtime
        .owned
        .take_pending_provider_launch_credentials(&provider_run_id);

    let mut resolve = Box::pin(
        fx.runtime
            .resolve_workflow_provider_launch_environment_with_vault(&run, &mut env),
    );
    tokio::select! {
        res = &mut resolve => panic!("workflow env resolution ended before unlock: {res:?}"),
        () = tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)) => {}
    }

    let card = wait_for_vault_unlock_card(&fx).await;
    let owner = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists")
        .owner_user_id()
        .to_string();
    let unlock_choice = card
        .choices()
        .iter()
        .find(|c| c.vault_unlock() == Some(crate::local::VaultUnlockDuration::Once))
        .expect("single-use choice exists")
        .id()
        .to_string();
    fx.runtime
        .resolve_terminal_runtime_interaction(
            &fx.session_id,
            card.id(),
            &unlock_choice,
            Some("workflow vault passphrase"),
            Some(&owner),
        )
        .await
        .expect("unlock card should resolve");

    let updated = resolve
        .await
        .expect("both Claude token and Project Environment must resolve after one unlock")
        .expect("deferred Project Environment updates the Starting run");

    let pairs: std::collections::BTreeMap<&str, &str> = env.iter().collect();
    assert_eq!(
        pairs.get("CLAUDE_CODE_OAUTH_TOKEN").copied(),
        Some("synthetic-workflow-claude-token")
    );
    assert_eq!(
        pairs.get("WORKFLOW_PLAIN_VAR").copied(),
        Some("from-project")
    );
    assert_eq!(
        pairs.get("WORKFLOW_API_SECRET").copied(),
        Some("synthetic-project-secret")
    );
    assert!(
        updated.project_environment_revision().is_some(),
        "deferred Project Environment revision must be recorded on the Starting run"
    );
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&fx.vault_path)
            .expect("vault status")
            .unlocked,
        "single-use unlock must re-lock after resolving both credentials and Project Secrets"
    );
}

#[tokio::test(start_paused = true)]
async fn project_variables_do_not_skip_vaulted_claude_resolution() {
    let fx = locked_vault_workflow_fixture(
        "wf-vault-plain-vars-claude",
        crate::config::CredentialVaultUnlockPolicy::Ttl,
        false,
    )
    .await;
    let project_id = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists")
        .project_id()
        .to_string();
    crate::project_environment::ProjectEnvironmentStore::new(
        &fx.runtime
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root(),
    )
    .save(
        &project_id,
        0,
        crate::project_environment::ProjectEnvironmentRecord {
            schema: crate::project_environment::PROJECT_ENVIRONMENT_SCHEMA,
            variables: "ONLY_PLAIN_VAR=kept\n".to_string(),
            ..Default::default()
        },
    )
    .expect("project variables should save");

    let (provider_run_id, _) = fx
        .runtime
        .owned
        .workflow_ensure_provider_run(&fx.session_id, &fx.agent_id, false, None)
        .expect("workflow admission should succeed");
    let run = fx
        .runtime
        .owned
        .provider_store
        .get_run(&provider_run_id)
        .expect("workflow provider run should exist");
    let mut env = fx
        .runtime
        .owned
        .take_pending_provider_launch_credentials(&provider_run_id);
    assert!(
        !env.is_empty(),
        "synchronous Project Variables pre-populate provider_credential_env"
    );

    let mut resolve = Box::pin(
        fx.runtime
            .resolve_workflow_provider_launch_environment_with_vault(&run, &mut env),
    );
    tokio::select! {
        res = &mut resolve => panic!("must still wait on locked Vault for Claude token: {res:?}"),
        () = tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)) => {}
    }

    let card = wait_for_vault_unlock_card(&fx).await;
    let owner = fx
        .runtime
        .owned
        .session_store
        .get_session(&fx.session_id)
        .expect("session exists")
        .owner_user_id()
        .to_string();
    let unlock_choice = card
        .choices()
        .iter()
        .find(|c| c.vault_unlock() == Some(crate::local::VaultUnlockDuration::UntilKernelStops))
        .expect("kernel unlock choice exists")
        .id()
        .to_string();
    fx.runtime
        .resolve_terminal_runtime_interaction(
            &fx.session_id,
            card.id(),
            &unlock_choice,
            Some("workflow vault passphrase"),
            Some(&owner),
        )
        .await
        .expect("unlock card should resolve");

    resolve
        .await
        .expect("vaulted Claude token must resolve and merge with Project Variables");
    let pairs: std::collections::BTreeMap<&str, &str> = env.iter().collect();
    assert_eq!(pairs.get("ONLY_PLAIN_VAR").copied(), Some("kept"));
    assert_eq!(
        pairs.get("CLAUDE_CODE_OAUTH_TOKEN").copied(),
        Some("synthetic-workflow-claude-token")
    );
}
