//! MP-08/MP-10/MP-11: execution account namespace regressions.
use super::*;

// MP-08/MP-10/MP-11: a cold leased launch must admit its first prompt and
// advance the startup queue using the same account as launch preparation.
#[tokio::test]
async fn leased_account_authority_preserves_prompt_admission_and_queue() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("leased-account-admission");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    let mut config = crate::config::DaemonConfig::load_from_env().unwrap();
    config.accept_remote_leases = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "cloud-owner".into(),
        ..Default::default()
    });
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let registry = app.provider_account_profile_registry();
    let profile = registry
        .create_managed("cloud-owner", "codex", "selected")
        .unwrap();
    registry
        .update_observation(
            "cloud-owner",
            "codex",
            &profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let leased = {
        let mut leases = crate::app::RemoteLeaseRuntime::new(&mut app);
        let lease = leases
            .create_execution_lease("home", "session", "agent", false, "cloud-owner")
            .unwrap();
        leases
            .create_leased_agent_from_base_directory(
                root.path(),
                &lease.id,
                "codex",
                &profile.profile_id,
                Some("model".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap()
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let request = runtime
        .prepare_provider_launch_request_with_vault(
            crate::provider::LaunchProviderRequest::new(
                &leased.backing_session_id,
                "codex",
                "codex",
                &profile.profile_id,
                "model",
            )
            .with_agent_id(&leased.backing_agent_id)
            .with_structured_endpoint("ws://127.0.0.1:9"),
            "MP-08/MP-10/MP-11 admission regression",
        )
        .await
        .unwrap();
    // This supplementary test supplies no server and starts no provider process.
    let run = runtime.owned.start_provider_launch(request).unwrap().run;
    runtime
        .owned
        .provider_run_projection
        .mark_leased_provider_run(run.id());
    let admitted = crate::app::KernelAgentService::new(&mut *app.lock().await)
        .submit_prompt_holding_dispatch(
            &leased.backing_session_id,
            &leased.backing_attachment_id,
            Some(&leased.backing_agent_id),
            "MP-08/MP-10/MP-11 actual cold-start admission guard",
            "",
            crate::session::PromptOrigin::Chariox,
            vec![],
            Default::default(),
            None,
        );
    let _ = admitted.expect("leased prompt admission must keep the account");
    let agent = runtime
        .owned
        .agent_store
        .get_agent(&leased.backing_agent_id)
        .unwrap();
    assert!(
        runtime.owned.provider_account_allows_queued_prompt_advance(
            &leased.backing_session_id,
            &agent,
            "MP-08/MP-10/MP-11 startup queue"
        ),
        "leased startup queue must keep the execution account"
    );
    let mut wrong_owner = agent.clone();
    wrong_owner.set_owner_user_id("collaborator");
    assert!(
        !runtime.owned.provider_account_allows_queued_prompt_advance(
            &leased.backing_session_id,
            &wrong_owner,
            "MP-11 mismatched lease identity"
        )
    );
    let mut ordinary_profiles = std::collections::BTreeMap::new();
    for owner in ["local", "collaborator"] {
        let profile = registry.create_managed(owner, "codex", "selected").unwrap();
        registry
            .update_observation(
                owner,
                "codex",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        ordinary_profiles.insert(owner, profile.profile_id);
    }
    let mut unavailable = agent.clone();
    unavailable.set_account_profile(Some(ordinary_profiles["local"].clone()));
    assert!(
        !runtime.owned.provider_account_allows_queued_prompt_advance(
            &leased.backing_session_id,
            &unavailable,
            "MP-11 no home account fallback"
        )
    );
    for (owner, expected) in [("cloud-owner", "local"), ("collaborator", "collaborator")] {
        let (session, ordinary) = crate::app::KernelSessionService::new(&mut *app.lock().await)
            .create_session(root.session_request().with_owner_user_id(owner))
            .unwrap();
        let ordinary = runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_with_account_profile(
                ordinary.id(),
                "codex",
                Some("model".into()),
                None,
                Some(ordinary_profiles[expected].clone()),
                Default::default(),
            )
            .unwrap();
        assert!(runtime.owned.provider_account_allows_queued_prompt_advance(
            session.id(),
            &ordinary,
            "MP-08/MP-10/MP-11 ordinary admission control"
        ));
        if owner == "collaborator" {
            let mut isolated = ordinary.clone();
            isolated.set_account_profile(Some(ordinary_profiles["local"].clone()));
            assert!(
                !runtime.owned.provider_account_allows_queued_prompt_advance(
                    session.id(),
                    &isolated,
                    "MP-11 collaborator account isolation"
                )
            );
        }
    }
}

// MP-08/MP-10/MP-11: same-owner workers must use the validated lease
// namespace even when the home account alias exists on this machine.
#[tokio::test]
async fn leased_account_authority_survives_launch_reload_and_worker_recovery() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("leased-account-authority");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    let mut config = crate::config::DaemonConfig::load_from_env().unwrap();
    config.accept_remote_leases = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "cloud-owner".into(),
        ..Default::default()
    });
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::KernelInit;
    let vault = std::path::PathBuf::from(&config.user_config.credential_vault.path);
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "synthetic-lease-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    for provider in ["codex", "claude"] {
        for _recovery_round in 0..2 {
            let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
            let registry = app.provider_account_profile_registry();
            // Same alias in all three namespaces makes accidental fallback observable.
            let mut profiles = std::collections::BTreeMap::new();
            for owner in ["local", "cloud-owner", "collaborator"] {
                let profile = registry
                    .list(owner, Some(provider))
                    .unwrap()
                    .into_iter()
                    .find(|profile| profile.label == "selected")
                    .unwrap_or_else(|| {
                        registry
                            .create_managed(owner, provider, "selected")
                            .unwrap()
                    });
                if provider == "claude" {
                    crate::provider::store_provider_account_credential(
                        &config,
                        owner,
                        provider,
                        &profile.profile_id,
                        &format!("synthetic-{owner}"),
                        true,
                    )
                    .unwrap();
                }
                // This namespace fixture is already authenticated. Do not send
                // its synthetic token to an installed official provider CLI.
                crate::test_support::authenticate_provider_account(
                    &registry,
                    owner,
                    provider,
                    &profile.profile_id,
                )
                .unwrap();
                profiles.insert(owner, profile.profile_id);
            }
            let leased = {
                let mut leases = crate::app::RemoteLeaseRuntime::new(&mut app);
                let lease = leases
                    .create_execution_lease(
                        "home-kernel",
                        "home-session",
                        "home-agent",
                        false,
                        "cloud-owner",
                    )
                    .unwrap();
                leases
                    .create_leased_agent_from_base_directory(
                        root.path(),
                        &lease.id,
                        provider,
                        &profiles["cloud-owner"],
                        Some("model".into()),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap()
            };
            let request = crate::provider::LaunchProviderRequest::new(
                &leased.backing_session_id,
                provider,
                provider,
                &profiles["cloud-owner"],
                "model",
            )
            .with_agent_id(&leased.backing_agent_id);
            let app = Arc::new(Mutex::new(app));
            let runtime = owned_runtime_state(&app).await;
            let mut wire = serde_json::to_value(&request).unwrap();
            wire["provider_account_owner_user_id"] = serde_json::json!("local");
            let injected: crate::provider::LaunchProviderRequest =
                serde_json::from_value(wire).unwrap();
            assert!(
                injected.provider_account_owner_user_id.is_none(),
                "client requests must not select the execution namespace"
            );
            assert!(registry
                .get("cloud-owner", provider, &profiles["cloud-owner"])
                .is_ok());
            assert!(registry
                .get("local", provider, &profiles["cloud-owner"])
                .is_err());
            let prepared = runtime
                .prepare_provider_launch_request_with_vault(
                    request.clone(),
                    "MP-08/MP-10/MP-11 leased account regression",
                )
                .await
                .expect("leased launch must keep its account namespace");
            assert_eq!(
                prepared.provider_account_env,
                registry
                    .resolve_environment("cloud-owner", provider, &profiles["cloud-owner"])
                    .unwrap()
            );
            if provider == "claude" {
                assert!(prepared
                    .provider_credential_env
                    .iter()
                    .any(|(_, value)| value == "synthetic-cloud-owner"));
            }
            let mut run = crate::provider::RuntimeProviderRun::new(
                "leased-account-run",
                &prepared,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "namespace regression".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: vec![],
                    pty_env: Default::default(),
                    pty_env_remove: vec![],
                    working_directory: prepared.working_directory.clone(),
                    structured_endpoint: None,
                },
            );
            // Recovery resolves credentials for a live run, not a retired start.
            run.mark_running();
            let reload = super::super::super::provider_reload::policy_reload_launch_request(
                &run,
                &leased.backing_agent_id,
                Default::default(),
            );
            let reloaded = runtime
                .prepare_provider_launch_request_with_vault(
                    reload,
                    "MP-08/MP-10/MP-11 leased reload regression",
                )
                .await
                .unwrap();
            assert_eq!(reloaded.provider_account_env, prepared.provider_account_env);
            if provider == "claude" {
                let credentials = runtime
                    .resolve_provider_account_credentials_for_run_with_vault(
                        &run,
                        "MP-08/MP-10/MP-11 leased recovery regression",
                    )
                    .await
                    .unwrap();
                assert!(credentials
                    .iter()
                    .any(|(_, value)| value == "synthetic-cloud-owner"));
            }
            let home_only = registry
                .list("local", Some(provider))
                .unwrap()
                .into_iter()
                .find(|profile| profile.label == "home-only")
                .unwrap_or_else(|| {
                    registry
                        .create_managed("local", provider, "home-only")
                        .unwrap()
                });
            let unavailable = runtime
                .prepare_provider_launch_request_with_vault(
                    crate::provider::LaunchProviderRequest::new(
                        &leased.backing_session_id,
                        provider,
                        provider,
                        &home_only.profile_id,
                        "model",
                    )
                    .with_agent_id(&leased.backing_agent_id),
                    "MP-11 namespace fallback rejection",
                )
                .await;
            assert!(
                unavailable.is_err(),
                "lease must not fall back to the home namespace"
            );
            // Ordinary home Cloud aliases and collaborator isolation are controls.
            for (owner, expected) in [("cloud-owner", "local"), ("collaborator", "collaborator")] {
                let (session, agent) =
                    crate::app::KernelSessionService::new(&mut *app.lock().await)
                        .create_session(root.session_request().with_owner_user_id(owner))
                        .unwrap();
                let ordinary = runtime
                    .prepare_provider_launch_request_with_vault(
                        crate::provider::LaunchProviderRequest::new(
                            session.id(),
                            provider,
                            provider,
                            &profiles[expected],
                            "model",
                        )
                        .with_agent_id(agent.id()),
                        "MP-08/MP-10/MP-11 ordinary control",
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    ordinary.provider_account_env,
                    registry
                        .resolve_environment(expected, provider, &profiles[expected])
                        .unwrap()
                );
            }
            drop(runtime);
            drop(app);
            // Real restart discards ephemeral leases; product recovery re-creates
            // their backing binding and reuses the retained account registry.
            assert!(registry
                .get("cloud-owner", provider, &profiles["cloud-owner"])
                .is_ok());
        }
    }
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();
}

// MP-08/MP-10/MP-11: exact replicated IDs use the same account at every seam.
#[tokio::test]
async fn mp11_amfix_exact_profile_launch_matches_admission_and_home_alias() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("exact-account-launch");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    let mut config = crate::config::DaemonConfig::load_from_env().unwrap();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "cloud-owner".into(),
        ..Default::default()
    });
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let registry = app.provider_account_profile_registry();
    let profile = registry
        .create_managed("local", "opencode", "selected")
        .unwrap();
    registry
        .set_default("local", "opencode", &profile.profile_id)
        .unwrap();
    let materialization = crate::account_profile::ProviderAccountMaterialization {
        profile: crate::account_profile::ProviderAccountReplicaMetadata {
            provider_account_id: None,
            owner_user_id: "cloud-owner".into(),
            provider: "opencode".into(),
            profile_id: profile.profile_id.clone(),
            label: "selected".into(),
            origin: profile.origin,
            is_default: true,
        },
        files: vec![crate::account_profile::ProviderAccountMaterializationFile {
            relative_path: "data/opencode/auth.json".into(),
            contents_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                b"{}",
            ),
        }],
        generated_at_ms: crate::session::unix_epoch_ms(),
    };
    registry
        .materialize_replica("cloud-owner", &materialization)
        .unwrap();
    for owner in ["local", "cloud-owner"] {
        registry
            .update_observation(
                owner,
                "opencode",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let mut usage = crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
            &profile.profile_id,
            "opencode",
        );
        usage.observed_at_ms = Some(crate::session::unix_epoch_ms());
        registry
            .update_usage(owner, "opencode", &profile.profile_id, usage)
            .unwrap();
    }
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(root.session_request().with_owner_user_id("cloud-owner"))
        .unwrap();
    let agent = app
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "opencode",
            Some("model".into()),
            None,
            Some(profile.profile_id.clone()),
            Default::default(),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for (selection, expected) in [
        (profile.profile_id.as_str(), "cloud-owner"),
        ("default", "local"),
    ] {
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "opencode",
            "opencode",
            selection,
            "model",
        )
        .with_agent_id(agent.id());
        let prepared = runtime
            .prepare_provider_launch_request_with_vault(
                request.clone(),
                "MP-11 exact account launch",
            )
            .await
            .unwrap();
        assert_eq!(
            prepared.provider_account_env,
            registry
                .resolve_environment(expected, "opencode", &profile.profile_id)
                .unwrap(),
            "launch must match profile-aware admission"
        );
        let app_prepared = app
            .lock()
            .await
            .prepare_app_provider_launch_request(request, "MP-11 app launch control")
            .unwrap();
        assert_eq!(
            app_prepared.provider_account_env,
            prepared.provider_account_env
        );
    }
    assert_eq!(
        runtime
            .owned
            .provider_account_authority_owner_for_agent(&agent)
            .unwrap(),
        "cloud-owner"
    );
    assert_eq!(
        app.lock()
            .await
            .provider_account_authority_owner_for_agent(&agent)
            .unwrap(),
        "cloud-owner"
    );
}

#[tokio::test]
async fn leased_project_inputs_cases() {
    // A leased helper retains the source Project in its hidden session, so every process and
    // Environment tool uses that Project even in a newly created checkout.
    eprintln!("case: leased_agent_launch_takes_the_inputs_of_the_project_holding_its_folder");
    leased_project_inputs(false, false).await;
    // MP-08/MP-10/MP-11: create the linked checkout through the leased-agent entry point.
    eprintln!("case: leased_linked_worktree_launch_takes_project_inputs");
    leased_project_inputs(true, false).await;
    eprintln!("case: leased_linked_worktree_copies_listed_ignored_environment_files");
    leased_project_inputs(true, true).await;
}

async fn leased_project_inputs(linked_worktree: bool, check_files: bool) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("leased-project-inputs");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    let mut config = crate::config::DaemonConfig::load_from_env().unwrap();
    config.accept_remote_leases = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "cloud-owner".into(),
        ..Default::default()
    });
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let registry = app.provider_account_profile_registry();
    let profile = registry
        .create_managed("cloud-owner", "codex", "selected")
        .unwrap();
    registry
        .update_observation(
            "cloud-owner",
            "codex",
            &profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let folder = root.path().join("checkout");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    if linked_worktree {
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "Initial",
            ],
        ] {
            let output = crate::process_spawn::command("git")
                .args(args)
                .current_dir(&folder)
                .output()
                .unwrap();
            assert!(output.status.success(), "Git repository setup failed");
        }
        std::fs::write(folder.join(".gitignore"), ".env.local\n.unlisted\n").unwrap();
        std::fs::write(folder.join(".env.local"), "SYNTHETIC=listed-file\n").unwrap();
        std::fs::write(folder.join(".unlisted"), "not-listed\n").unwrap();
    }
    let (project_session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                folder.display().to_string(),
                folder.display().to_string(),
            )
            .with_owner_user_id("cloud-owner"),
        )
        .unwrap();
    let project_id = project_session.project_id().to_string();
    assert!(!project_id.is_empty());
    crate::project_environment::ProjectEnvironmentStore::new(
        &app.config().private_runtime_state_root(),
    )
    .save(
        &project_id,
        0,
        crate::project_environment::ProjectEnvironmentRecord {
            schema: crate::project_environment::PROJECT_ENVIRONMENT_SCHEMA,
            variables: "LEASED_LABEL=from-the-project".into(),
            files: vec![".env.local".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let leased = {
        let mut leases = crate::app::RemoteLeaseRuntime::new(&mut app);
        let lease = leases
            .create_execution_lease("home", "session", "agent", false, "cloud-owner")
            .unwrap();
        leases
            .create_leased_agent_from_base_directory(
                &folder,
                &lease.id,
                "codex",
                &profile.profile_id,
                Some("model".into()),
                None,
                None,
                None,
                None,
                None,
                linked_worktree.then(|| crate::agent::GitWorktreePlacement {
                    target_directory: Some(root.path().join("checkout-task").display().to_string()),
                    branch: Some("leased-task".into()),
                    from_ref: Some("HEAD".into()),
                }),
            )
            .unwrap()
    };
    let hidden = app
        .sessions
        .get_session(&leased.backing_session_id)
        .unwrap();
    assert!(hidden.is_hidden());
    assert_eq!(hidden.project_id(), project_id);
    let checkout = std::path::PathBuf::from(hidden.worktree_id());
    if linked_worktree {
        assert_ne!(checkout, folder);
        assert!(
            checkout.join(".git").is_file(),
            "a real linked Git worktree"
        );
    }
    if check_files {
        use std::os::unix::fs::PermissionsExt;
        assert!(
            checkout.join(".env.local").is_file(),
            "the leased worktree must receive the listed ignored file before launch"
        );
        assert_eq!(
            std::fs::read(checkout.join(".env.local")).unwrap(),
            b"SYNTHETIC=listed-file\n"
        );
        assert_eq!(
            std::fs::metadata(checkout.join(".env.local"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(
            !checkout.join(".unlisted").exists(),
            "unlisted files stay behind"
        );
        return;
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    assert_eq!(
        runtime.tool_project(&hidden, "cloud-owner").unwrap().id(),
        project_id
    );
    assert!(runtime.tool_project(&hidden, "someone-else").is_err());
    let request = runtime
        .prepare_provider_launch_request_with_vault(
            crate::provider::LaunchProviderRequest::new(
                &leased.backing_session_id,
                "codex",
                "codex",
                &profile.profile_id,
                "model",
            )
            .with_agent_id(&leased.backing_agent_id)
            .with_working_directory(checkout.clone()),
            "leased agent launch takes its Project's inputs",
        )
        .await
        .unwrap();
    assert!(request.project_environment_revision.is_some());
    assert!(request
        .provider_credential_env
        .iter()
        .any(|(name, value)| name == "LEASED_LABEL" && value == "from-the-project"));
    let shell = runtime
        .project_environment_for_shell(&leased.backing_session_id)
        .unwrap();
    assert!(shell
        .iter()
        .any(|(name, value)| name == "LEASED_LABEL" && value == "from-the-project"));
}
