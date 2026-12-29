//! Linked credentials remain usable across transfer and profile lifecycle operations.
use super::*;
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfileRegistry};
use crate::managed_context::package::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

struct Helpers;
impl Drop for Helpers {
    fn drop(&mut self) {
        crate::provider::shutdown_codex_account_endpoints();
    }
}

fn install_codex_fixture(root: &Path) {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let executable = root.join("codex");
    let endpoint_script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/test_support/codex_account_endpoint.py");
    std::fs::write(&executable, format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export CTXFIX_ACCOUNT_LISTEN=\"$1\"; break; fi; shift; done\nexport CTXFIX_ACCOUNT_LOG={}\nexec python3 {}\n",
        quote(root.join("launches").to_str().unwrap()),
        quote(endpoint_script.to_str().unwrap())
    )).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", executable);
}

async fn request(
    router: &CommandRouter,
    value: serde_json::Value,
) -> Result<LocalDaemonResponse, crate::error::DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = KernelCommand::from_local_request(
        format!("account-links-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            "account-links",
        )
        .await;
    router.dispatch(command, request).await
}

async fn authenticated(router: &CommandRouter, id: &str) {
    let result = request(
        router,
        serde_json::json!({"GetProviderAuthStatus":{
            "provider":"codex", "account_profile":id
        }}),
    )
    .await;
    assert!(
        matches!(&result, Ok(LocalDaemonResponse::ProviderAuthStatus { status })
        if status.auth_state == "authenticated"),
        "linked account must launch and validate: {result:?}"
    );
}

#[tokio::test]
async fn transferred_directory_link_is_a_target_credential_root() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("linked-context-import");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let _helpers = Helpers;
    install_codex_fixture(root.path());
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap())),
        4,
    );
    let source =
        ProviderAccountProfileRegistry::open(root.path().join("source/registry.json")).unwrap();
    source
        .create_managed("local", "codex", "Unused default")
        .unwrap();
    let home = root.path().join("linked-native");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        home.join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-accepted-login-import"}}"#,
    )
    .unwrap();
    let linked = source
        .link_existing("local", "codex", "Directory login", &home)
        .unwrap();
    let materialization = source
        .export_managed_context_materialization("local", "codex", &linked.profile_id)
        .unwrap();
    let plan = ManagedContextPlanBinding {
        context_id: "linked-import".into(),
        plan_digest: format!("sha256:{}", "1".repeat(64)),
        destination: None,
        kernel_context: ManagedContextKernelSelection::Empty,
        development: ManagedContextDevelopmentSelection::Empty,
        provider_accounts: ManagedContextProviderAccountSelection::Selected {
            accounts: vec![ManagedContextProviderAccount {
                provider: "codex".into(),
                account_profile: linked.profile_id.clone(),
            }],
        },
        git_credentials: ManagedContextGitCredentialSelection::None,
        event_connections: Default::default(),
    };
    let exported = export_managed_context_package(ManagedContextPackageExportRequest {
        plan: plan.clone(),
        target_environment_id: "linked-target".into(),
        source_kernel_id: "other-kernel".into(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: config.daemon_id.clone(),
        target_key_thumbprint: "b".repeat(64),
        development: ManagedContextPackageDevelopment::Empty,
        kernel_context: ManagedContextPackageKernel::Empty,
        provider_accounts: ManagedContextPackageProviderAccounts::Selected {
            materializations: vec![materialization],
            vault_logins: vec![],
            vault_seed: None,
        },
        git_credentials: ManagedContextPackageGitCredentials::None,
        event_connections: Default::default(),
        package_path: root.path().join("context.chariox"),
    })
    .unwrap();
    apply_managed_context_package(ManagedContextPackageApplicationRequest {
        transfer_id: "linked-transfer".into(),
        package_path: exported.package_path,
        expected_package_sha256: exported.package_sha256,
        expected_binding: ManagedContextPackageBinding {
            plan,
            target_environment_id: "linked-target".into(),
            source_kernel_id: "other-kernel".into(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: config.daemon_id.clone(),
            target_key_thumbprint: "b".repeat(64),
        },
        development_destination_root: root.path().join("unused-development"),
        target_private_key: "unused-empty-context".into(),
        context_import_target: None,
        provider_account_target: Some(ManagedContextProviderAccountImportTarget {
            registry: router.provider_account_profiles.clone(),
            owner_user_id: "local".into(),
            config,
        }),
        git_credential_target: None,
        event_connection_target: None,
    })
    .unwrap();
    std::fs::remove_dir_all(home).unwrap();
    authenticated(&router, &linked.profile_id).await;
}

#[tokio::test]
async fn linked_account_in_use_blocks_source_registration_removal() {
    source_lifecycle(false).await;
}

#[tokio::test]
async fn linked_account_in_use_blocks_source_data_deletion() {
    source_lifecycle(true).await;
}

async fn source_lifecycle(delete: bool) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("linked-source-lifecycle");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let _helpers = Helpers;
    install_codex_fixture(root.path());
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap())),
        4,
    );
    let profiles = &router.provider_account_profiles;
    let source = profiles
        .create_managed("local", "codex", "Source login")
        .unwrap();
    let environment = profiles
        .resolve_environment("local", "codex", &source.profile_id)
        .unwrap();
    let auth = Path::new(&environment["CODEX_HOME"]).join("auth.json");
    let credential = r#"{"tokens":{"access_token":"synthetic-accepted-login-source"}}"#;
    std::fs::write(&auth, credential).unwrap();
    profiles
        .update_observation(
            "local",
            "codex",
            &source.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let copied = request(&router, serde_json::json!({"CopyProviderAccountToKernel":{
        "provider":"codex", "account_profile":source.profile_id, "operation_id":"source-link",
        "target_kernel_id":config.daemon_id,
        "target_key_thumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key), "replace":false
    }})).await.unwrap();
    let LocalDaemonResponse::ProviderAccountCopied { receipt } = copied else {
        panic!("expected local link")
    };
    let linked_id = receipt.account_profile;
    request(&router, serde_json::json!({"CreateSession":root.session_request().with_agent_defaults(
        crate::session::SessionAgentDefaults::new("codex").with_model("gpt-5.6").with_account_profile(&linked_id),
    )})).await.unwrap();
    authenticated(&router, &linked_id).await;
    let operation = if delete {
        serde_json::json!({"DeleteProviderAccountProfileData":{
            "provider":"codex", "account_profile":source.profile_id, "confirmation_profile_id":source.profile_id
        }})
    } else {
        serde_json::json!({"RemoveProviderAccountProfile":{
            "provider":"codex", "account_profile":source.profile_id
        }})
    };
    let result = request(&router, operation).await;
    let error = result.expect_err("a source cannot be removed while its linked account is in use");
    assert!(
        error.to_string().contains("before"),
        "the refusal must explain recovery: {error}"
    );
    assert_eq!(std::fs::read_to_string(auth).unwrap(), credential);
    profiles.get("local", "codex", &source.profile_id).unwrap();
    authenticated(&router, &linked_id).await;
}

fn install_antigravity_login_fixture(root: &Path) {
    let executable = root.join("agy");
    std::fs::write(
        &executable,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit 0; fi\nif [ \"$1\" = auth ] && [ \"$2\" = status ]; then echo '{\"authenticated\":false}'; exit 1; fi\nprintf 'Open browser to sign in\\n'\nsleep 60\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", executable);
}

#[tokio::test]
async fn removing_failed_trial_account_cancels_active_login_workflow_and_removes_profile() {
    failed_trial_removal(false).await;
}

#[tokio::test]
async fn deleting_failed_trial_account_data_cancels_active_login_workflow_and_deletes_data() {
    failed_trial_removal(true).await;
}

async fn failed_trial_removal(delete_data: bool) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("failed-trial-account-remove");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    install_antigravity_login_fixture(root.path());
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "antigravity", "agy3")
        .unwrap();
    router
        .provider_account_profiles
        .update_observation(
            "local",
            "antigravity",
            &profile.profile_id,
            ProviderAccountAuthState::Unknown,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let started = request(
        &router,
        serde_json::json!({
            "StartProviderLogin": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect("trial login should start");
    let LocalDaemonResponse::ProviderLoginStarted { login } = started else {
        panic!("expected ProviderLoginStarted, got {started:?}");
    };
    let login_id = login.login_id.expect("terminal login must carry login_id");
    assert!(
        router
            .runtime_state()
            .provider_login_process_store()
            .has_running_for_profile("local", "antigravity", &profile.profile_id),
        "trial account must have an active running login workflow before removal"
    );

    let operation = if delete_data {
        serde_json::json!({
            "DeleteProviderAccountProfileData": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
                "confirmation_profile_id": profile.profile_id,
            }
        })
    } else {
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
            }
        })
    };
    let response = request(&router, operation).await.expect(
        "removing or deleting a failed trial account must cancel its active login and succeed",
    );
    if delete_data {
        assert!(matches!(
            response,
            LocalDaemonResponse::ProviderAccountProfileDataDeleted { .. }
        ));
    } else {
        assert!(matches!(
            response,
            LocalDaemonResponse::ProviderAccountProfileRemoved { .. }
        ));
    }

    assert!(
        !router
            .runtime_state()
            .provider_login_process_store()
            .has_running_for_profile("local", "antigravity", &profile.profile_id),
        "active login workflow must be cancelled when the profile is removed"
    );
    let status = request(
        &router,
        serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
    )
    .await
    .expect("cancelled login status should remain queryable");
    assert!(matches!(
        status,
        LocalDaemonResponse::ProviderLoginStatus { login }
            if login.state == crate::local::ProviderLoginProcessState::Cancelled
    ));
    assert!(
        router
            .provider_account_profiles
            .get("local", "antigravity", &profile.profile_id)
            .is_err(),
        "removed profile must no longer exist in registry"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn refused_removal_with_bound_agent_does_not_cancel_running_login() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("bound-agent-keeps-login");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    install_antigravity_login_fixture(root.path());
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "antigravity", "agy3-bound")
        .unwrap();
    request(
        &router,
        serde_json::json!({
            "CreateSession": root.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("antigravity")
                    .with_account_profile(&profile.profile_id)
            )
        }),
    )
    .await
    .expect("session bound to trial profile should be created");

    let started = request(
        &router,
        serde_json::json!({
            "StartProviderLogin": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect("login should start");
    let LocalDaemonResponse::ProviderLoginStarted { login } = started else {
        panic!("expected ProviderLoginStarted");
    };
    let login_id = login.login_id.expect("login_id required");

    let error = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect_err("bound agent must still block account removal");
    assert!(
        error.to_string().contains("still uses this account"),
        "{error}"
    );
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&error).code,
        "provider_account_in_use",
    );
    assert!(
        router
            .runtime_state()
            .provider_login_process_store()
            .has_running_for_profile("local", "antigravity", &profile.profile_id),
        "refused removal must not cancel an active login workflow"
    );

    let _ = request(
        &router,
        serde_json::json!({ "CancelProviderLogin": { "login_id": login_id } }),
    )
    .await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_1809_broken_unauthenticated_trial_bound_agent_falls_back_to_default_on_removal() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row-1809-broken-fallback");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "codex", "broken-trial")
        .unwrap();
    let created = request(
        &router,
        serde_json::json!({
            "CreateSession": root.session_request()
                .with_alias("Design")
                .with_agent_defaults(
                    crate::session::SessionAgentDefaults::new("codex")
                        .with_account_profile(&profile.profile_id)
                )
        }),
    )
    .await
    .expect("session bound to broken trial should be created");
    let LocalDaemonResponse::SessionCreated { session, .. } = created else {
        panic!("expected SessionCreated");
    };
    let agent_id = session.agents()[0].id().to_string();

    let removed = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect("removing never-signed-in broken trial must succeed and fall back bound agent");
    assert!(matches!(
        removed,
        LocalDaemonResponse::ProviderAccountProfileRemoved { .. }
    ));

    let state = request(
        &router,
        serde_json::json!({ "GetSessionState": { "session_id": session.id() } }),
    )
    .await
    .expect("session state should load");
    let LocalDaemonResponse::SessionState { session, .. } = state else {
        panic!("expected SessionState");
    };
    let agent = session
        .agents()
        .iter()
        .find(|entry| entry.id() == agent_id)
        .expect("agent should still exist");
    assert_eq!(
        agent.provider_account_profile(),
        "default",
        "bound agent must fall back to the default account"
    );
    let notice = format!(
        "Account \"broken-trial\" could not sign in and was removed. {} now uses the default Codex account.",
        agent.alias().unwrap_or(agent.id())
    );
    let notices = router
        .runtime_state()
        .agent_notices_for_test(session.id(), &agent_id);
    assert!(
        notices.contains(&notice),
        "the agent whose account changed must have the notice, got {notices:?}",
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

/// A Room whose agent uses a new account, and that account's id and the agent's.
async fn room_on_a_new_account(
    root: &crate::test_support::TestWorktree,
) -> (CommandRouter, String, String) {
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let account = router
        .provider_account_profiles
        .create_managed("local", "codex", "second")
        .unwrap()
        .profile_id;
    let created = request(
        &router,
        serde_json::json!({
            "CreateSession": root.session_request()
                .with_alias("Design")
                .with_agent_defaults(
                    crate::session::SessionAgentDefaults::new("codex")
                        .with_account_profile(&account)
                )
        }),
    )
    .await
    .expect("the Room should be created");
    let LocalDaemonResponse::SessionCreated { session, .. } = created else {
        panic!("expected SessionCreated");
    };
    let agent = session.agents()[0].id().to_string();
    (router, account, agent)
}

async fn assert_removal_refused_and_agent_unchanged(
    router: &CommandRouter,
    account: &str,
    agent: &str,
    why: &str,
) {
    let agent_before = router.runtime_state().agent(agent).unwrap();
    let error = request(
        router,
        serde_json::json!({
            "RemoveProviderAccountProfile": { "provider": "codex", "account_profile": account }
        }),
    )
    .await
    .expect_err(why);
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&error).code,
        "provider_account_in_use",
        "{why}: {error}",
    );
    assert_eq!(
        router.runtime_state().agent(agent).unwrap(),
        agent_before,
        "{why}: the agent stays as it was",
    );
    assert!(
        router
            .provider_account_profiles
            .get("local", "codex", account)
            .is_ok(),
        "{why}: the account stays",
    );
}

#[tokio::test]
async fn an_account_that_once_signed_in_keeps_its_agents_whatever_its_state_is_now() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row-1809-once-signed-in");
    let (router, account, agent) = room_on_a_new_account(&root).await;
    let observe = |state| {
        router
            .provider_account_profiles
            .update_observation("local", "codex", &account, state, None, None, None, None)
            .unwrap();
    };
    observe(ProviderAccountAuthState::Authenticated);
    for state in [
        ProviderAccountAuthState::Error,
        ProviderAccountAuthState::Unknown,
        ProviderAccountAuthState::Expired,
    ] {
        observe(state);
        assert_removal_refused_and_agent_unchanged(
            &router,
            &account,
            &agent,
            &format!("{state:?} after a sign-in"),
        )
        .await;
    }
    router
        .provider_account_profiles
        .mark_logged_out("local", "codex", &account)
        .unwrap();
    assert_removal_refused_and_agent_unchanged(&router, &account, &agent, "signed out").await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_failed_account_of_an_agent_on_another_machine_is_not_removed() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row-1809-other-machine");
    let (router, account, agent) = room_on_a_new_account(&root).await;
    router
        .app
        .lock()
        .await
        .agents
        .bind_remote_execution(
            &agent,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "other-kernel".to_string(),
                worker_machine_id: "other-machine".to_string(),
                execution_lease_id: "lease".to_string(),
                leased_agent_id: "leased-agent".to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: None,
                worker_worktree_id: None,
            },
        )
        .unwrap();
    assert_removal_refused_and_agent_unchanged(&router, &account, &agent, "other machine").await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_1809_in_use_removal_refusal_names_room_in_plain_words() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row-1809-in-use-room");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let linked_dir = root.path().join("linked-codex");
    std::fs::create_dir_all(&linked_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&linked_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let profile = router
        .provider_account_profiles
        .link_existing("local", "codex", "work-acct", &linked_dir)
        .unwrap();
    request(
        &router,
        serde_json::json!({
            "CreateSession": root.session_request()
                .with_alias("Design")
                .with_agent_defaults(
                    crate::session::SessionAgentDefaults::new("codex")
                        .with_account_profile(&profile.profile_id)
                )
        }),
    )
    .await
    .expect("session should be created");

    let error = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect_err("linked profile in use must refuse removal");
    assert_eq!(
        error.to_string(),
        "An agent in Room design still uses this account. Choose another account for it or delete the agent first."
    );
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&error).code,
        "provider_account_in_use",
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn refused_delete_with_mismatched_confirmation_does_not_cancel_running_login() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("mismatched-confirm-keeps-login");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    install_antigravity_login_fixture(root.path());
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "antigravity", "agy3-confirm")
        .unwrap();

    let started = request(
        &router,
        serde_json::json!({
            "StartProviderLogin": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .expect("login should start");
    let LocalDaemonResponse::ProviderLoginStarted { login } = started else {
        panic!("expected ProviderLoginStarted");
    };
    let login_id = login.login_id.expect("login_id required");

    let error = request(
        &router,
        serde_json::json!({
            "DeleteProviderAccountProfileData": {
                "provider": "antigravity",
                "account_profile": profile.profile_id,
                "confirmation_profile_id": "wrong-profile-id",
            }
        }),
    )
    .await
    .expect_err("mismatched confirmation must refuse account delete");
    assert!(
        error
            .to_string()
            .contains("destructive confirmation does not match profile id"),
        "{error}"
    );
    assert!(
        router
            .runtime_state()
            .provider_login_process_store()
            .has_running_for_profile("local", "antigravity", &profile.profile_id),
        "refused delete must not cancel an active login workflow"
    );

    let _ = request(
        &router,
        serde_json::json!({ "CancelProviderLogin": { "login_id": login_id } }),
    )
    .await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

// tracker#387: the first catalog read after an account is added named the providers from before
// it, so a client fell back to a signed-out provider. The next read lists the new account's provider.
#[tokio::test]
async fn an_added_account_is_connected_on_the_next_catalog_read() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("added-account-catalog");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    // An Antigravity CLI whose model probe answers for any account.
    let executable = root.path().join("agy");
    std::fs::write(
        &executable,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit 0; fi\nread -r init\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r session\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"s1\",\"models\":{\"currentModelId\":\"gemini-4-neon\",\"availableModels\":[{\"modelId\":\"gemini-4-neon\",\"name\":\"Gemini 4 Neon\"}]}}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &executable);
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    async fn connected(router: &CommandRouter) -> Vec<String> {
        match request(router, serde_json::json!({"GetProviderCatalog": {}})).await {
            Ok(LocalDaemonResponse::ProviderCatalog { catalog }) => catalog.connected,
            other => panic!("expected ProviderCatalog, got {other:?}"),
        }
    }

    let before = connected(&router).await;
    assert!(!before.contains(&"antigravity".to_string()), "{before:?}");
    // As in the drill, the added account is the provider's default, which a whole-machine read offers.
    let added = request(
        &router,
        serde_json::json!({"CreateProviderAccountProfile": {"provider": "antigravity", "label": "Copied account"}}),
    )
    .await
    .expect("the account is added");
    let LocalDaemonResponse::ProviderAccountProfile { profile } = added else {
        panic!("expected ProviderAccountProfile, got {added:?}")
    };
    request(
        &router,
        serde_json::json!({"SetDefaultProviderAccountProfile": {"provider": "antigravity", "account_profile": profile.profile_id}}),
    )
    .await
    .expect("the added account becomes the default");

    let after = connected(&router).await;
    assert!(
        after.contains(&"antigravity".to_string()),
        "the read after the account was added must list it, not the catalog from before: {after:?}"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn local_account_removal_erases_only_its_own_vault_login_and_managed_folder() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("remove-local-sign-in");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
    let mut config =
        DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let vault = config.private_runtime_state_root().join("fixture-vault");
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap())),
        4,
    );
    let profiles = &router.provider_account_profiles;
    let unlock = || {
        crate::secret::unlock_chariox_encrypted_vault(
            &vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap()
    };
    unlock();
    let secrets = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )
    .unwrap();
    let register = |name: &str| {
        let profile = profiles.create_managed("local", "claude", name).unwrap();
        let credential = crate::provider::store_provider_account_credential(
            &config,
            "local",
            "claude",
            &profile.profile_id,
            &format!("sk-ant-oat01-SYNTHETIC-only-for-removal-{name}"),
            false,
        )
        .unwrap();
        let folder = config
            .account_profile_registry_path()
            .parent()
            .unwrap()
            .join("provider-accounts/local/claude")
            .join(&profile.profile_id);
        let file = crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .path_for(&credential.credential_id)
            .unwrap();
        assert!(secrets
            .vault_slot_holds_value(&credential.credential_id)
            .unwrap());
        assert!(folder.is_dir() && file.is_file());
        (profile.profile_id, credential.credential_id, folder, file)
    };
    let (other, other_slot, other_root, other_file) = register("Keep");
    for delete_data in [false, true] {
        let (profile, slot, folder, descriptor) =
            register(if delete_data { "Delete" } else { "Remove" });
        let remove = if delete_data {
            serde_json::json!({"DeleteProviderAccountProfileData":{
                "provider":"claude", "account_profile":profile, "confirmation_profile_id":profile
            }})
        } else {
            serde_json::json!({"RemoveProviderAccountProfile":{"provider":"claude", "account_profile":profile}})
        };
        request(&router, remove).await.unwrap();
        assert!(profiles.get("local", "claude", &profile).is_err());
        assert!(!secrets.vault_slot_holds_value(&slot).unwrap());
        assert!(!folder.exists() && !descriptor.exists());
        assert!(profiles.get("local", "claude", &other).is_ok());
        assert!(secrets.vault_slot_holds_value(&other_slot).unwrap());
        assert!(other_root.is_dir() && other_file.is_file());
    }
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    let file_only = profiles.create_managed("local", "codex", "Files").unwrap();
    request(
        &router,
        serde_json::json!({"RemoveProviderAccountProfile":{
            "provider":"codex","account_profile":file_only.profile_id
        }}),
    )
    .await
    .expect("an unrelated locked Vault does not block a file-only account");
    router.runtime_state().shutdown_cleanup().await.unwrap();
}
