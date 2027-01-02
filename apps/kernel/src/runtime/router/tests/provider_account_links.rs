// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal, ..
    } = removed
    else {
        panic!("expected ProviderAccountProfileRemoved, got {removed:?}");
    };
    let pending = pending_removal.expect("removal must open an Undo window");
    // During the Undo window the bound agent is not moved for good yet.
    let during_undo = request(
        &router,
        serde_json::json!({ "GetSessionState": { "session_id": session.id() } }),
    )
    .await
    .expect("session state during Undo should load");
    let LocalDaemonResponse::SessionState {
        session: during_session,
        ..
    } = during_undo
    else {
        panic!("expected SessionState");
    };
    let during_agent = during_session
        .agents()
        .iter()
        .find(|entry| entry.id() == agent_id)
        .expect("agent should still exist");
    assert_eq!(
        during_agent.provider_account_profile(),
        profile.profile_id,
        "bound agent must keep its account until the Undo window expires"
    );
    crate::runtime::provider_account_control::finalize_due_provider_account_removals_at(
        &router.runtime_state(),
        pending.finalize_at_ms,
    )
    .await
    .unwrap();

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
        let response = request(&router, remove).await.unwrap();
        assert!(profiles.get("local", "claude", &profile).is_err());
        if let LocalDaemonResponse::ProviderAccountProfileRemoved {
            pending_removal: Some(pending),
            ..
        } = response
        {
            // During the Undo window local files and Vault secret stay intact until expiry.
            assert!(secrets.vault_slot_holds_value(&slot).unwrap());
            assert!(folder.is_dir() && descriptor.is_file());
            crate::runtime::provider_account_control::finalize_due_provider_account_removals_at(
                &router.runtime_state(),
                pending.finalize_at_ms,
            )
            .await
            .unwrap();
        }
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

#[tokio::test]
async fn undo_remove_restores_account_default_files_vault_and_bound_agent_while_blocking_use() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("undo-account-remove-full");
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
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "fixture-pass",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap())),
        4,
    );
    let profiles = router.provider_account_profiles.clone();
    let primary = profiles
        .create_managed("local", "claude", "Primary")
        .unwrap();
    let backup = profiles
        .create_managed("local", "claude", "Backup")
        .unwrap();
    profiles
        .set_default("local", "claude", &primary.profile_id)
        .unwrap();
    let credential = crate::provider::store_provider_account_credential(
        &config,
        "local",
        "claude",
        &primary.profile_id,
        "sk-ant-oat01-SYNTHETIC-undo-test",
        false,
    )
    .unwrap();
    let folder = config
        .account_profile_registry_path()
        .parent()
        .unwrap()
        .join("provider-accounts/local/claude")
        .join(&primary.profile_id);
    let secrets = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )
    .unwrap();

    // Remove default account -> enters Undo window (5s displayed, 7s kernel hold).
    let removed = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "claude",
                "account_profile": primary.profile_id,
            }
        }),
    )
    .await
    .expect("remove should stage Undo window");
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(pending),
        ..
    } = removed
    else {
        panic!("expected ProviderAccountProfileRemoved with pending_removal");
    };
    assert_eq!(
        pending.undo_display_ms,
        crate::account_profile::PROVIDER_ACCOUNT_REMOVE_UNDO_DISPLAY_MS
    );
    assert_eq!(
        pending.finalize_at_ms,
        pending.removed_at_ms + crate::account_profile::PROVIDER_ACCOUNT_REMOVE_UNDO_KERNEL_MS
    );

    // During Undo: hidden from list, visible in pending_removals, unusable by get(), files+Vault intact.
    let listed = request(
        &router,
        serde_json::json!({ "ListProviderAccountProfiles": { "provider": "claude" } }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfilesListed {
        profiles: listed_profiles,
        pending_removals,
        ..
    } = listed
    else {
        panic!("expected ProviderAccountProfilesListed");
    };
    assert!(listed_profiles
        .iter()
        .all(|p| p.profile_id != primary.profile_id));
    assert_eq!(pending_removals.len(), 1);
    assert_eq!(pending_removals[0].removal_id, pending.removal_id);
    let get_err = profiles
        .get("local", "claude", &primary.profile_id)
        .expect_err("account must not be usable while Undo is open");
    assert!(
        get_err.to_string().contains("being removed"),
        "expected plain removal refusal, got: {get_err}"
    );
    assert!(folder.is_dir());
    assert!(secrets
        .vault_slot_holds_value(&credential.credential_id)
        .unwrap());

    // Undo restores the account, restores its Default flag, and keeps files + Vault intact.
    let undone = request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": pending.removal_id,
            }
        }),
    )
    .await
    .expect("Undo inside window must succeed");
    let LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
        profile: restored,
        already_undone,
    } = undone
    else {
        panic!("expected ProviderAccountProfileRemovalUndone");
    };
    assert!(!already_undone);
    assert_eq!(restored.profile_id, primary.profile_id);
    assert!(restored.is_default, "Undo must restore default selection");
    assert!(
        !profiles
            .get("local", "claude", &backup.profile_id)
            .unwrap()
            .is_default,
        "temporarily promoted backup default must be demoted on Undo"
    );
    assert!(folder.is_dir());
    assert!(secrets
        .vault_slot_holds_value(&credential.credential_id)
        .unwrap());

    // Bound idle failed-trial agent: not moved during Undo, message attempt refuses cleanly,
    // and Undo keeps the agent on its original account with no fallback notice.
    let trial = profiles
        .create_managed("local", "codex", "TrialUndo")
        .unwrap();
    let created = request(
        &router,
        serde_json::json!({
            "CreateSession": root.session_request()
                .with_alias("UndoRoom")
                .with_agent_defaults(
                    crate::session::SessionAgentDefaults::new("codex")
                        .with_account_profile(&trial.profile_id)
                )
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::SessionCreated { session, .. } = created else {
        panic!("expected SessionCreated");
    };
    let agent_id = session.agents()[0].id().to_string();
    let trial_removed = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": trial.profile_id,
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(trial_pending),
        ..
    } = trial_removed
    else {
        panic!("expected pending_removal for trial account");
    };
    assert_eq!(
        router
            .runtime_state()
            .agent(&agent_id)
            .unwrap()
            .provider_account_profile(),
        trial.profile_id,
        "agent must not move to default before Undo expires"
    );
    let resolve_during_undo = profiles.resolve_environment("local", "codex", &trial.profile_id);
    assert!(resolve_during_undo
        .expect_err("launch resolution during Undo must fail cleanly")
        .to_string()
        .contains("being removed"));
    request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": trial_pending.removal_id,
            }
        }),
    )
    .await
    .expect("Undo must restore trial account and keep agent binding");
    assert_eq!(
        router
            .runtime_state()
            .agent(&agent_id)
            .unwrap()
            .provider_account_profile(),
        trial.profile_id
    );
    assert!(
        router
            .runtime_state()
            .agent_notices_for_test(session.id(), &agent_id)
            .is_empty(),
        "Undo must not post a removal fallback notice"
    );
    assert!(profiles.get("local", "codex", &trial.profile_id).is_ok());

    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn undo_remove_double_press_and_concurrent_page_plus_agent_undo_are_idempotent() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("undo-account-remove-race");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "codex", "RaceAccount")
        .unwrap();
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
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(pending),
        ..
    } = removed
    else {
        panic!("expected pending removal");
    };

    // Concurrent Undo from a second open page and from an agent command at the exact same time.
    let agent_tokens = crate::runtime::metaagent_command_registry::tokenize_command(&format!(
        "provider accounts undo-remove {}",
        pending.removal_id
    ))
    .expect("agent undo-remove command must tokenize");
    let agent_req =
        crate::runtime::router::meta_runtime_command::account_copy_request(&agent_tokens)
            .expect("agent undo-remove command must parse");
    let mut agent_cmd = KernelCommand::from_local_request(
        format!("agent-undo-{}", rand::random::<u64>()),
        None,
        None,
        &agent_req,
    );
    agent_cmd.caller = router
        .local_terminal_caller(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            "agent-undo",
        )
        .await;
    let (page_res, agent_res) = tokio::join!(
        request(
            &router,
            serde_json::json!({
                "UndoRemoveProviderAccountProfile": {
                    "removal_id": pending.removal_id,
                }
            }),
        ),
        router.dispatch(agent_cmd, agent_req)
    );
    let LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
        profile: p1,
        already_undone: a1,
    } = page_res.expect("page Undo must succeed")
    else {
        panic!("expected ProviderAccountProfileRemovalUndone from page");
    };
    let LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
        profile: p2,
        already_undone: a2,
    } = agent_res.expect("agent Undo must succeed")
    else {
        panic!("expected ProviderAccountProfileRemovalUndone from agent");
    };
    assert_eq!(p1.profile_id, profile.profile_id);
    assert_eq!(p2.profile_id, profile.profile_id);
    assert_ne!(
        a1, a2,
        "exactly one concurrent Undo must win and the other be idempotent"
    );

    // Pressing Undo a second/third time on the same removal_id stays idempotent.
    let repeat = request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": pending.removal_id,
            }
        }),
    )
    .await
    .expect("repeated Undo press must be idempotent");
    assert!(matches!(
        repeat,
        LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
            already_undone: true,
            ..
        }
    ));
    let listed = router
        .provider_account_profiles
        .list("local", Some("codex"))
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .filter(|entry| entry.profile_id == profile.profile_id)
            .count(),
        1,
        "concurrent and repeated Undos must never duplicate the profile"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn remove_undo_remove_again_uses_new_marks_and_rejects_stale_undo_id() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("undo-account-remove-again");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap())),
        4,
    );
    let profile = router
        .provider_account_profiles
        .create_managed("local", "codex", "AgainAccount")
        .unwrap();
    let folder = config
        .account_profile_registry_path()
        .parent()
        .unwrap()
        .join("provider-accounts/local/codex")
        .join(&profile.profile_id);

    let first = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(first_pending),
        ..
    } = first
    else {
        panic!("expected first pending removal");
    };
    request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": first_pending.removal_id,
            }
        }),
    )
    .await
    .unwrap();

    // Removing again gets a brand-new removal_id and fresh marks.
    let second = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": profile.profile_id,
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(second_pending),
        ..
    } = second
    else {
        panic!("expected second pending removal");
    };
    assert_ne!(
        first_pending.removal_id, second_pending.removal_id,
        "re-removing after Undo must generate a new removal id"
    );

    // Stale first removal_id must NOT undo the second removal or pretend already_undone.
    request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": first_pending.removal_id,
            }
        }),
    )
    .await
    .expect_err("stale removal_id from before Undo must not cancel the second removal");

    // Restart before finalize_at_ms preserves the Undo window; finalizing at deadline deletes.
    let reopened = crate::account_profile::ProviderAccountProfileRegistry::open(
        config.account_profile_registry_path(),
    )
    .unwrap();
    let (early_done, early_err) = reopened
        .finish_due_account_removals_at(&config, second_pending.removed_at_ms + 1_000)
        .unwrap();
    assert!(early_done.is_empty() && early_err.is_none());
    assert!(
        folder.is_dir(),
        "restart before Undo expiry must not delete files"
    );

    crate::runtime::provider_account_control::finalize_due_provider_account_removals_at(
        &router.runtime_state(),
        second_pending.finalize_at_ms,
    )
    .await
    .unwrap();
    assert!(
        !folder.exists(),
        "folder must be deleted once Undo window expires"
    );
    let late_undo = request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": second_pending.removal_id,
            }
        }),
    )
    .await
    .expect_err("Undo after finalization must be refused");
    assert!(
        late_undo.to_string().contains("already finished"),
        "expected finished refusal, got: {late_undo}"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn undo_remove_restart_after_expiry_falls_back_bound_idle_trial_agent_to_default() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("undo-remove-restart-after-expiry");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));

    let (session_id, agent_id, profile_id, folder) = {
        let router = CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(
                crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
            )),
            4,
        );
        let profile = router
            .provider_account_profiles
            .create_managed("local", "codex", "broken-trial-restart")
            .unwrap();
        let folder = config
            .account_profile_registry_path()
            .parent()
            .unwrap()
            .join("provider-accounts/local/codex")
            .join(&profile.profile_id);
        assert!(folder.is_dir());

        let created = request(
            &router,
            serde_json::json!({
                "CreateSession": root.session_request()
                    .with_alias("RestartFallback")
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
        let session_id = session.id().to_string();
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
        .expect("removing never-signed-in trial must open an Undo window");
        assert!(matches!(
            removed,
            LocalDaemonResponse::ProviderAccountProfileRemoved {
                pending_removal: Some(_),
                ..
            }
        ));
        router.runtime_state().shutdown_cleanup().await.unwrap();
        (session_id, agent_id, profile.profile_id, folder)
    };

    // Simulate kernel downtime past the Undo deadline before rebooting.
    let registry_path = config.account_profile_registry_path();
    let mut raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&registry_path).unwrap()).unwrap();
    for entry in raw["pending_account_removals"].as_array_mut().unwrap() {
        if let Some(undo) = entry
            .get_mut("undo")
            .and_then(serde_json::Value::as_object_mut)
        {
            undo.insert("finalize_at_ms".to_string(), serde_json::json!(1_u64));
        }
    }
    std::fs::write(&registry_path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    // Real DaemonApp::bootstrap + router composition after expiry must finish local deletion
    // AND reconcile the bound idle agent onto default.
    let expected_notice = {
        let router = CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(
                crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
            )),
            4,
        );
        assert!(
            !folder.exists(),
            "local managed folder must be deleted on bootstrap after Undo expiry"
        );
        let state = request(
            &router,
            serde_json::json!({ "GetSessionState": { "session_id": session_id } }),
        )
        .await
        .expect("session state after restart should load");
        let LocalDaemonResponse::SessionState { session, .. } = state else {
            panic!("expected SessionState");
        };
        let agent = session
            .agents()
            .iter()
            .find(|entry| entry.id() == agent_id)
            .expect("restored agent should exist");
        assert_eq!(
            agent.provider_account_profile(),
            "default",
            "restarting after Undo expiry must move the bound idle agent off {profile_id} onto default"
        );
        let expected_notice = format!(
            "Account \"broken-trial-restart\" could not sign in and was removed. {} now uses the default Codex account.",
            agent.alias().unwrap_or(agent.id())
        );
        let notices = router
            .runtime_state()
            .agent_notices_for_test(&session_id, &agent_id);
        assert!(
            notices.contains(&expected_notice),
            "expected fallback notice {expected_notice:?}, got {notices:?}"
        );
        router.runtime_state().shutdown_cleanup().await.unwrap();
        expected_notice
    };

    // A subsequent restart must not duplicate the fallback notice.
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let notices = router
        .runtime_state()
        .agent_notices_for_test(&session_id, &agent_id);
    assert_eq!(
        notices
            .iter()
            .filter(|entry| entry.as_str() == expected_notice.as_str())
            .count(),
        1,
        "acknowledged fallback cleanup must not duplicate notices across restarts: {notices:?}"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn undo_remove_keeps_account_names_unique_across_rename_and_create() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("undo-remove-unique-names");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        4,
    );
    let work = router
        .provider_account_profiles
        .create_managed("local", "codex", "Work")
        .unwrap();
    let personal = router
        .provider_account_profiles
        .create_managed("local", "codex", "Personal")
        .unwrap();

    let removed = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": work.profile_id,
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(pending),
        ..
    } = removed
    else {
        panic!("expected pending removal");
    };

    // During the Undo window, another account cannot take the removed account's name.
    let rename_err = request(
        &router,
        serde_json::json!({
            "RenameProviderAccountProfile": {
                "provider": "codex",
                "account_profile": personal.profile_id,
                "label": "Work",
            }
        }),
    )
    .await
    .expect_err("renaming another account to a pending-removal label must be refused");
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&rename_err).code,
        "provider_account_name_taken",
        "unexpected rename error: {rename_err}"
    );
    let rename_ci_err = request(
        &router,
        serde_json::json!({
            "RenameProviderAccountProfile": {
                "provider": "codex",
                "account_profile": personal.profile_id,
                "label": "work",
            }
        }),
    )
    .await
    .expect_err("case-insensitive rename to a pending-removal label must be refused");
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&rename_ci_err).code,
        "provider_account_name_taken",
        "unexpected case-insensitive rename error: {rename_ci_err}"
    );
    let create_err = request(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "codex",
                "label": "Work",
            }
        }),
    )
    .await
    .expect_err("creating a new account with a pending-removal label must be refused");
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&create_err).code,
        "provider_account_name_taken",
        "unexpected create error: {create_err}"
    );

    // Undo restores Work cleanly with unique name resolution.
    let undone = request(
        &router,
        serde_json::json!({
            "UndoRemoveProviderAccountProfile": {
                "removal_id": pending.removal_id,
            }
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        undone,
        LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
            already_undone: false,
            ..
        }
    ));
    let resolved = request(
        &router,
        serde_json::json!({
            "GetProviderAccountProfile": {
                "provider": "codex",
                "account_profile": "Work",
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfile { profile } = resolved else {
        panic!("expected ProviderAccountProfile");
    };
    assert_eq!(profile.profile_id, work.profile_id);
    assert_eq!(profile.label, "Work");

    // Once a removal expires and finalizes, the name is free to reuse.
    let removed_again = request(
        &router,
        serde_json::json!({
            "RemoveProviderAccountProfile": {
                "provider": "codex",
                "account_profile": work.profile_id,
            }
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::ProviderAccountProfileRemoved {
        pending_removal: Some(second_pending),
        ..
    } = removed_again
    else {
        panic!("expected second pending removal");
    };
    crate::runtime::provider_account_control::finalize_due_provider_account_removals_at(
        &router.runtime_state(),
        second_pending.finalize_at_ms,
    )
    .await
    .unwrap();
    let renamed = request(
        &router,
        serde_json::json!({
            "RenameProviderAccountProfile": {
                "provider": "codex",
                "account_profile": personal.profile_id,
                "label": "Work",
            }
        }),
    )
    .await
    .expect("after removal finalizes, another account may take the freed name");
    let LocalDaemonResponse::ProviderAccountProfile { profile: renamed } = renamed else {
        panic!("expected ProviderAccountProfile");
    };
    assert_eq!(renamed.profile_id, personal.profile_id);
    assert_eq!(renamed.label, "Work");
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row2952_crash_between_first_save_and_runtime_apply_replays_on_bootstrap() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row2952-crash-between-saves");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));

    let (session_id, agent_id, profile_id, folder) = {
        let router = CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(
                crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
            )),
            4,
        );
        let profile = router
            .provider_account_profiles
            .create_managed("local", "codex", "crash-between-saves")
            .unwrap();
        let folder = config
            .account_profile_registry_path()
            .parent()
            .unwrap()
            .join("provider-accounts/local/codex")
            .join(&profile.profile_id);
        assert!(folder.is_dir());

        let created_session = request(
            &router,
            serde_json::json!({
                "CreateSession": root.session_request()
                    .with_alias("CrashBetweenSaves")
                    .with_agent_defaults(
                        crate::session::SessionAgentDefaults::new("codex")
                            .with_account_profile(&profile.profile_id)
                    )
            }),
        )
        .await
        .expect("session bound to account should be created");
        let LocalDaemonResponse::SessionCreated { session, .. } = created_session else {
            panic!("expected SessionCreated");
        };
        let session_id = session.id().to_string();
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
        .expect("removing account must open Undo window");
        let LocalDaemonResponse::ProviderAccountProfileRemoved {
            pending_removal: Some(pending),
            ..
        } = removed
        else {
            panic!("expected pending removal");
        };

        // Execute ONLY the first save (local deletion + persist runtime_cleanup), then
        // simulate a hard stop / task abort BEFORE apply_completed_provider_account_removals runs.
        let (completed, err) = router
            .runtime_state()
            .provider_account_profile_registry()
            .finish_due_account_removals_at(&config, pending.finalize_at_ms)
            .unwrap();
        assert!(err.is_none());
        assert_eq!(completed.len(), 1);
        assert!(!folder.exists(), "first save deleted the local folder");

        // Verify the agent is still bound to the removed account and runtime_cleanup is on disk.
        let state_before = request(
            &router,
            serde_json::json!({ "GetSessionState": { "session_id": session_id } }),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::SessionState { session, .. } = state_before else {
            panic!("expected SessionState");
        };
        assert_eq!(
            session.agents()[0].provider_account_profile(),
            profile.profile_id
        );
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(config.account_profile_registry_path()).unwrap(),
        )
        .unwrap();
        let pending_arr = raw["pending_account_removals"].as_array().unwrap();
        assert_eq!(pending_arr.len(), 1);
        assert_eq!(
            pending_arr[0]["local_cleanup_done"],
            serde_json::json!(true)
        );
        assert!(pending_arr[0]["runtime_cleanup"].is_object());

        router.runtime_state().shutdown_cleanup().await.unwrap();
        (session_id, agent_id, profile.profile_id, folder)
    };

    // Real DaemonApp::bootstrap + router composition after the crash must replay
    // apply_completed_provider_account_removals and then clear pending_account_removals.
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(
            crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
        )),
        4,
    );
    assert!(!folder.exists());
    let state_after = request(
        &router,
        serde_json::json!({ "GetSessionState": { "session_id": session_id } }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::SessionState { session, .. } = state_after else {
        panic!("expected SessionState");
    };
    let agent = session
        .agents()
        .iter()
        .find(|entry| entry.id() == agent_id)
        .expect("restored agent should exist");
    assert_eq!(
        agent.provider_account_profile(),
        "default",
        "bootstrap replay must move the bound agent off {profile_id} onto default after a crash between saves"
    );
    let raw_after: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(config.account_profile_registry_path()).unwrap(),
    )
    .unwrap();
    assert!(
        raw_after
            .get("pending_account_removals")
            .and_then(serde_json::Value::as_array)
            .is_none_or(Vec::is_empty),
        "second save after replay must clear pending_account_removals, got {raw_after}"
    );
    router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row2952_background_finalizer_loop_wakes_and_finalizes_staged_removal() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("row2952-real-loop-wakeup");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let router = CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(
            crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await,
        )),
        4,
    );

    // Start the REAL background finalizer loop while there are 0 pending removals so it
    // parks on notified.await.
    let finalizer_task = tokio::spawn(
        crate::runtime::provider_account_control::run_provider_account_removal_finalizer(
            router.runtime_state().clone(),
        ),
    );
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    let profile = router
        .provider_account_profiles
        .create_managed("local", "codex", "loop-wake-trial")
        .unwrap();
    let folder = config
        .account_profile_registry_path()
        .parent()
        .unwrap()
        .join("provider-accounts/local/codex")
        .join(&profile.profile_id);
    assert!(folder.is_dir());

    // Stage an undoable removal with an already-elapsed deadline via the real registry API
    // so begin_undoable_local_removal's notify_waiters() wakes the parked background loop.
    let runtime = router.runtime_state();
    let registry = runtime.provider_account_profile_registry();
    let removal = registry
        .prepare_local_removal(&config, "local", "codex", &profile.profile_id)
        .unwrap();
    let now_ms = crate::session::unix_epoch_ms();
    let past_ms = now_ms.saturating_sub(20_000);
    registry
        .begin_undoable_local_removal(&config, &removal, past_ms, || Ok((Vec::new(), Vec::new())))
        .unwrap();

    // The real background loop must wake from notified.await and finalize without any manual call.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(config.account_profile_registry_path()).unwrap(),
        )
        .unwrap();
        let empty = raw
            .get("pending_account_removals")
            .and_then(serde_json::Value::as_array)
            .is_none_or(Vec::is_empty);
        if empty && !folder.exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "real run_provider_account_removal_finalizer loop did not wake and finalize removal: folder_exists={} raw={raw}",
            folder.exists()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    finalizer_task.abort();
    let _ = finalizer_task.await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
}
