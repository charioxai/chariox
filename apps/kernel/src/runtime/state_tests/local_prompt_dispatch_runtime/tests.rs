// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod brief_dispatch_review;
#[cfg(unix)]
mod ended_turn_steer;
mod inbox_recovery;
mod native_cancellation;
mod native_origin_handoff_review;
mod unknown_start_screen;
#[cfg(target_os = "linux")]
mod workflow_retirement;

use super::*;
use crate::agent::CreateAgentRequest;
use crate::app::{KernelAgentService, KernelSessionService};
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::config::DaemonConfig;
use crate::provider::LaunchProviderRequest;
use crate::session::{
    CreateSessionRequest, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
};
use std::sync::Arc;
use tokio::sync::Mutex;

fn claude_native_run_with_context(
    context_file: &std::path::Path,
) -> crate::provider::RuntimeProviderRun {
    let request = LaunchProviderRequest::new(
        "session-claude-native",
        "claude",
        "claude",
        "default",
        "haiku",
    );
    crate::provider::RuntimeProviderRun::new(
        "provider-run-claude-native",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "claude-native-test".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::from([(
                "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
                context_file.display().to_string(),
            )]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    )
}

#[test]
fn claude_native_dispatch_prefers_classified_terminal_failure() {
    let fixture_root = std::env::temp_dir().join(format!(
        "chariox-claude-native-dispatch-failure-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
    std::fs::write(
            fixture_root.join("permission-recent.txt"),
            "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons",
        )
        .expect("terminal failure fixture should write");
    let run = claude_native_run_with_context(&fixture_root.join("context.json"));

    let failure = claude_native_dispatch_terminal_failure(&run)
        .expect("terminal failure should be classified");

    assert_eq!(failure, "Claude cannot run in automatic approval mode as the root user. Run Chariox as a normal user, or update Chariox.");
    let _ = std::fs::remove_dir_all(fixture_root);
}

#[test]
fn claude_native_dispatch_ignores_interactive_permission_request() {
    let fixture_root = std::env::temp_dir().join(format!(
        "chariox-claude-native-dispatch-permission-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
    std::fs::write(
        fixture_root.join("permission-recent.txt"),
        "Claude wants permission to use Bash",
    )
    .expect("permission fixture should write");
    let run = claude_native_run_with_context(&fixture_root.join("context.json"));

    assert_eq!(claude_native_dispatch_terminal_failure(&run), None);
    let _ = std::fs::remove_dir_all(fixture_root);
}

#[test]
fn claude_native_dispatch_detects_compact_model_credit_dialog() {
    let fixture_root = std::env::temp_dir().join(format!(
        "chariox-claude-native-dispatch-credit-{}",
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
    std::fs::write(
        fixture_root.join("permission-recent.txt"),
        "Fable5nowusesusagecredits Youdon'thaveusagecreditsyet",
    )
    .expect("credit dialog fixture should write");
    let run = claude_native_run_with_context(&fixture_root.join("context.json"));

    let failure = claude_native_dispatch_terminal_failure(&run)
        .expect("compact model credit dialog should be classified");

    assert!(failure.contains("resource limit"), "{failure}");
    let _ = std::fs::remove_dir_all(fixture_root);
}

#[test]
fn claude_headless_dispatch_allows_slow_cold_start_acknowledgement() {
    assert!(CLAUDE_HEADLESS_PROMPT_ACK_TIMEOUT >= std::time::Duration::from_secs(30));
}

#[test]
fn an_unacknowledged_prompt_reads_plainly_for_the_person() {
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: "session-private".into(),
        provider_run_id: "provider-run-private".into(),
        agent_id: "agent-private".into(),
        prompt_id: "prompt-private".into(),
        target_active_prompt_id: None,
        source_attachment_id: "attachment-private".into(),
        prompt: "hello".into(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::default(),
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    let shown = crate::terminal::user_facing_dispatch_failure(&prompt_ack_timeout_error(
        &dispatch, false, None,
    ));
    for internal in [
        "provider-run-private",
        "prompt-private",
        "PTY",
        "provider `",
    ] {
        assert!(!shown.contains(internal), "{internal} in {shown:?}");
    }
}

pub(in crate::runtime::state) async fn owned_runtime_state(
    app: &Arc<Mutex<DaemonApp>>,
) -> KernelRuntimeState {
    let (
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    ) = {
        let app_locked = app.lock().await;
        (
            app_locked.config_projection_store(),
            app_locked.session_state_store(),
            app_locked.agents().clone(),
            app_locked.attachments().clone(),
            app_locked.providers().clone(),
            app_locked.provider_process_tracking_store(),
            app_locked.slices(),
            app_locked.session_state_projection_store(),
            app_locked.provider_run_projection_store(),
            app_locked.operational_history_store(),
            app_locked.durable_state_store(),
            app_locked.prompt_state_owner(),
            app_locked.active_turn_store(),
            app_locked.prompt_activity_store(),
            app_locked.prompt_workspace_claim_store(),
            app_locked.structured_output_record_store(),
            app_locked.terminal_stream_store(),
            app_locked.workflow_design_event_store(),
            app_locked.metaagent_event_store(),
            app_locked.workspace_coordinator(),
        )
    };
    KernelRuntimeState::new_with_owned_state(
        Arc::clone(app),
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    )
}

#[tokio::test]
async fn concurrent_workflow_provider_admission_creates_one_starting_run() {
    const INVOCATION_COUNT: usize = 32;

    let worktree =
        crate::test_support::TestWorktree::new("local-prompt-concurrent-workflow-provider");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let workflow_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("concurrent-workflow-provider"),
        )
        .expect("workflow agent should create");
    let session_id = session.id().to_string();
    let agent_id = workflow_agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let barrier = Arc::new(std::sync::Barrier::new(INVOCATION_COUNT));
    let mut handles = Vec::with_capacity(INVOCATION_COUNT);

    for index in 0..INVOCATION_COUNT {
        let owned = runtime.owned.clone();
        let barrier = Arc::clone(&barrier);
        let session_id = session_id.clone();
        let agent_id = agent_id.clone();
        handles.push(
            std::thread::Builder::new()
                .name(format!("workflow-provider-admission-{index}"))
                .spawn(move || {
                    barrier.wait();
                    owned
                        .workflow_ensure_provider_run(&session_id, &agent_id, false, None)
                        .map(|(provider_run_id, _)| provider_run_id)
                })
                .expect("workflow provider admission thread should spawn"),
        );
    }

    let run_ids = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
                .expect("concurrent workflow provider admission should succeed")
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(run_ids.len(), 1, "one workflow agent must own one run");
    let run_id = run_ids.iter().next().expect("run id should resolve");
    let run = runtime
        .owned
        .provider_store
        .get_run(run_id)
        .expect("admitted workflow provider should resolve");
    assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
    assert!(run.workflow_tools_enabled());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|candidate| {
                candidate.session_id() == session_id
                    && candidate.agent_instance_id() == Some(agent_id.as_str())
                    && candidate.state() != crate::provider::ProviderRunState::Ended
            })
            .count(),
        1
    );

    runtime.spawn_detached_workflow_provider_launch(run_id.clone());
    runtime.spawn_detached_workflow_provider_launch(run_id.clone());
    assert_eq!(
        runtime
            .detached_workflow_provider_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        vec![run_id.clone()],
        "duplicate detached launch must not acquire a second lifecycle claim"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if runtime
                .owned
                .provider_store
                .get_run(run_id)
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the single detached provider launch should finish");
    assert!(runtime
        .detached_workflow_provider_launches
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty());
    let tracking = runtime.owned.provider_process_tracking.snapshot();
    assert_eq!(tracking.run_processes.len(), 1);
    assert_eq!(tracking.processes.len(), 1);

    runtime
        .finish_provider_process_retirement(run_id)
        .await
        .expect("managed provider process should clean up");
}

#[tokio::test]
async fn workflow_launch_retains_vaulted_environment_until_detached_spawn() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    #[cfg(unix)]
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let root = std::env::temp_dir().join(format!(
        "chariox-workflow-provider-credentials-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("test root should exist");
    std::env::set_var("CHARIOX_HOME", &root);
    // This credential-delivery regression uses the mocked PTY spawn path.
    std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
    std::env::set_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN", "workflow-setup-token");

    let mut app = DaemonApp::bootstrap(
        DaemonConfig::for_tests().with_session_history_root(root.join("session-history")),
    )
    .expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            root.to_string_lossy(),
            root.to_string_lossy(),
        ))
        .expect("session should create");
    let profile = app
        .provider_account_profile_registry()
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "Workflow Claude",
        )
        .expect("managed Claude profile should create");
    let credential_id = crate::provider::provider_account_credential_id(
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
    );
    crate::credential::CharioxCredentialRegistry::user()
        .expect("credential registry should resolve")
        .upsert(crate::config::UserCredentialConfig {
            id: credential_id,
            description: None,
            source: crate::config::UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_CLAUDE_SETUP_TOKEN".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![crate::config::UserCredentialUse::Provider],
            injection: crate::config::UserCredentialInjectionConfig::Provider,
            metadata: None,
        })
        .expect("provider credential should register");
    let workflow_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "claude")
                .with_model("claude-sonnet")
                .with_account_profile(profile.profile_id),
        )
        .expect("workflow agent should create");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let (provider_run_id, retired_provider_run_id) = runtime
        .owned
        .workflow_ensure_provider_run(session.id(), workflow_agent.id(), false, None)
        .expect("workflow provider should start");
    assert!(retired_provider_run_id.is_none());
    let credential_probe = crate::provider::ProviderCredentialDeliveryProbe::install(
        &provider_run_id,
        &[("CLAUDE_CODE_OAUTH_TOKEN", "workflow-setup-token")],
    );
    let mut dispatches = WorkflowPromptDispatches::default();
    dispatches
        .starting_provider_runs
        .push(provider_run_id.clone());
    runtime.spawn_workflow_prompt_dispatches(dispatches);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if runtime
                .owned
                .provider_store
                .get_run(&provider_run_id)
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached workflow launch should finish");
    assert!(credential_probe.observed_exactly("pty_spawn"));
    assert!(credential_probe.observed_exactly("runtime_binding"));
    assert!(runtime
        .owned
        .take_pending_provider_launch_credentials(&provider_run_id)
        .is_empty());

    std::env::remove_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN");
    std::env::remove_var("CHARIOX_CLAUDE_BIN");
    std::env::remove_var("CHARIOX_HOME");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn retired_workflow_run_does_not_spawn_after_vault_unlock() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    #[cfg(unix)]
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let root = std::env::temp_dir().join(format!(
        "chariox-retired-workflow-vault-unlock-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("test root should exist");
    std::env::set_var("CHARIOX_HOME", &root);
    // This credential-delivery regression uses the mocked PTY spawn path.
    std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
    let vault_path = root.join("kernel/credentials.vault");
    let mut config =
        DaemonConfig::for_tests().with_session_history_root(root.join("session-history"));
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("kernel/operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());

    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            root.to_string_lossy(),
            root.to_string_lossy(),
        ))
        .expect("session should create");
    let profile = app
        .provider_account_profile_registry()
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "Retired workflow Claude",
        )
        .expect("managed Claude profile should create");
    let workflow_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "claude")
                .with_model("claude-sonnet")
                .with_account_profile(profile.profile_id.clone()),
        )
        .expect("workflow Claude agent should create");
    // The default Argon2id cost takes seconds in a debug build on a small CI
    // runner, and the unlock after the interaction runs it inside the launch.
    crate::secret::create_chariox_encrypted_vault_for_test(
        &vault_path,
        "correct horse battery staple",
    )
    .expect("vault should create");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "correct horse battery staple",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("vault should unlock");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
        "setup-token-secret",
        false,
    )
    .expect("provider credential should store");
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("vault should lock");
    crate::secret::clear_vault_secret_process_cache().expect("secret cache should clear");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let (provider_run_id, retired_provider_run_id) = runtime
        .owned
        .workflow_ensure_provider_run(session.id(), workflow_agent.id(), false, None)
        .expect("workflow provider should be admitted while vault is locked");
    assert!(retired_provider_run_id.is_none());
    let credential_probe = crate::provider::ProviderCredentialDeliveryProbe::install(
        &provider_run_id,
        &[("CLAUDE_CODE_OAUTH_TOKEN", "setup-token-secret")],
    );
    let mut dispatches = WorkflowPromptDispatches::default();
    dispatches
        .starting_provider_runs
        .push(provider_run_id.clone());
    runtime.spawn_workflow_prompt_dispatches(dispatches);

    let passphrase_interaction = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            if let Some(interaction) = runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should remain available")
                .active_interaction_for_agent(workflow_agent.id())
            {
                break interaction.clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("workflow vault unlock interaction should appear");
    let ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), &provider_run_id)
        .expect("pending workflow run should retire");
    runtime
        .owned
        .provider_run_projection
        .update(ended.into_run());
    runtime
        .resolve_terminal_runtime_interaction(
            session.id(),
            passphrase_interaction.id(),
            "unlock_kernel",
            Some("correct horse battery staple"),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("vault passphrase interaction should resolve");
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            if !runtime
                .detached_workflow_provider_launches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&provider_run_id)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retired workflow launch should settle after vault unlock");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .expect("retired run should remain represented")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    assert!(!credential_probe.observed_exactly("pty_spawn"));
    assert!(!credential_probe.observed_exactly("runtime_binding"));
    assert!(!runtime
        .owned
        .provider_process_tracking
        .snapshot()
        .run_processes
        .contains_key(&provider_run_id));

    let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    let _ = crate::secret::clear_vault_secret_process_cache();
    std::env::remove_var("CHARIOX_CLAUDE_BIN");
    std::env::remove_var("CHARIOX_HOME");
    let _ = std::fs::remove_dir_all(root);
}

// After a kernel restart a Claude agent has no provider run. The owner's first prompt
// then launches one with the Vaulted token: the kernel must ask for the Vault unlock
// and start the run, not refuse the prompt with `credential_vault_locked`.
#[tokio::test]
async fn first_prompt_after_restart_asks_for_the_vault_unlock_and_starts() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    #[cfg(unix)]
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let root = std::env::temp_dir().join(format!(
        "chariox-first-prompt-vault-unlock-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("test root should exist");
    std::env::set_var("CHARIOX_HOME", &root);
    std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
    let vault_path = root.join("kernel/credentials.vault");
    let mut config =
        DaemonConfig::for_tests().with_session_history_root(root.join("session-history"));
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(root.join("kernel/operational.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(root.join("artifacts.db").display().to_string());

    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            root.to_string_lossy(),
            root.to_string_lossy(),
        ))
        .expect("session should create");
    let profile = app
        .provider_account_profile_registry()
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "First prompt Claude",
        )
        .expect("managed Claude profile should create");
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "claude")
                .with_model("claude-sonnet-4-6")
                .with_account_profile(profile.profile_id.clone()),
        )
        .expect("Claude agent should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "first-prompt-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("test client should attach");
    // The default Argon2id cost takes seconds in a debug build on a small CI
    // runner, and the unlock after the interaction runs it inside the launch.
    crate::secret::create_chariox_encrypted_vault_for_test(
        &vault_path,
        "correct horse battery staple",
    )
    .expect("vault should create");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "correct horse battery staple",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("vault should unlock");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &profile.profile_id,
        "setup-token-secret",
        false,
    )
    .expect("provider credential should store");
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("vault should lock");
    crate::secret::clear_vault_secret_process_cache().expect("secret cache should clear");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let prompt = crate::session::PromptQueueItem::new(
        runtime.owned.session_store.reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "hello after the restart",
        crate::session::PromptStatus::Queued,
    );
    // The submit never waits for the person: the prompt waits in the queue on the card.
    let submission = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        }),
    )
    .await
    .expect("a submit never waits for the Vault unlock")
    .expect("the first prompt is accepted while the Vault is locked");
    assert!(matches!(
        submission.outcome,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));
    let card = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(interaction) = runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should remain available")
                .active_interaction_for_agent(agent.id())
            {
                break interaction.id().to_string();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the locked Vault must raise the unlock popup for the first prompt");
    runtime
        .resolve_terminal_runtime_interaction(
            session.id(),
            &card,
            "unlock_kernel",
            Some("correct horse battery staple"),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .expect("vault passphrase interaction should resolve");
    // The unlock closes the card and opens the Vault for the queue, which then launches the
    // provider with the Vaulted token (the start itself is proven by the live drill).
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_interactions()
            .is_empty()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the unlock closes the card");
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .unwrap()
            .unlocked
    );

    let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    let _ = crate::secret::clear_vault_secret_process_cache();
    std::env::remove_var("CHARIOX_CLAUDE_BIN");
    std::env::remove_var("CHARIOX_HOME");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn workflow_prompt_stays_bound_to_the_replacement_provider_run() {
    let worktree = crate::test_support::TestWorktree::new("local-prompt-provider-binding");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let workflow_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("workflow-provider-binding"),
        )
        .expect("workflow agent should create");
    let other_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub").with_alias("other-provider-binding"),
        )
        .expect("other agent should create");

    let old_running_run = app
        .providers()
        .launch_run_detached(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(workflow_agent.id()),
        )
        .expect("old target run should launch");
    app.update_provider_run_projection(old_running_run.clone());
    let other_running_run = app
        .providers()
        .launch_run_detached(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(other_agent.id()),
        )
        .expect("other agent run should own the session pointer");
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(other_running_run.id().to_string()))
        .expect("other agent run should become the session pointer");
    app.update_provider_run_projection(other_running_run);

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("provider-binding".to_string()))
        .expect("workflow should create");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), workflow_agent.id())
        .expect("workflow node should create");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should create");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("review exact head".to_string()),
        )
        .expect("workflow run should create");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "review exact head".to_string(),
            None,
            None,
        )
        .expect("workflow turn should prepare");

    let session_id = session.id().to_string();
    let agent_id = workflow_agent.id().to_string();
    let run_id = workflow_run.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let dispatches = runtime
        .owned
        .workflow_submit_prepared_prompt(
            crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "pending-workflow-provider-binding",
                    crate::scheduler::runtime::workflow_prompt_source_attachment_id(&run_id),
                    &agent_id,
                    "review exact head",
                    PromptStatus::Queued,
                )
                .with_workflow_context(&run_id, &node_run_id),
                force_queue: false,
                refresh_projection: true,
            },
            &run_id,
            &node_run_id,
        )
        .expect("workflow prompt should bind to its replacement run");

    assert!(dispatches.local.is_empty());
    assert_eq!(dispatches.starting_provider_runs.len(), 1);
    assert_ne!(dispatches.starting_provider_runs[0], old_running_run.id());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(old_running_run.id())
            .expect("old target run should remain represented")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let replacement = runtime
        .owned
        .provider_store
        .get_run(&dispatches.starting_provider_runs[0])
        .expect("replacement run should resolve");
    assert_eq!(replacement.agent_instance_id(), Some(agent_id.as_str()));
    assert_eq!(
        replacement.state(),
        crate::provider::ProviderRunState::Starting
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should resolve");
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(active.is_none());
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].workflow_run_id(), Some(run_id.as_str()));
}

#[tokio::test]
async fn failed_launch_settles_all_queued_workflow_nodes_and_advances_once() {
    let worktree = crate::test_support::TestWorktree::new("local-prompt-workflow-launch-failure");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let source = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-workflow-launch-failure",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("source attachment should attach");
    let workflow_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub").with_alias("workflow-launch-failure"),
        )
        .expect("workflow agent should create");
    let followup_agent = KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("workflow-launch-followup"),
        )
        .expect("followup agent should create");
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("launch-failure".to_string()))
        .expect("workflow should create");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), workflow_agent.id())
        .expect("workflow node should create");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should create");
    let first_workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("run first queued workflow node".to_string()),
        )
        .expect("first workflow run should create");
    let first_workflow_node_run_id = first_workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            first_workflow_run.id(),
            &first_workflow_node_run_id,
            format!("workflow-ack:{first_workflow_node_run_id}"),
            "run first queued workflow node".to_string(),
            None,
            None,
        )
        .expect("first workflow turn should prepare");
    let second_workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("run second queued workflow node".to_string()),
        )
        .expect("second workflow run should create");
    let second_workflow_node_run_id = second_workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            second_workflow_run.id(),
            &second_workflow_node_run_id,
            format!("workflow-ack:{second_workflow_node_run_id}"),
            "run second queued workflow node".to_string(),
            None,
            None,
        )
        .expect("second workflow turn should prepare");

    let followup_workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("launch-followup".to_string()))
        .expect("followup workflow should create");
    let followup_node = app
        .sessions_mut()
        .add_workflow_node(session.id(), followup_workflow.id(), followup_agent.id())
        .expect("followup node should create");
    let followup_endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            followup_workflow.id(),
            followup_node.id(),
            Some("entry".to_string()),
        )
        .expect("followup endpoint should create");
    let first_queued_followup = app
        .sessions_mut()
        .enqueue_workflow_prompt(
            session.id(),
            followup_workflow.id(),
            followup_endpoint.id(),
            Some("queued followup one".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("first followup should queue");
    let second_queued_followup = app
        .sessions_mut()
        .enqueue_workflow_prompt(
            session.id(),
            followup_workflow.id(),
            followup_endpoint.id(),
            Some("queued followup two".to_string()),
            None,
            crate::session::WorkflowQueuedPromptSource::Manual,
            None,
        )
        .expect("second followup should queue");

    let followup_provider_run = app
        .providers()
        .launch_run_detached(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(followup_agent.id()),
        )
        .expect("followup provider should be available without a background launch");
    app.update_provider_run_projection(followup_provider_run);
    let followup_active_prompt_id = app.sessions_mut().reserve_prompt_id();
    let PromptSubmissionOutcome::Started {
        prompt: followup_active_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            PromptQueueItem::new(
                followup_active_prompt_id,
                source.id(),
                followup_agent.id(),
                "keep followup agent busy",
                PromptStatus::Queued,
            ),
            false,
        )
        .expect("followup active prompt should submit")
    else {
        panic!("followup prompt should start");
    };

    let session_id = session.id().to_string();
    let first_workflow_run_id = first_workflow_run.id().to_string();
    let second_workflow_run_id = second_workflow_run.id().to_string();
    let workflow_agent_id = workflow_agent.id().to_string();
    let followup_agent_id = followup_agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let first_workflow_prompt = PromptQueueItem::new(
        "pending-workflow-launch-failure-first",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&first_workflow_run_id),
        &workflow_agent_id,
        "run first queued workflow node",
        PromptStatus::Queued,
    )
    .with_workflow_context(&first_workflow_run_id, &first_workflow_node_run_id);
    let dispatches = runtime
        .owned
        .workflow_submit_prepared_prompt(
            crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: first_workflow_prompt,
                force_queue: false,
                refresh_projection: true,
            },
            &first_workflow_run_id,
            &first_workflow_node_run_id,
        )
        .expect("first workflow prompt should queue while its provider starts");
    assert_eq!(dispatches.starting_provider_runs.len(), 1);
    let provider_run = runtime
        .owned
        .provider_store
        .get_run(&dispatches.starting_provider_runs[0])
        .expect("starting provider run should resolve");
    assert_eq!(
        provider_run.state(),
        crate::provider::ProviderRunState::Starting
    );

    let normal_submission = runtime
        .owned
        .submit_local_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending-normal-launch-failure",
                source.id(),
                &workflow_agent_id,
                "preserve normal queued prompt",
                PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: true,
        })
        .expect("normal prompt should submit locally")
        .expect("normal prompt should use the local provider");
    let PromptSubmissionOutcome::Queued {
        prompt: normal_prompt,
    } = normal_submission.outcome
    else {
        panic!("normal prompt should remain queued while the provider starts");
    };
    let second_workflow_prompt = PromptQueueItem::new(
        "pending-workflow-launch-failure-second",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&second_workflow_run_id),
        &workflow_agent_id,
        "run second queued workflow node",
        PromptStatus::Queued,
    )
    .with_workflow_context(&second_workflow_run_id, &second_workflow_node_run_id);
    let second_dispatches = runtime
        .owned
        .workflow_submit_prepared_prompt(
            crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: second_workflow_prompt,
                force_queue: false,
                refresh_projection: true,
            },
            &second_workflow_run_id,
            &second_workflow_node_run_id,
        )
        .expect("second workflow prompt should queue while its provider starts");
    assert_eq!(
        second_dispatches.starting_provider_runs,
        vec![provider_run.id().to_string()]
    );

    let queued_before_failure = runtime
        .owned
        .prompt_state_owner
        .state_parts(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should resolve before launch failure"),
            &workflow_agent_id,
        )
        .1;
    assert_eq!(queued_before_failure.len(), 3);
    let mut queued_workflow_run_ids = queued_before_failure
        .iter()
        .filter_map(|prompt| prompt.workflow_run_id())
        .collect::<Vec<_>>();
    queued_workflow_run_ids.sort_unstable();
    let mut expected_workflow_run_ids = vec![
        first_workflow_run_id.as_str(),
        second_workflow_run_id.as_str(),
    ];
    expected_workflow_run_ids.sort_unstable();
    assert_eq!(queued_workflow_run_ids, expected_workflow_run_ids);
    assert_eq!(
        queued_before_failure
            .iter()
            .filter(|prompt| prompt.id() == normal_prompt.id())
            .count(),
        1
    );

    runtime
        .fail_provider_launch(
            &crate::app::StartedProviderLaunch {
                run: provider_run,
                previous_active_run_id: None,
                older_launches: Vec::new(),
                focus_generation: 0,
                provider_credential_env: Default::default(),
            },
            &DaemonError::LocalTransport {
                operation: "initialize workflow provider runtime",
                message: "provider health check failed".to_string(),
            },
        )
        .await;

    let failed_session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("failed workflow session should resolve");
    for workflow_run_id in [&first_workflow_run_id, &second_workflow_run_id] {
        let failed_run = runtime
            .owned
            .durable_state_store
            .resolve_workflow_run(
                failed_session.host_daemon_id(),
                failed_session.id(),
                workflow_run_id,
            )
            .expect("failed workflow run lookup should succeed")
            .expect("failed workflow run should resolve from durable history");
        assert_eq!(
            failed_run.status(),
            crate::session::WorkflowRunStatus::Failed
        );
        assert_eq!(
            failed_run.node_runs()[0].status(),
            crate::session::WorkflowNodeRunStatus::Failed
        );
        assert!(failed_run
            .failure_events()
            .iter()
            .any(|event| { event.kind() == crate::session::WorkflowFailureKind::ProviderFailure }));
    }

    let (active_prompt, queued_after_failure) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&failed_session, &workflow_agent_id);
    assert!(active_prompt.is_none());
    assert_eq!(queued_after_failure.len(), 1);
    assert_eq!(queued_after_failure[0].id(), normal_prompt.id());
    assert!(queued_after_failure[0].workflow_run_id().is_none());

    let advanced_runs = failed_session
        .workflow_runs()
        .iter()
        .filter(|run| run.invocation_prompt() == Some("queued followup one"))
        .collect::<Vec<_>>();
    assert_eq!(
        advanced_runs.len(),
        1,
        "launch failure should advance exactly one queued workflow invocation"
    );
    assert_eq!(failed_session.workflow_queued_prompts().len(), 1);
    assert_eq!(
        failed_session.workflow_queued_prompts()[0].id(),
        second_queued_followup.id()
    );
    assert_ne!(
        failed_session.workflow_queued_prompts()[0].id(),
        first_queued_followup.id()
    );
    let (followup_active, followup_queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&failed_session, &followup_agent_id);
    assert_eq!(
        followup_active.as_ref().map(|prompt| prompt.id()),
        Some(followup_active_prompt.id())
    );
    assert_eq!(
        followup_queued
            .iter()
            .filter_map(|prompt| prompt.workflow_run_id())
            .collect::<Vec<_>>(),
        vec![advanced_runs[0].id()]
    );
}

pub(in crate::runtime::state) async fn runtime_with_active_prompt() -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    String,
) {
    runtime_with_active_prompt_and_history(None).await
}

async fn runtime_with_active_prompt_and_history(
    prior: Option<&str>,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    String,
) {
    runtime_with_active_prompt_and_prior_prompts(prior.as_slice()).await
}

async fn runtime_with_active_prompt_and_prior_prompts(
    prior: &[&str],
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    String,
) {
    runtime_with_active_prompt_and_config(DaemonConfig::for_tests(), prior).await
}

pub(in crate::runtime::state) async fn runtime_with_active_prompt_and_config(
    config: DaemonConfig,
    prior: &[&str],
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    String,
) {
    let worktree = crate::test_support::TestWorktree::new("local-prompt-active");
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-steering-dispatch",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let provider_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    app.update_provider_run_projection(provider_run.clone());
    let prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "active prompt",
        PromptStatus::Queued,
    );
    let history_timestamp_ms = crate::session::unix_epoch_ms();
    for (index, prior) in prior.iter().enumerate() {
        let prior_id = if index == 0 {
            "prior".into()
        } else {
            format!("prior-{index}")
        };
        let mut entry = crate::history::SessionHistoryEntry::user_prompt(
            session.id(),
            &prior_id,
            agent.id(),
            *prior,
        );
        // Fast fixture writes can share a clock tick. Their identity must
        // come from the history allocator, as it does for real transcripts.
        entry.timestamp_ms = history_timestamp_ms;
        app.operational_history_store()
            .append_transcript(
                &entry,
                crate::history::HistoryEventTurnContext {
                    prompt_id: Some(prior_id),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("active prompt should submit")
    else {
        panic!("prompt should start");
    };
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let active_prompt_id = prompt.id().to_string();
    let provider_run_id = provider_run.id().to_string();
    let app = Arc::new(Mutex::new(app));
    (
        worktree,
        owned_runtime_state(&app).await,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        provider_run_id,
    )
}

async fn runtime_with_admitted_prompt() -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    crate::app::KernelPromptDispatch,
) {
    runtime_with_admitted_prompt_in_git(false).await
}

async fn runtime_with_admitted_prompt_in_git(
    git_worktree: bool,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    crate::app::KernelPromptDispatch,
) {
    let worktree = crate::test_support::TestWorktree::new("local-prompt-admitted");
    if git_worktree {
        let status = crate::process_spawn::command("git")
            .args(["init", "--quiet"])
            .current_dir(worktree.path())
            .status()
            .expect("git should initialize the real test workspace");
        assert!(status.success());
    }
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let source = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-prompt-source",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("source attachment should attach");
    let observer = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-prompt-observer",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("observer attachment should attach");
    let provider_run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    app.update_provider_run_projection(provider_run.clone());
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let source_id = source.id().to_string();
    let observer_id = observer.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending-prompt-dispatch",
                &source_id,
                &agent_id,
                "active prompt",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt should be admitted");
    let dispatch = submission.dispatch.expect("prompt should require dispatch");
    (
        worktree,
        runtime,
        session_id,
        agent_id,
        observer_id,
        provider_run.id().to_string(),
        dispatch,
    )
}

async fn runtime_with_claude_headless_active_prompt() -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    crate::provider::RuntimeProviderRun,
    crate::app::KernelPromptDispatch,
) {
    runtime_with_claude_headless_cli(
        "#!/bin/sh\nprintf '❯ '\nwhile IFS= read -r line; do printf '❯ '; done\n",
        Some("claude-session-poisoned"),
    )
    .await
}

/// The same fixture with a chosen Claude CLI script and the provider session its first
/// delivery was made against (none on a fresh start).
async fn runtime_with_claude_headless_cli(
    cli_script: &str,
    delivery_provider_session_id: Option<&str>,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    crate::provider::RuntimeProviderRun,
    crate::app::KernelPromptDispatch,
) {
    assert!(
        crate::test_support::environment_test_isolated(),
        "Claude lifecycle fixtures require a private test environment"
    );
    let worktree = crate::test_support::TestWorktree::new("local-prompt-claude-headless");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = worktree.path().join("claude-fixture");
        std::fs::write(&executable, cli_script).expect("Claude lifecycle fixture should write");
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
            .expect("Claude lifecycle fixture should be executable");
        std::env::set_var("CHARIOX_CLAUDE_BIN", executable);
        let profile = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".claude");
        std::fs::create_dir_all(&profile).unwrap();
        // Synthetic refresh data satisfies launch preflight. The fixture
        // CLI never contacts a provider or reads real account credentials.
        std::fs::write(
            profile.join(".credentials.json"),
            br#"{"claudeAiOauth":{"refreshToken":"synthetic-lifecycle-fixture"}}"#,
        )
        .unwrap();
    }
    let mut app = crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
        .expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let source = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "attachment-claude-ack-failure",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("source attachment should attach");
    let resume_state =
        crate::provider::ProviderResumeState::from_claude_session_id("claude-session-poisoned");
    // Unattended Claude launches (the queued-prompt replacement) need a vault setup
    // token or, on Linux, a portable login in the account's config dir. Use an isolated
    // account with a fixture login instead of the host's default ~/.claude.
    let registry = app.provider_account_profile_registry();
    let claude_profile = registry
        .create_managed(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            "Headless ack fixture",
        )
        .expect("isolated Claude account should create");
    crate::test_support::authenticate_provider_account(
        &registry,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &claude_profile.profile_id,
    )
    .expect("isolated Claude account should authenticate");
    let claude_config_dir = std::path::PathBuf::from(
        registry
            .resolve_environment(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &claude_profile.profile_id,
            )
            .expect("Claude environment should resolve")["CLAUDE_CONFIG_DIR"]
            .clone(),
    );
    std::fs::write(
        claude_config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#,
    )
    .expect("portable Claude login fixture should write");
    let configured_agent = app
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "claude-headless",
            Some("claude-opus-5".to_string()),
            None,
            Some(claude_profile.profile_id.clone()),
            resume_state.clone(),
        )
        .expect("Claude resume state should be configured");
    app.durable_state_store()
        .append_event(
            "agent.runtime_profile_updated",
            Some(configured_agent.id().to_string()),
            serde_json::json!({
                "agent": &configured_agent,
                "reason": "test_claude_resume_seeded",
            }),
        )
        .expect("Claude resume state should persist");
    let provider_run = app
        .providers()
        .launch_run_detached(
            LaunchProviderRequest::new(
                session.id(),
                "claude",
                "claude-headless",
                &claude_profile.profile_id,
                "claude-opus-5",
            )
            .with_agent_id(agent.id())
            .with_resume_state(resume_state),
        )
        .expect("Claude headless run should launch");
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
        .expect("Claude headless run should become active");
    app.update_provider_run_projection(provider_run.clone());
    let process_key = format!("test-process-{}", provider_run.id());
    {
        let tracking_store = app.provider_process_tracking_store();
        let mut tracking = tracking_store.write();
        tracking
            .run_processes
            .insert(provider_run.id().to_string(), process_key.clone());
        tracking.processes.insert(
            process_key,
            crate::app::TrackedProviderProcess {
                process_id: "managed:claude:test-process".to_string(),
                pid: None,
                identity: None,
                endpoint_identity: None,
                endpoint_mode: provider_run.endpoint_mode(),
                process_label: provider_run.process_label().to_string(),
                started_at_ms: provider_run.started_at_ms(),
                owner_provider_run_ids: vec![provider_run.id().to_string()],
            },
        );
    }
    let prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        source.id(),
        agent.id(),
        "review exact head",
        PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start")
    else {
        panic!("prompt should be active");
    };
    let prompt_dispatch = dispatch(
        session.id(),
        agent.id(),
        source.id(),
        provider_run.id(),
        prompt.id(),
        prompt.prompt(),
        None,
        false,
    );
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(provider_run.id().to_string()),
        delivery_provider_session_id.map(str::to_string),
    )
    .expect("dispatch-time Claude resume identity should persist");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let source_id = source.id().to_string();
    let app = Arc::new(Mutex::new(app));
    (
        worktree,
        owned_runtime_state(&app).await,
        session_id,
        agent_id,
        source_id,
        provider_run,
        prompt_dispatch,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing dispatch operation signature and explicit context arguments"
)]
fn dispatch(
    session_id: &str,
    agent_id: &str,
    attachment_id: &str,
    provider_run_id: &str,
    prompt_id: &str,
    prompt: &str,
    target_active_prompt_id: Option<String>,
    steering: bool,
) -> crate::app::KernelPromptDispatch {
    crate::app::KernelPromptDispatch {
        session_id: session_id.to_string(),
        provider_run_id: provider_run_id.to_string(),
        agent_id: agent_id.to_string(),
        prompt_id: prompt_id.to_string(),
        target_active_prompt_id,
        source_attachment_id: attachment_id.to_string(),
        prompt: prompt.to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering,
    }
}

// MP-08 / MP-10 / MP-11: the output pump can settle a turn while native
// dispatch waits for the app lock. A stale writer must not invent a failure
// for that settled turn, or send its text to a replacement turn.
#[tokio::test]
async fn mp08_claude_native_dispatch_skips_settled_and_replaced_prompts() {
    crate::test_support::isolated_env_test!();
    for replace in [false, true] {
        let (_worktree, mut runtime, session_id, agent_id, source_id, run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let reached_native_attempt = Arc::new(tokio::sync::Notify::new());
        runtime.observe_app_lock_wait_for_test(reached_native_attempt.clone());
        let app = Arc::clone(&runtime.app);
        let held = app.lock().await;
        let writer = runtime.clone();
        let task = tokio::spawn(async move {
            writer
                .enqueue_prompt_dispatch_after_liveness_with_acceptance(&dispatch, &writer.owned)
                .await
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reached_native_attempt.notified(),
        )
        .await
        .expect("native attempt should wait for app ownership");
        if replace {
            runtime
                .owned
                .cancel_active_prompt_only(&session_id, &agent_id)
                .expect("a real user cancellation should settle the old turn");
        } else {
            runtime
                .owned
                .complete_local_prompt_without_advance(&session_id, &agent_id, Some(run.id()))
                .expect("the independent output pump should settle the first turn");
        }
        if replace {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "replacement-after-edit",
                        &source_id,
                        &agent_id,
                        "replacement task",
                        PromptStatus::Queued,
                    ),
                    false,
                )
                .expect("a replacement prompt should be admitted");
        }
        drop(held);
        assert_eq!(
            task.await
                .unwrap()
                .expect("settled prompt is a stale dispatch, not a provider failure"),
            PromptDispatchAcceptance::Dropped
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id);
        assert_eq!(
            active.as_ref().map(|prompt| prompt.id()),
            replace.then_some("replacement-after-edit")
        );
    }
}

#[tokio::test]
async fn mp08_native_dispatch_diagnostics_identify_fields_without_content() {
    crate::test_support::isolated_env_test!();
    let (_root, runtime, session_id, agent_id, _source, _run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .unwrap();
    let mut stale = dispatch.clone();
    stale.prompt = "private prompt text must not be logged".into();
    stale
        .attachments
        .push(crate::session::PromptAttachment::new(
            "private-file-url",
            "text/plain",
            Some("private-file-name".into()),
        ));
    let fields = prompt_dispatch_guard_diagnostics(&stale, Some(&active));
    assert_eq!(fields["text_changed"], true);
    assert_eq!(fields["attachments_changed"], true);
    assert_eq!(fields["prompt_id_changed"], false);
    assert_eq!(fields["ownership_changed"], false);
    assert_eq!(fields["content_revision_guard"], false);
    let output = fields.to_string();
    for private in [
        stale.prompt.as_str(),
        "private-file-url",
        "private-file-name",
    ] {
        assert!(!output.contains(private));
    }
    assert_eq!(
        prompt_dispatch_guard_diagnostics(&dispatch, None)["active_prompt_present"],
        false
    );
}

#[tokio::test]
async fn steering_dispatch_matches_target_active_prompt() {
    let (
        _worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        provider_run_id,
    ) = runtime_with_active_prompt().await;
    let steering_dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &provider_run_id,
        "queued-steering-prompt",
        "steer now",
        Some(active_prompt_id),
        true,
    );

    assert!(runtime
        .owned
        .prompt_dispatch_matches_active_prompt(&steering_dispatch)
        .expect("dispatch match should evaluate"));
}

#[tokio::test]
async fn cancellation_before_pty_write_drops_the_pending_dispatch() {
    let (_worktree, mut runtime, session_id, agent_id, attachment_id, prompt_id, run_id) =
        runtime_with_active_prompt().await;
    let dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &run_id,
        &prompt_id,
        "active prompt",
        None,
        false,
    );
    let writer_requested = Arc::new(tokio::sync::Notify::new());
    runtime.observe_app_lock_wait_for_test(Arc::clone(&writer_requested));
    let app = Arc::clone(&runtime.app);
    let app_guard = app.lock().await;
    let task_runtime = runtime.clone();
    let pending = tokio::spawn(async move {
        task_runtime
            .enqueue_prompt_dispatch_after_liveness_with_acceptance(&dispatch, &task_runtime.owned)
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        writer_requested.notified(),
    )
    .await
    .expect("dispatch should reach its PTY writer lookup");
    // Hold the writer lookup after admission so cancellation wins before
    // the blocking write rechecks ownership, without relying on scheduling.
    let cancellation = runtime
        .owned
        .cancel_local_prompt(&session_id, &agent_id, &attachment_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        cancellation.cancellation.prompt.status(),
        PromptStatus::Cancelling
    );
    drop(app_guard);
    let result = pending.await.unwrap();
    assert!(
        matches!(result, Ok(PromptDispatchAcceptance::Dropped)),
        "cancelled dispatch should be dropped: {result:?}"
    );
    let writer = runtime
        .with_app_side_effect(|app| app.provider_pty_input_writer_for_runtime(&run_id))
        .await
        .unwrap();
    writer.write_input(b"cancelled-dispatch-barrier\n").unwrap();
    // Audit input records admission intent. Wait for a later wire marker
    // instead so the PTY proves the cancelled prompt was never written.
    let mut output = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let chunks = runtime
                .with_app_side_effect(|app| app.pty_mut().drain_output(&run_id))
                .await
                .unwrap();
            output.extend(chunks.into_iter().flat_map(|chunk| chunk.bytes));
            if String::from_utf8_lossy(&output).contains("cancelled-dispatch-barrier") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the live PTY should acknowledge the barrier");
    assert!(!String::from_utf8_lossy(&output).contains("active prompt"));
    assert!(failed_requests(&runtime, &agent_id).is_empty());
}

#[tokio::test]
async fn local_dispatch_persists_delivered_phase_after_provider_write() {
    let (
        _worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        provider_run_id,
    ) = runtime_with_active_prompt().await;
    let prompt_dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &provider_run_id,
        &active_prompt_id,
        "active prompt",
        None,
        false,
    );

    runtime
        .enqueue_prompt_dispatch(&prompt_dispatch)
        .await
        .expect("prompt should reach the provider");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should load");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("active prompt should remain");

    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered)
    );
    assert_eq!(
        prompt.durable_delivery_provider_run_id(),
        Some(provider_run_id.as_str())
    );
}

#[tokio::test]
async fn dispatch_match_uses_prompt_owner_when_session_mirror_is_stale() {
    let (
        _worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        provider_run_id,
    ) = runtime_with_active_prompt().await;
    runtime
        .owned
        .session_store
        .mirror_agent_prompt_state(
            &session_id,
            &agent_id,
            None,
            std::collections::VecDeque::new(),
        )
        .expect("test drift should clear stale session prompt mirror");
    assert!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load")
            .active_prompt_for_agent(&agent_id)
            .is_none(),
        "session mirror should not expose the active prompt"
    );
    let steering_dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &provider_run_id,
        "queued-steering-prompt",
        "steer now",
        Some(active_prompt_id),
        true,
    );

    assert!(runtime
        .owned
        .prompt_dispatch_matches_active_prompt(&steering_dispatch)
        .expect("dispatch match should use prompt owner"));
}

#[tokio::test]
async fn stale_steering_dispatch_is_rejected() {
    let (_worktree, runtime, session_id, agent_id, attachment_id, _, provider_run_id) =
        runtime_with_active_prompt().await;
    let steering_dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &provider_run_id,
        "queued-steering-prompt",
        "steer now",
        Some("stale-active-prompt".to_string()),
        true,
    );

    let error = runtime
        .owned
        .ensure_prompt_dispatch_matches_active_prompt(&steering_dispatch)
        .expect_err("stale steering dispatch should fail");
    assert!(
            error.to_string().contains(
                "steer queued-steering-prompt was not sent: turn stale-active-prompt it steers is no longer running"
            ),
            "{error}"
        );
}

#[tokio::test]
async fn steering_dispatch_records_provider_input() {
    let (
        _worktree,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        provider_run_id,
    ) = runtime_with_active_prompt().await;
    let steering_text = "STEERING_DELIVERY_PROOF";
    let steering_dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        &provider_run_id,
        "queued-steering-prompt",
        steering_text,
        Some(active_prompt_id),
        true,
    );

    runtime
        .enqueue_prompt_dispatch(&steering_dispatch)
        .await
        .expect("steering dispatch should deliver");

    let input_records = runtime.owned.terminal_stream.input_records();
    assert!(
        input_records.iter().any(|record| {
            record.provider_run_id == provider_run_id
                && String::from_utf8_lossy(&record.bytes).contains(steering_text)
        }),
        "steering prompt should be recorded as provider input: {input_records:?}"
    );
}

#[tokio::test]
/// C-FALLBACK: a rebuilt handoff never holds the turn on its brief. The
/// turn goes out with the stored brief and the newest history while the
/// brief is folded in the background, and the fold is stored after.
async fn a_rebuilt_handoff_goes_out_while_its_brief_folds_in_the_background() {
    let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
        runtime_with_active_prompt_and_history(Some(&format!(
            "remember amber {}",
            "notes ".repeat(2_000)
        )))
        .await;
    let started = root.path().join("brief-started");
    let release = root.path().join("brief-release");
    let finished = root.path().join("brief-finished");
    let submitted = root.path().join("submitted");
    let brief = "## Goal\nRemember amber\n## Constraints & Preferences\nNone\n## Progress\nDone\n## Key Decisions\nNone\n## Next Steps\nRecall\n## Critical Context\namber";
    let answer = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":brief}]}}).to_string();
    let script = format!(
            "while IFS= read -r line; do u=$(printf '%s' \"$line\" | sed -n 's/.*\"uuid\":\"\\([^\"]*\\)\".*/\\1/p'); case \"$line\" in *'Update the handoff brief'*) touch '{}'; n=0; while [ ! -f '{}' ] && [ $n -lt 200 ]; do sleep .01; n=$((n+1)); done; printf '%s\\n' '{}'; touch '{}' ;; *) touch '{}' ;; esac; printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"user_message_uuids\":[\"'\"$u\"'\"]}}'; done",
            started.display(), release.display(), answer, finished.display(), submitted.display()
        );
    let executable = root.path().join("brief-cli-fixture");
    std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let request = LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "sonnet")
        .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "cancel-brief-run",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: Some(executable.display().to_string()),
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime
        .owned
        .provider_store
        .initialize_runtime(&run)
        .unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    let dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        run.id(),
        &prompt_id,
        "next request",
        None,
        false,
    );
    runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
    for _ in 0..200 {
        if started.exists() && submitted.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(started.exists(), "the brief is folded by the real utility");
    assert!(
        submitted.exists(),
        "the turn must reach the provider while its brief still folds"
    );
    assert!(!finished.exists(), "the fold is still held");
    std::fs::write(&release, "").unwrap();
    let mut stored = None;
    for _ in 0..200 {
        stored = runtime
            .owned
            .operational_history_store
            .load_agent_handoff_brief(&session_id, &agent_id)
            .unwrap();
        if stored.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, run.id())
        .unwrap();
    assert!(stored.is_some(), "the background fold is stored");
}

#[tokio::test]
async fn a_handoff_dispatch_reads_the_history_once_and_a_slow_read_still_yields_a_brief() {
    let mut config = DaemonConfig::for_tests();
    config.operational_history_read_delay_ms = 1_500;
    let prior = format!("remember amber {}", "notes ".repeat(2_000));
    let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
        runtime_with_active_prompt_and_config(config, &[prior.as_str()]).await;
    let _deadline = super::super::context_handoff::brief_refresh::ShortBriefDeadline::new(
        std::time::Duration::from_secs(1),
    );
    let briefed = root.path().join("brief-called");
    let submitted = root.path().join("submitted");
    let brief = "## Goal\nRemember amber\n## Constraints & Preferences\nNone\n## Progress\nDone\n## Key Decisions\nNone\n## Next Steps\nRecall\n## Critical Context\namber";
    let answer = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":brief}]}}).to_string();
    let script = format!(
            "while IFS= read -r line; do u=$(printf '%s' \"$line\" | sed -n 's/.*\"uuid\":\"\\([^\"]*\\)\".*/\\1/p'); case \"$line\" in *'Update the handoff brief'*) touch '{}'; printf '%s\\n' '{}' ;; *) touch '{}' ;; esac; printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"user_message_uuids\":[\"'\"$u\"'\"]}}'; done",
            briefed.display(), answer, submitted.display()
        );
    let executable = root.path().join("brief-cli-fixture");
    std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let request = LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "sonnet")
        .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "slow-history-brief-run",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: Some(executable.display().to_string()),
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime
        .owned
        .provider_store
        .initialize_runtime(&run)
        .unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    let dispatch = dispatch(
        &session_id,
        &agent_id,
        &attachment_id,
        run.id(),
        &prompt_id,
        "next request",
        None,
        false,
    );
    let history = runtime.owned.operational_history_store.clone();
    let loads_before = history.agent_history_loads();
    runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
    let mut stored = None;
    for _ in 0..600 {
        stored = history
            .load_agent_handoff_brief(&session_id, &agent_id)
            .unwrap();
        if submitted.exists() && stored.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let loads = history.agent_history_loads() - loads_before;
    runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, run.id())
        .unwrap();
    assert!(submitted.exists(), "the prompt must reach the provider");
    assert!(
        briefed.exists(),
        "a slow history read must not use up the brief deadline"
    );
    assert!(
        stored.is_some(),
        "the brief must be stored for the next dispatch"
    );
    assert_eq!(loads, 1, "the agent's history is read once per dispatch");
}

/// A Claude run whose fixture program is `script`, started as the kernel starts one.
fn start_fixture_claude_run(
    runtime: &KernelRuntimeState,
    root: &std::path::Path,
    session_id: &str,
    agent_id: &str,
    run_id: &str,
    script: &str,
    resume: Option<&str>,
) -> crate::provider::RuntimeProviderRun {
    let executable = root.join(format!("{run_id}-fixture"));
    std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut request =
        LaunchProviderRequest::new(session_id, "claude", "claude", "default", "sonnet")
            .with_agent_id(agent_id);
    if let Some(resume) = resume {
        let resume = crate::provider::ProviderResumeState::from_claude_session_id(resume);
        request = request.with_resume_state(resume.clone());
        runtime
            .owned
            .agent_store
            .write()
            .set_agent_provider_resume_state(agent_id, resume)
            .unwrap();
    }
    let mut run = crate::provider::RuntimeProviderRun::new(
        run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: Some(executable.display().to_string()),
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime
        .owned
        .provider_store
        .initialize_runtime(&run)
        .unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    run
}

fn wait_for_pid(path: &std::path::Path) -> u32 {
    for _ in 0..100 {
        if let Some(pid) = std::fs::read_to_string(path)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
        {
            return pid;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the fixture never wrote its pid");
}

fn is_zombie_or_running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok()
}

/// The provider process sweep notices a Claude process that ended while its
/// agent was idle: the run ends and the process is reaped, not left a zombie.
/// It ended before any turn, so it could not open the session it was started
/// to resume: the agent's next run starts a new one instead of looping.
#[tokio::test]
async fn the_process_sweep_ends_a_run_whose_claude_process_exited_while_idle() {
    let (root, runtime, session_id, agent_id, _attachment_id, _prompt_id, _) =
        runtime_with_active_prompt_and_history(Some("earlier work")).await;
    let pid_file = root.path().join("idle-exit.pid");
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "idle-exit-run",
        &format!("echo $$ > '{}'; exit 1", pid_file.display()),
        Some("session-the-cli-cannot-open"),
    );
    let pid = wait_for_pid(&pid_file);
    std::thread::sleep(std::time::Duration::from_millis(300));
    runtime
        .reap_idle_provider_processes(crate::session::unix_epoch_ms())
        .await
        .unwrap();
    let state = runtime
        .owned
        .provider_store
        .get_run(run.id())
        .unwrap()
        .state();
    assert_eq!(state, crate::provider::ProviderRunState::Ended);
    assert!(
        !is_zombie_or_running(pid),
        "the exited process must be reaped"
    );
    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(
        agent.provider_resume_state().provider_session_id("claude"),
        None,
        "the next run must not resume a session the CLI could not open"
    );
}

/// A `Parked` run (for example parked when another agent took focus in a multi-agent Room) whose
/// idle provider process exits must still be ended cleanly by prompt submission instead of leaving
/// the parked run attached and wedging prompt dispatch in a retry loop.
#[tokio::test]
async fn parked_run_whose_idle_process_exited_ends_cleanly_on_prompt_submission() {
    let root = crate::test_support::TestTempDir::new("parked-idle-exit-prompt");
    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_account_profile("acct-a")
                    .with_model("model-a"),
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "parked-idle-exit-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let pid_file = root.path().join("parked-idle-exit.pid");
    let exit_flag = root.path().join("allow-exit");
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "parked-idle-exit-run",
        &format!(
            "echo $$ > '{}'; while [ ! -f '{}' ]; do sleep 0.05; done; exit 1",
            pid_file.display(),
            exit_flag.display()
        ),
        None,
    );
    let pid = wait_for_pid(&pid_file);

    let parked = runtime
        .owned
        .provider_store
        .park_run_provider_only(&session_id, run.id())
        .expect("run should park");
    runtime
        .owned
        .provider_run_projection
        .update(parked.into_run());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Parked
    );

    std::fs::write(&exit_flag, "exit\n").unwrap();
    let mut exited_seen = false;
    for _ in 0..100 {
        if runtime
            .owned
            .provider_store
            .provider_child_exited_while_idle(run.id())
        {
            exited_seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        exited_seen,
        "provider_child_exited_while_idle must detect the exited parked child"
    );

    let prompt = crate::session::PromptQueueItem::new(
        "prompt-after-parked-idle-exit",
        &attachment_id,
        &agent_id,
        "hello after parked child exited",
        crate::session::PromptStatus::Queued,
    );
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt submission must end the dead Parked run and launch a fresh run");
    let dispatch = submission
        .dispatch
        .expect("prompt must dispatch locally on a fresh run");
    assert_ne!(
        dispatch.provider_run_id,
        run.id(),
        "prompt must launch a new run rather than reusing the dead Parked run"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "dead Parked run must transition to Ended"
    );
    assert!(
        !is_zombie_or_running(pid),
        "the exited parked process must be reaped"
    );
    let runs: Vec<String> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .map(|r| r.id().to_string())
        .collect();
    runtime.remove_terminated_provider_processes(runs).await;
}

/// How a prompt reaches an agent: each entry takes the same admission.
#[derive(Debug, Clone, Copy)]
enum PromptEntry {
    Person,
    AnotherAgent,
    Sudo,
}

/// The agent's turn ends and its Claude process is gone just after a submission saw the turn
/// running. The prompt is taken once, moves to one fresh run, and its turn ends like any other.
#[tokio::test]
async fn a_prompt_sent_as_the_turn_and_its_process_end_starts_once_on_a_fresh_run() {
    for entry in [
        PromptEntry::Person,
        PromptEntry::AnotherAgent,
        PromptEntry::Sudo,
    ] {
        prompt_sent_as_the_turn_and_its_process_end(entry).await;
    }
}

async fn prompt_sent_as_the_turn_and_its_process_end(entry: PromptEntry) {
    let root = crate::test_support::TestTempDir::new("turn-and-process-end");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "turn-and-process-end-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let pid_file = root.path().join("turn-and-process-end.pid");
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "ended-turn-run",
        &format!("echo $$ > '{}'; exit 0", pid_file.display()),
        None,
    );
    let active_prompt = || {
        runtime.owned.prompt_state_owner.active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap(),
            &agent_id,
        )
    };
    let PromptSubmissionOutcome::Started { prompt: first } = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap(),
            PromptQueueItem::new(
                "first-prompt",
                &attachment_id,
                &agent_id,
                "first",
                PromptStatus::Queued,
            ),
            false,
            true,
        )
        .unwrap()
    else {
        panic!("the first prompt starts");
    };
    wait_for_pid(&pid_file);
    for _ in 0..100 {
        if runtime
            .owned
            .provider_store
            .provider_child_exited_while_idle(run.id())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(runtime
        .owned
        .provider_store
        .provider_child_exited_while_idle(run.id()));
    assert_eq!(
        active_prompt().map(|prompt| prompt.id().to_string()),
        Some(first.id().to_string()),
        "the first turn is still noted as running"
    );

    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (owned, session_id, agent_id, run_id, ended) = (
            runtime.owned.clone(),
            session_id.clone(),
            agent_id.clone(),
            run.id().to_string(),
            ended.clone(),
        );
        super::super::local_prompt_submission_owned_state::AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&run_id))
                    .unwrap()
                    .expect("the first turn ends here");
                ended.store(true, std::sync::atomic::Ordering::SeqCst);
            }));
        });
    }
    let text = "SECOND_PROMPT_TEXT";
    let mut prompt = PromptQueueItem::new(
        "second-prompt",
        &attachment_id,
        &agent_id,
        text,
        PromptStatus::Queued,
    );
    if matches!(entry, PromptEntry::AnotherAgent) {
        prompt = prompt.with_prompt_author("helper");
    }
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt,
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = match entry {
        PromptEntry::Person => runtime.submit_prepared_prompt(prepared).await,
        PromptEntry::AnotherAgent => {
            runtime
                .submit_prepared_prompt_with_queue_policy(prepared, false)
                .await
        }
        // `/sudo` hands its authorized prompt to the owner itself.
        PromptEntry::Sudo => runtime
            .owned
            .submit_local_prepared_prompt_with_queue_policy(&prepared, false)
            .map(|submission| submission.expect("a sudo prompt is admitted")),
    };
    assert!(
        ended.load(std::sync::atomic::Ordering::SeqCst),
        "{entry:?}: the first turn ended inside the submission"
    );
    let submission = submitted.unwrap_or_else(|error| {
        panic!(
            "{entry:?}: the prompt was refused ({error}) and left as the agent's turn: {:?}",
            active_prompt().map(|prompt| (prompt.prompt().to_string(), prompt.status()))
        )
    });
    let PromptSubmissionOutcome::Started { prompt: second } = &submission.outcome else {
        panic!("{entry:?}: the prompt starts: {:?}", submission.outcome);
    };
    let dispatch = submission.dispatch.expect("the prompt is dispatched");
    assert_eq!(dispatch.prompt_id, second.id());
    runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();

    let fresh = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("the agent has a run again");
    assert_ne!(
        fresh.id(),
        run.id(),
        "{entry:?}: the prompt moved to a fresh run"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let delivered = runtime
        .owned
        .terminal_stream
        .input_records()
        .into_iter()
        .filter(|record| String::from_utf8_lossy(&record.bytes).contains(text))
        .map(|record| record.provider_run_id)
        .collect::<Vec<_>>();
    assert_eq!(
        delivered,
        [fresh.id().to_string()],
        "{entry:?}: delivered once"
    );
    assert_eq!(
        active_prompt().map(|prompt| prompt.id().to_string()),
        Some(second.id().to_string())
    );
    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(fresh.id()))
        .unwrap()
        .expect("the second turn ends");
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert!(
        active_prompt().is_none(),
        "{entry:?}: the agent is not left busy"
    );
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, &agent_id)
            .is_none(),
        "{entry:?}: no second copy waits"
    );
    let runs = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .map(|run| run.id().to_string())
        .collect();
    runtime.remove_terminated_provider_processes(runs).await;
}

/// An idle Claude CLI process that exceeds `provider_process_idle_ttl_ms`
/// parks cleanly via `park_run_provider_only` (even while a client is
/// attached), terminates the resident OS process, survives subsequent sweeps
/// without losing its session ID, and respawns with `--resume` on the next
/// prompt.
#[tokio::test]
async fn the_process_sweep_parks_idle_claude_cli_after_ttl_and_resumes_seamlessly_on_next_turn() {
    let root = crate::test_support::TestTempDir::new("claude-idle-park-resume");
    let mut config = DaemonConfig::for_tests();
    config.provider_process_idle_ttl_ms = 60_000;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "claude").with_model("sonnet"))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "kiosk-attached-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let pid_log = root.path().join("pids.log");
    let args_log = root.path().join("args.log");
    let script = format!(
        "echo $$ >> '{}'; printf '%s\\n' \"$*\" >> '{}'; exec cat >/dev/null",
        pid_log.display(),
        args_log.display()
    );
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "idle-park-run",
        &script,
        Some("claude-sess-park-resume"),
    );
    runtime
        .owned
        .session_store
        .set_active_provider_run(&session_id, Some(run.id().to_string()))
        .unwrap();
    let pid1 = wait_for_pid(&pid_log);
    assert!(is_zombie_or_running(pid1), "fixture child must be alive");

    // Before TTL elapses: the process must remain running.
    let before_ttl = runtime
        .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(30_000))
        .await
        .unwrap();
    assert_eq!(before_ttl.idle_runs_parked, 0);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Running
    );
    assert!(is_zombie_or_running(pid1));

    // After TTL elapses: idle Claude CLI parks cleanly and OS child exits.
    let after_ttl = runtime
        .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(60_001))
        .await
        .unwrap();
    assert_eq!(after_ttl.idle_runs_parked, 1);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Parked
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id(),
        None
    );
    for _ in 0..50 {
        if !is_zombie_or_running(pid1) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !is_zombie_or_running(pid1),
        "parked Claude CLI process {pid1} must be terminated and reaped"
    );

    // Subsequent sweep is idempotent and never falsely ends the parked run.
    let second_sweep = runtime
        .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(120_000))
        .await
        .unwrap();
    assert_eq!(second_sweep.idle_runs_parked, 0);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Parked
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .provider_session_id("claude"),
        Some("claude-sess-park-resume")
    );

    // Next prompt resumes the parked run seamlessly and spawns a fresh child
    // with `--resume claude-sess-park-resume`.
    let resumed = runtime
        .owned
        .resume_provider_run_for_session(&session_id, run.id())
        .unwrap();
    assert_eq!(resumed.state(), crate::provider::ProviderRunState::Running);
    let prompt = PromptQueueItem::new(
        "prompt-after-park",
        &attachment_id,
        &agent_id,
        "continue our conversation",
        PromptStatus::Queued,
    );
    let _ = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap(),
            prompt,
            false,
            true,
        )
        .unwrap();
    runtime
        .enqueue_prompt_dispatch(&dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            run.id(),
            "prompt-after-park",
            "continue our conversation",
            None,
            false,
        ))
        .await
        .unwrap();

    let mut pids = Vec::new();
    for _ in 0..100 {
        pids = std::fs::read_to_string(&pid_log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect();
        if pids.len() >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        pids.len() >= 2,
        "resumed prompt must spawn a fresh Claude process; pids={pids:?}"
    );
    let pid2 = pids[1];
    assert_ne!(pid2, pid1);
    let args = std::fs::read_to_string(&args_log).unwrap_or_default();
    let resumed_line = args.lines().nth(1).unwrap_or_default();
    assert!(
        resumed_line.contains("--resume claude-sess-park-resume"),
        "resumed Claude CLI must carry --resume session id, got: {resumed_line:?}"
    );

    // Clean up the resumed fixture child before TestTempDir drops.
    let _ = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, run.id());
    runtime.owned.provider_store.clear_runtime(run.id());
    for _ in 0..50 {
        if !is_zombie_or_running(pid2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A Claude CLI process whose session currently has an active prompt must
/// never be parked by the idle reaper, even if `now_ms` is past TTL.
#[tokio::test]
async fn the_process_sweep_does_not_park_claude_cli_while_prompt_is_active() {
    let (root, runtime, session_id, agent_id, _attachment_id, _prompt_id, _) =
        runtime_with_active_prompt_and_history(Some("active work")).await;
    let pid_file = root.path().join("active-no-park.pid");
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "active-no-park-run",
        &format!("echo $$ > '{}'; exec cat >/dev/null", pid_file.display()),
        Some("claude-sess-active"),
    );
    let pid = wait_for_pid(&pid_file);
    let summary = runtime
        .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(600_000))
        .await
        .unwrap();
    assert_eq!(summary.idle_runs_parked, 0);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Running
    );
    assert!(is_zombie_or_running(pid));

    let _ = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, run.id());
    runtime.owned.provider_store.clear_runtime(run.id());
    for _ in 0..50 {
        if !is_zombie_or_running(pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A prompt dispatched to a run whose Claude process died while idle moves
/// to a fresh run before any handoff is prepared, so the agent's history is
/// read once, for the run that takes the prompt.
#[tokio::test]
async fn a_dispatch_to_a_run_whose_idle_process_died_moves_to_a_fresh_run_once() {
    let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
        runtime_with_active_prompt_and_history(Some("earlier work")).await;
    let pid_file = root.path().join("dead-run.pid");
    let run = start_fixture_claude_run(
        &runtime,
        root.path(),
        &session_id,
        &agent_id,
        "dead-idle-run",
        &format!("echo $$ > '{}'; exit 0", pid_file.display()),
        None,
    );
    wait_for_pid(&pid_file);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let history = runtime.owned.operational_history_store.clone();
    let loads_before = history.agent_history_loads();
    runtime
        .enqueue_prompt_dispatch(&dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            run.id(),
            &prompt_id,
            "next request",
            None,
            false,
        ))
        .await
        .unwrap();
    let old = runtime.owned.provider_store.get_run(run.id()).unwrap();
    let current = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("the agent has a run again");
    assert_eq!(old.state(), crate::provider::ProviderRunState::Ended);
    assert_ne!(current.id(), run.id(), "the prompt moved to a fresh run");
    assert!(
        history.agent_history_loads() - loads_before <= 1,
        "the handoff is prepared once"
    );
}

#[tokio::test]
async fn local_prompt_admission_echo_does_not_wait_for_git_observation() {
    let (_worktree, runtime, session_id, _, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt_in_git(true).await;
    let echoes = runtime
        .owned
        .terminal_stream
        .drain_output_records(&session_id, &observer_id);
    assert!(
        echoes.iter().any(|record| {
            record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                && record.prompt_id.as_deref() == Some(dispatch.prompt_id.as_str())
                && record.sequence.is_some()
        }),
        "the durable prompt must be visible before provider dispatch"
    );
    assert!(runtime.owned.git_turn_snapshots.get(&provider_run_id, &dispatch.prompt_id).is_none(),
            "admission must not wait for repository observation; the dispatch owner captures it before provider input");
    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("provider dispatch should succeed");
    assert!(
        runtime
            .owned
            .git_turn_snapshots
            .get(&provider_run_id, &dispatch.prompt_id)
            .is_some(),
        "the dispatch owner must still capture the real repository before provider input"
    );
}

#[tokio::test]
async fn local_prompt_is_echoed_once_across_admission_and_dispatch() {
    let (_worktree, runtime, session_id, _, observer_id, _, dispatch) =
        runtime_with_admitted_prompt().await;
    let prompt_id = dispatch.prompt_id.clone();

    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("prompt should reach the provider");

    let prompt_echoes = runtime
        .owned
        .terminal_stream
        .drain_output_records(&session_id, &observer_id)
        .into_iter()
        .filter(|record| {
            record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                && record.prompt_id.as_deref() == Some(prompt_id.as_str())
        })
        .count();
    assert_eq!(
        prompt_echoes, 1,
        "one admitted prompt must have one prompt echo"
    );
}

#[tokio::test]
async fn local_prompt_admission_clears_prior_agent_error() {
    let (_worktree, runtime, session_id, agent_id, _, provider_run_id, first_dispatch) =
        runtime_with_admitted_prompt().await;
    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
        .expect("first prompt should settle");
    runtime
        .owned
        .agent_store
        .set_agent_state(&agent_id, crate::agent::AgentState::Error)
        .expect("error state should seed");

    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending-recovery-prompt",
                &first_dispatch.source_attachment_id,
                &agent_id,
                "recover after provider failure",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("recovery prompt should be admitted");

    assert!(matches!(
        submission.outcome,
        PromptSubmissionOutcome::Started { .. }
    ));
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .state(),
        crate::agent::AgentState::Error,
    );
}

#[tokio::test]
async fn amfix_r19_dispatch_failure_blocks_exact_durable_task_immediately() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .owner_user_id()
                .into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: dispatch.prompt_id.clone(),
            run: Some(provider_run_id.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    runtime
        .fail_prompt_dispatch(
            dispatch.clone(),
            DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.clone(),
                operation: "provider_catalog",
                message: "Resource temporarily unavailable (os error 11)".into(),
            },
        )
        .await
        .expect_err("failed dispatch must retain its error");
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap();
    let task = tasks
        .iter()
        .find(|t| t.task_id == dispatch.prompt_id)
        .unwrap();
    assert_eq!(
        task.state,
        ExecutionState::Blocked,
        "failed dispatch must not wait for the lost-executor sweep"
    );
    assert!(task.reason.contains("model list"));
    assert!(!task.reason.contains("provider_catalog"));
    assert!(!task.reason.contains("provider protocol"));
    assert!(task.reason.contains("Resume"));
    assert!(!task.reason.contains("Interrupted before it finished"));
    // The failed dispatch is status on the agent's row, with what unblocks it: no card.
    let row = runtime
        .owned
        .session_snapshot(&session_id)
        .unwrap()
        .agent_tasks()
        .iter()
        .find(|t| t.task_id == dispatch.prompt_id)
        .cloned()
        .expect("the row shows the failed dispatch");
    assert!(
        row.unblock.is_some(),
        "the failed dispatch names what unblocks it without the periodic sweep"
    );
    assert!(runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap()
        .active_interactions()
        .iter()
        .all(|i| !i.id().starts_with("work-blocked-")));
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap(),
            &agent_id
        )
        .is_none());
    let told: Vec<_> = runtime
        .owned
        .terminal_stream
        .drain_output_records(&session_id, &observer_id)
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8(record.bytes).unwrap())
        .collect();
    assert_eq!(
            told,
            ["The provider stopped responding, so Chariox stopped this reply. Send the request again."],
            "the person reads one sentence and no kernel dispatch diagnostics"
        );
    let revision = task.revision;
    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::ProviderProtocol {
                provider_run_id,
                operation: "session_prompt",
                message: "late duplicate".into(),
            },
        )
        .await
        .expect_err("duplicate failure still returns its error");
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap();
    assert_eq!(tasks[0].revision, revision);
    assert!(!tasks[0].reason.contains("late duplicate"));
}

#[tokio::test]
async fn a_later_owner_prompt_retires_the_blocked_task_of_a_failed_dispatch() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let (_worktree, runtime, session_id, agent_id, _, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .owner_user_id()
                .into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: dispatch.prompt_id.clone(),
            run: Some(provider_run_id.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let failed_prompt_id = dispatch.prompt_id.clone();
    let source_attachment_id = dispatch.source_attachment_id.clone();
    let unacknowledged = prompt_ack_timeout_error(&dispatch, false, None);
    runtime
        .fail_prompt_dispatch(dispatch, unacknowledged)
        .await
        .expect_err("failed dispatch must retain its error");
    // A blocked task is status the owner settles with `agent resume`, never a card.
    let blocked_task = |runtime: &KernelRuntimeState| {
        runtime
            .owned
            .blocked_task_for_command(&session_id, &agent_id)
            .unwrap()
            .is_some()
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !blocked_task(&runtime) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the failed dispatch leaves the task blocked for the owner to settle");

    let attachment = runtime
        .owned
        .attachment_store
        .get_attachment(&source_attachment_id)
        .unwrap();
    runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "next-owner-prompt",
                &source_attachment_id,
                &agent_id,
                "try again",
                PromptStatus::Queued,
            )
            .with_source_attachment(&attachment),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("the next prompt is accepted");

    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&session_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == failed_prompt_id)
        .unwrap();
    assert_eq!(
        task.state,
        ExecutionState::Cancelled,
        "the failed attempt is superseded by the owner's next turn"
    );
    assert!(
        !blocked_task(&runtime),
        "the stale blocked task must no longer wait for the owner"
    );
}

/// What a room agent's owner sees after the dispatch fails with `error`:
/// the provider-error transcript and the failure recorded on the settlement.
async fn owner_view_of_failed_dispatch(
    error: DaemonError,
) -> (String, Vec<String>, Option<serde_json::Value>) {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let mut config = runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    runtime.owned.config_projection.update(config);
    let adapter_key = runtime
        .owned
        .provider_store
        .get_run(&provider_run_id)
        .unwrap()
        .adapter_key()
        .to_string();
    let prompt_id = dispatch.prompt_id.clone();

    runtime
        .fail_prompt_dispatch(dispatch, error)
        .await
        .expect_err("dispatch failure should be returned");

    let transcript = runtime
        .owned
        .terminal_stream
        .drain_output_records(&session_id, &observer_id)
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .collect::<Vec<_>>();
    let visible_history = runtime
        .owned
        .operational_history_store
        .load_session_events(&session_id, Some(&agent_id))
        .unwrap()
        .into_iter()
        .filter(|event| !event.is_internal_dispatch_diagnostic())
        .filter_map(|event| event.content)
        .collect::<Vec<_>>();
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .unwrap()
        .expect("the refused turn settles");
    let failure = settlement
        .metadata
        .get(crate::history::TURN_OUTCOME_METADATA_KEY)
        .cloned();
    (adapter_key, [transcript, visible_history].concat(), failure)
}

#[tokio::test]
async fn a_refused_dispatch_shows_a_room_agent_owner_the_providers_reason() {
    const REFUSAL: &str = "Codex error [server_overloaded]: Selected model is at capacity. \
             Please try a different model.";
    let (adapter_key, visible, failure) =
        owner_view_of_failed_dispatch(DaemonError::ProviderRefusal {
            message: REFUSAL.to_string(),
        })
        .await;
    let expected = crate::provider::TurnOutcome::classify(&adapter_key, REFUSAL);
    assert_eq!(expected.kind, crate::provider::TurnOutcomeKind::Overloaded);
    assert!(visible.contains(&expected.notice()));
    assert!(expected.notice().contains("Selected model is at capacity"));
    assert!(visible
        .iter()
        .all(|text| !text.contains("Codex error [server_overloaded]")));
    assert_eq!(failure, Some(serde_json::to_value(&expected).unwrap()));
}

#[tokio::test]
async fn a_kernel_dispatch_error_stays_hidden_from_a_room_agent_owner() {
    for message in [
        "provider process for `run-1` was not ready",
        "provider run actor queue rejected command for `run-1`: queue is full",
    ] {
        let (_, visible, failure) = owner_view_of_failed_dispatch(DaemonError::LocalTransport {
            operation: "submit Claude headless prompt",
            message: message.to_string(),
        })
        .await;
        assert!(
            !visible.iter().any(|text| text.contains(message)),
            "{message} reached the owner: {visible:?}"
        );
        assert_eq!(
            failure,
            Some(serde_json::to_value(crate::provider::TurnOutcome::cancelled()).unwrap()),
            "the cancelled dispatch has one outcome without a provider error"
        );
    }
}

/// Row 2950: across all four prompt dispatch failure sites (`local_prompt_dispatch_runtime`,
/// `prompt_activity_owned_state`, `prompt_lifecycle`, `submission`), a Room owner sees ONE safe
/// line (classified provider outcome notice or plain words for a kernel failure), never raw inner
/// error text, while the agent's failed request stays recorded.
#[tokio::test]
async fn row2950_failed_dispatch_shows_owner_one_safe_line_and_preserves_failed_request() {
    const REFUSAL: &str = "Codex error [server_overloaded]: Selected model is at capacity. \
             Please try a different model.";
    const KERNEL_ERR: &str = "provider run actor queue rejected command for `run-1`: queue is full";
    const KERNEL_PLAIN: &str = "The message did not reach the agent. Send it again to retry.";

    // 1. `local_prompt_dispatch_runtime::fail_prompt_dispatch` — refusal and kernel error.
    for is_refusal in [true, false] {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        let adapter_key = runtime
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .unwrap()
            .adapter_key()
            .to_string();
        let prompt_id = dispatch.prompt_id.clone();
        let err = if is_refusal {
            DaemonError::ProviderRefusal {
                message: REFUSAL.to_string(),
            }
        } else {
            DaemonError::LocalTransport {
                operation: "submit Claude headless prompt",
                message: KERNEL_ERR.to_string(),
            }
        };
        runtime
            .fail_prompt_dispatch(dispatch, err)
            .await
            .expect_err("dispatch failure should be returned");

        let expected_line = if is_refusal {
            crate::provider::TurnOutcome::classify(&adapter_key, REFUSAL).notice()
        } else {
            KERNEL_PLAIN.to_string()
        };
        let visible_errors: Vec<String> = runtime
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    crate::history::HistoryEventKind::ProviderError
                        | crate::history::HistoryEventKind::Notice
                ) && !event.is_internal_dispatch_diagnostic()
                    && event.metadata.get("notice_kind").and_then(|v| v.as_str())
                        != Some("internal")
            })
            .filter_map(|event| event.content)
            .collect();
        assert_eq!(
            visible_errors,
            vec![expected_line.clone()],
            "fail_prompt_dispatch (refusal={is_refusal}) must show exactly one safe line"
        );
        let notices = runtime
            .owned
            .terminal_stream
            .drain_notice_records(&session_id, &observer_id);
        assert!(
            notices
                .iter()
                .all(|n| !n.message.contains("Codex error") && !n.message.contains(KERNEL_ERR)),
            "raw inner error leaked to notice stream: {notices:?}"
        );
        let failed = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .failed_requests()
            .to_vec();
        assert_eq!(
            failed.len(),
            1,
            "agent failed request must be preserved: {failed:?}"
        );
        assert_eq!(failed[0].prompt_id, prompt_id);
    }

    // 2. `prompt_activity_owned_state::settle_failed_structured_prompt_submit` — refusal & kernel.
    for is_refusal in [true, false] {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        let adapter_key = runtime
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .unwrap()
            .adapter_key()
            .to_string();
        let prompt_id = dispatch.prompt_id.clone();
        let err = if is_refusal {
            DaemonError::ProviderRefusal {
                message: REFUSAL.to_string(),
            }
        } else {
            DaemonError::LocalTransport {
                operation: "submit Codex structured prompt",
                message: KERNEL_ERR.to_string(),
            }
        };
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(provider_run_id.clone()),
                None,
            )
            .expect("the structured acknowledgement belongs to this delivery");
        let _ = runtime.owned.settle_failed_structured_prompt_submit(
            crate::provider::FinishedProviderPromptSubmitJob {
                session_id: session_id.clone(),
                provider_run_id: provider_run_id.clone(),
                agent_id: agent_id.clone(),
                prompt_id: prompt_id.clone(),
                result: Err(err),
                settlement_retry_attempt: 0,
                failure: crate::provider::DeliveryFailureReport::Unreported,
            },
        );
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .expect("the structured submit settles");
        let expected_outcome = if is_refusal {
            crate::provider::TurnOutcome::classify(&adapter_key, REFUSAL)
        } else {
            crate::provider::TurnOutcome::cancelled()
        };
        assert_eq!(
            settlement
                .metadata
                .get(crate::history::TURN_OUTCOME_METADATA_KEY),
            Some(&serde_json::to_value(expected_outcome).unwrap())
        );
        let expected_line = if is_refusal {
            crate::provider::TurnOutcome::classify(&adapter_key, REFUSAL).notice()
        } else {
            KERNEL_PLAIN.to_string()
        };
        let visible_errors: Vec<String> = runtime
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    crate::history::HistoryEventKind::ProviderError
                        | crate::history::HistoryEventKind::Notice
                ) && !event.is_internal_dispatch_diagnostic()
                    && event.metadata.get("notice_kind").and_then(|v| v.as_str())
                        != Some("internal")
            })
            .filter_map(|event| event.content)
            .collect();
        assert_eq!(
            visible_errors,
            vec![expected_line],
            "settle_failed_structured_prompt_submit (refusal={is_refusal}) must show one safe line"
        );
        let notices = runtime
            .owned
            .terminal_stream
            .drain_notice_records(&session_id, &observer_id);
        assert!(
            notices
                .iter()
                .all(|n| !n.message.contains("Codex error") && !n.message.contains(KERNEL_ERR)),
            "raw inner error leaked to structured notice stream: {notices:?}"
        );
        let failed = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .failed_requests()
            .to_vec();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].prompt_id, prompt_id);
    }

    // 3. `prompt_lifecycle::finish_kernel_prompt_dispatch` — refusal and kernel error.
    for is_refusal in [true, false] {
        let worktree = crate::test_support::TestWorktree::new("row2950-kernel-dispatch");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let observer = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "observer-kernel-dispatch",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        let prompt_id = app.sessions_mut().reserve_prompt_id();
        let prompt = PromptQueueItem::new(
            &prompt_id,
            observer.id(),
            agent.id(),
            "active prompt",
            PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap();
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(run.id().into()),
            None,
        )
        .expect("the kernel acknowledgement belongs to this delivery");
        let err = if is_refusal {
            DaemonError::ProviderRefusal {
                message: REFUSAL.to_string(),
            }
        } else {
            DaemonError::LocalTransport {
                operation: "submit kernel prompt",
                message: KERNEL_ERR.to_string(),
            }
        };
        app.finish_kernel_prompt_dispatch(
            session.id().into(),
            run.id().into(),
            agent.id().into(),
            prompt_id.clone(),
            Err(err),
        )
        .expect_err("dispatch error should be returned");
        let expected_line = if is_refusal {
            crate::provider::TurnOutcome::classify(run.adapter_key(), REFUSAL).notice()
        } else {
            KERNEL_PLAIN.to_string()
        };
        let notices: Vec<String> = app
            .terminal()
            .drain_notice_records(session.id(), observer.id())
            .into_iter()
            .filter(|n| n.notice_kind == crate::history::RuntimeNoticeKind::Error)
            .map(|n| n.message)
            .collect();
        assert_eq!(
            notices,
            vec![expected_line],
            "finish_kernel_prompt_dispatch (refusal={is_refusal}) must emit one safe notice"
        );
        let failed = app
            .agents()
            .get_agent(agent.id())
            .unwrap()
            .failed_requests()
            .to_vec();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].prompt_id, prompt_id);
    }

    // 4. `submission::finish_compat_prompt_dispatch` — a source from another session.
    {
        let worktree = crate::test_support::TestWorktree::new("row2950-compat-dispatch");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let observer = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "observer-compat-dispatch",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        let submission = KernelAgentService::new(&mut app)
            .submit_prepared_prompt_for_kernel(crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: PromptQueueItem::new(
                    "prompt-compat-dispatch",
                    observer.id(),
                    agent.id(),
                    "compat prompt",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .unwrap();
        let mut dispatch = submission.dispatch.expect("admitted compat prompt");
        let other = crate::test_support::TestWorktree::new("row2950-other-session");
        let (other_session, _) = KernelSessionService::new(&mut app)
            .create_session(other.session_request())
            .unwrap();
        let other_source = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                other_session.id(),
                "other-source",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        dispatch.source_attachment_id = other_source.id().to_string();
        let err = KernelAgentService::new(&mut app)
            .finish_compat_prompt_dispatch(Some(dispatch))
            .expect_err("the source belongs to a different session");
        assert!(matches!(
            &err,
            DaemonError::AttachmentNotInSession { session_id, attachment_id }
                if session_id == session.id() && attachment_id == other_source.id()
        ));
        let raw_err = err.to_string();
        let notices: Vec<String> = app
            .terminal()
            .drain_notice_records(session.id(), observer.id())
            .into_iter()
            .filter(|n| n.notice_kind == crate::history::RuntimeNoticeKind::Error)
            .map(|n| n.message)
            .collect();
        assert_eq!(
            notices,
            vec![KERNEL_PLAIN.to_string()],
            "finish_compat_prompt_dispatch must emit one safe plain-word notice"
        );
        assert!(
            !notices[0].contains(&raw_err),
            "raw inner error `{raw_err}` leaked to compat owner notice: {notices:?}"
        );
    }
}

#[tokio::test]
async fn failed_local_dispatch_emits_completion_and_marks_agent_error() {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;

    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: "test prompt dispatch",
                message: "rejected".to_string(),
            },
        )
        .await
        .expect_err("dispatch failure should be returned");

    let session = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("settled session should project");
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .is_none());
    let agent = session
        .agents()
        .iter()
        .find(|agent| agent.id() == agent_id)
        .expect("agent should remain in session");
    assert!(!agent.is_processing());
    assert_eq!(agent.state(), crate::agent::AgentState::Error);

    let provider_errors = runtime
        .owned
        .terminal_stream
        .drain_output_records(&session_id, &observer_id)
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .collect::<Vec<_>>();
    // The dispatch error, then the failed turn's "not carried out" entry.
    assert_eq!(provider_errors.len(), 2);
    assert!(String::from_utf8_lossy(&provider_errors[0].bytes)
        .contains("Provider prompt dispatch failed"));
    assert!(
        String::from_utf8_lossy(&provider_errors[1].bytes).starts_with("Request not carried out: ")
    );

    let completions = runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id);
    assert_eq!(
        completions.len(),
        1,
        "failed dispatch must emit one completion"
    );
    assert_eq!(completions[0].provider_run_id, provider_run_id);
    assert_eq!(completions[0].agent_id.as_deref(), Some(agent_id.as_str()));
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .expect("unrelated dispatch failure should retain provider run")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
}

#[tokio::test]
async fn failed_local_settlement_ended_provider_emits_one_completion() {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    runtime
        .owned
        .provider_store
        .mark_run_ended_provider_only(&session_id, &provider_run_id)
        .expect("failed provider should retire");
    assert!(runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .is_none());
    assert!(runtime
        .owned
        .settle_failed_local_prompt_without_advance(
            &session_id,
            &agent_id,
            &dispatch.prompt_id,
            &provider_run_id,
            "provider retired before settlement",
            None,
        )
        .expect("failed prompt should settle")
        .is_some());
    let completions = runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id);
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].provider_run_id, provider_run_id);
    assert_eq!(completions[0].agent_id.as_deref(), Some(agent_id.as_str()));
    assert!(runtime
        .owned
        .settle_failed_local_prompt_without_advance(
            &session_id,
            &agent_id,
            &dispatch.prompt_id,
            &provider_run_id,
            "duplicate failed settlement",
            None,
        )
        .expect("duplicate settlement should be harmless")
        .is_none());
    assert!(runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id)
        .is_empty());
}

const FAILED_REQUEST_NOTE: &str = "Your previous request (\"active prompt\") failed";

async fn submit_and_dispatch(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    source_id: &str,
    prompt: &str,
) {
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.to_string(),
            prompt: PromptQueueItem::new(
                format!("pending-{}", prompt.replace(' ', "-")),
                source_id,
                agent_id,
                prompt,
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt should be admitted");
    runtime
        .enqueue_prompt_dispatch(&submission.dispatch.expect("prompt should need dispatch"))
        .await
        .expect("prompt should reach the provider");
}

fn provider_inputs_containing(runtime: &KernelRuntimeState, text: &str) -> Vec<String> {
    runtime
        .owned
        .terminal_stream
        .input_records()
        .iter()
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .filter(|input| input.contains(text))
        .collect()
}

fn not_carried_out_entries(
    runtime: &KernelRuntimeState,
    session_id: &str,
    observer_id: &str,
) -> Vec<String> {
    runtime
        .owned
        .terminal_stream
        .drain_output_records(session_id, observer_id)
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .filter(|text| text.starts_with("Request not carried out: "))
        .collect()
}

fn failed_requests(
    runtime: &KernelRuntimeState,
    agent_id: &str,
) -> Vec<crate::agent::FailedRequest> {
    runtime
        .owned
        .agent_store
        .get_agent(agent_id)
        .expect("agent should remain available")
        .failed_requests()
        .to_vec()
}

fn last_durable_failed_requests(runtime: &KernelRuntimeState) -> serde_json::Value {
    runtime
        .owned
        .durable_state_store
        .load_events_by_kind("agent.updated")
        .expect("agent updates should load")
        .last()
        .expect("the failed request should be recorded durably")
        .payload["agent"]["failed_requests"]
        .clone()
}

#[tokio::test]
async fn failed_turn_is_marked_and_noted_to_the_next_turn_once() {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let source_id = dispatch.source_attachment_id.clone();
    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: "test prompt dispatch",
                message: "rejected".to_string(),
            },
        )
        .await
        .expect_err("dispatch failure should be returned");

    let entries = not_carried_out_entries(&runtime, &session_id, &observer_id);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].contains("The provider could not complete this request"),
        "{entries:?}"
    );
    assert!(entries[0].ends_with("It was dropped; send it again to retry."));
    let failed = failed_requests(&runtime, &agent_id);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].excerpt, "active prompt");
    assert_eq!(
        last_durable_failed_requests(&runtime)[0]["excerpt"],
        "active prompt",
        "the note must survive a kernel restart"
    );

    submit_and_dispatch(
        &runtime,
        &session_id,
        &agent_id,
        &source_id,
        "second prompt",
    )
    .await;
    let second = provider_inputs_containing(&runtime, "second prompt");
    assert_eq!(second.len(), 1);
    assert!(second[0].contains(FAILED_REQUEST_NOTE), "{second:?}");
    assert!(failed_requests(&runtime, &agent_id).is_empty());
    assert_eq!(
        last_durable_failed_requests(&runtime),
        serde_json::Value::Null
    );

    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
        .expect("second prompt should settle");
    submit_and_dispatch(&runtime, &session_id, &agent_id, &source_id, "third prompt").await;
    assert_eq!(
        provider_inputs_containing(&runtime, "third prompt").len(),
        1
    );
    assert_eq!(
        provider_inputs_containing(&runtime, FAILED_REQUEST_NOTE).len(),
        1,
        "the note is delivered exactly once"
    );
}

async fn runtime_with_finished_structured_submit(
    accepted: bool,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    String,
    String,
    String,
    String,
    crate::app::KernelPromptDispatch,
    crate::provider::FinishedProviderPromptSubmitJob,
) {
    let (worktree, runtime, session_id, agent_id, observer_id, run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let request = LaunchProviderRequest::new(
        &session_id,
        if accepted { "dev-stub" } else { "codex" },
        if accepted { "slow-structured" } else { "codex" },
        "default",
        "model",
    )
    .with_agent_id(&agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "failed-note-submit".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test".to_string()),
        },
    );
    run.mark_running();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(run.clone());
    runtime
        .owned
        .agent_store
        .record_failed_request_durably(
            &runtime.owned.durable_state_store,
            &agent_id,
            crate::agent::FailedRequest::new(
                "earlier-failure",
                "earlier request",
                "rejected".to_string(),
            ),
        )
        .expect("prior failure should persist");
    runtime
        .enqueue_prompt_dispatch_after_liveness(&dispatch, &runtime.owned)
        .await
        .expect("mailbox enqueue should succeed");
    assert_eq!(
        failed_requests(&runtime, &agent_id).len(),
        1,
        "enqueue is not provider acceptance"
    );
    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let jobs = runtime
                .owned
                .provider_store
                .drain_finished_structured_prompt_submit_jobs();
            if let Some(finished) = jobs.into_iter().next() {
                break finished;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("actor should return its provider result");
    assert_eq!(
        finished.result.is_ok(),
        accepted,
        "actual provider submit result: {:?}",
        finished.result
    );
    (
        worktree,
        runtime,
        session_id,
        agent_id,
        observer_id,
        run_id,
        dispatch,
        finished,
    )
}

async fn reap_finished_submit(
    runtime: &KernelRuntimeState,
    app_reaper: bool,
    finished: crate::provider::FinishedProviderPromptSubmitJob,
) {
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            finished.session_id,
            finished.provider_run_id,
            finished.agent_id,
            finished.prompt_id,
            finished.result,
        );
    if app_reaper {
        runtime
            .with_app_side_effect(|app| app.reap_structured_prompt_jobs())
            .await;
    } else {
        runtime.owned.reap_structured_prompt_jobs();
    }
}

#[tokio::test]
async fn failed_request_note_survives_mailbox_enqueue_until_provider_acceptance() {
    for accepted in [false, true] {
        let (_worktree, runtime, _, agent_id, _, _, _, finished) =
            runtime_with_finished_structured_submit(accepted).await;
        reap_finished_submit(&runtime, false, finished).await;
        let failed = failed_requests(&runtime, &agent_id);
        if accepted {
            assert!(
                failed.is_empty(),
                "accepted context must be consumed: {failed:?}"
            );
        } else {
            assert!(
                failed
                    .iter()
                    .any(|note| note.prompt_id == "earlier-failure"),
                "provider rejection must preserve undelivered note: {failed:?}"
            );
        }
    }
}

async fn assert_async_rejection_settlement(app_reaper: bool, stale: bool) {
    let (_worktree, runtime, session_id, agent_id, observer_id, run_id, dispatch, finished) =
        runtime_with_finished_structured_submit(false).await;
    let mut successor = None;
    if stale {
        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&run_id))
            .expect("B should settle before its late result");
        let run = runtime
            .owned
            .provider_store
            .get_run(&run_id)
            .expect("successor reuses the live provider");
        runtime
            .owned
            .session_store
            .set_active_provider_run(&session_id, Some(run.id().to_string()))
            .expect("successor provider should attach");
        let admitted = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "successor-prompt",
                    &dispatch.source_attachment_id,
                    &agent_id,
                    "current successor request",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("successor prompt should admit");
        let PromptSubmissionOutcome::Started { prompt } = admitted.outcome else {
            panic!("successor should start");
        };
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(run.id().to_string()),
                None,
            )
            .expect("successor should own delivery");
        let agent_state = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .state();
        successor = Some((prompt, run, agent_state));
    }
    reap_finished_submit(&runtime, app_reaper, finished).await;
    let failed = failed_requests(&runtime, &agent_id);
    assert!(
        failed
            .iter()
            .any(|note| note.prompt_id == "earlier-failure"),
        "earlier undelivered warning must survive"
    );
    if let Some((prompt, run, agent_state)) = successor {
        assert_eq!(
            failed.len(),
            1,
            "late B cannot mark successor request failed"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .unwrap()
                .id(),
            prompt.id()
        );
        assert_eq!(session.active_provider_run_id(), Some(run.id()));
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Running
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .state(),
            agent_state
        );
        assert!(not_carried_out_entries(&runtime, &session_id, &observer_id).is_empty());
    } else {
        assert_eq!(
            failed.len(),
            2,
            "rejected B must also be remembered: {failed:?}"
        );
        assert_eq!(failed[1].prompt_id, dispatch.prompt_id);
        assert_eq!(failed[1].excerpt, dispatch.prompt);
        assert_eq!(
            last_durable_failed_requests(&runtime)
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            not_carried_out_entries(&runtime, &session_id, &observer_id).len(),
            1
        );
    }
}

#[tokio::test]
async fn async_rejection_settlement_cases() {
    {
        eprintln!("case: owned_async_rejection_records_current_failed_request");
        assert_async_rejection_settlement(false, false).await;
    }
    {
        eprintln!("case: owned_async_rejection_preserves_successor_prompt");
        assert_async_rejection_settlement(false, true).await;
    }
    {
        eprintln!("case: app_async_rejection_records_current_failed_request");
        assert_async_rejection_settlement(true, false).await;
    }
    {
        eprintln!("case: app_async_rejection_preserves_successor_prompt");
        assert_async_rejection_settlement(true, true).await;
    }
}

#[tokio::test]
async fn claude_native_cancel_before_acknowledgement_settles_as_cancelled() {
    crate::test_support::isolated_env_test!();
    let (_worktree, runtime, session_id, agent_id, source_id, run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    // The retirement fixture normally creates metadata only. This test
    // needs a live fake PTY for the native dispatch and abort paths.
    runtime
        .with_app_side_effect(|app| {
            crate::app::ProviderLaunchProcessRuntime::new(app).spawn_for_launch(&run)
        })
        .await
        .unwrap();
    let prompt_id = dispatch.prompt_id.clone();
    let marker = std::path::Path::new(&run.pty_env()["CHARIOX_CLAUDE_NATIVE_CONTEXT"])
        .with_file_name("active-prompt-id");
    // Seed the state after PTY injection, before UserPromptSubmit. This
    // fixture exercises acknowledgement/cancellation, not cold-start UI.
    std::fs::write(&marker, format!("injected:{prompt_id}")).unwrap();
    let origin = std::path::PathBuf::from(format!(
        "{}.approval-origin",
        run.pty_env()["CHARIOX_CLAUDE_NATIVE_CONTEXT"]
    ));
    runtime.spawn_prompt_dispatch(dispatch, runtime.provider_runtime_lanes.clone());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if std::fs::read_to_string(&origin).ok().as_deref() == Some(prompt_id.as_str()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "dispatch must reach the native acknowledgement wait; failed={:?}",
            failed_requests(&runtime, &agent_id)
        )
    });
    let cancellation = runtime
        .owned
        .cancel_local_prompt(&session_id, &agent_id, &source_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        cancellation.cancellation.prompt.status(),
        PromptStatus::Cancelling
    );
    runtime.spawn_prompt_abort(
        cancellation.dispatch.unwrap(),
        runtime.provider_runtime_lanes.clone(),
    );
    // Stop owns the native process and must settle even if Claude never
    // acknowledges the exact prompt that was being dispatched.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            if runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the cancellation must settle without a provider acknowledgement");
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "the unacknowledged turn's owned run is retired before settlement",
    );
    assert!(
        failed_requests(&runtime, &agent_id).is_empty(),
        "a cancelled native request must not be remembered as failed"
    );
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .state(),
        crate::agent::AgentState::Error
    );
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        settlement.metadata[crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY],
        "cancelled"
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(&session_id, Some(&agent_id))
        .unwrap();
    assert!(!history.iter().any(|event| event
        .content
        .as_deref()
        .is_some_and(|text| text.contains("Provider prompt dispatch failed")
            || text.contains("Request not carried out"))));
}

#[tokio::test]
async fn mp08_mp10_owned_cancellation_emits_completion_without_provider_output() {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;
    let source_id = dispatch.source_attachment_id.clone();
    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("prompt should reach the provider");
    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
        .expect("prompt should complete");
    submit_and_dispatch(
        &runtime,
        &session_id,
        &agent_id,
        &source_id,
        "after success",
    )
    .await;
    let cancelled = runtime
        .owned
        .cancel_local_prompt(&session_id, &agent_id, &source_id)
        .expect("cancellation should succeed")
        .expect("local cancellation should be owned");
    runtime
        .owned
        .finalize_local_prompt_cancellation_with_queued_advance(
            &session_id,
            &agent_id,
            cancelled.cancellation.prompt.id(),
            Some(&provider_run_id),
        )
        .expect("cancellation should finalize");
    let completion_id = format!("prompt-complete:{}", cancelled.cancellation.prompt.id());
    let records = runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id);
    assert_eq!(records.iter().filter(|record| record.message_id == completion_id
            && record.provider_run_id == provider_run_id).count(), 1,
            "MP-08/MP-10: the actual owned-state worker path must project the cancelled prompt even when its provider emits no assistant completion");
    assert!(
        runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &session_id,
                &agent_id,
                cancelled.cancellation.prompt.id(),
                Some(&provider_run_id)
            )
            .is_err(),
        "retired cancellation cannot publish twice"
    );
    assert!(runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id)
        .is_empty());
    submit_and_dispatch(&runtime, &session_id, &agent_id, &source_id, "after cancel").await;

    assert!(failed_requests(&runtime, &agent_id).is_empty());
    assert!(not_carried_out_entries(&runtime, &session_id, &observer_id).is_empty());
    assert!(provider_inputs_containing(&runtime, "Your previous request").is_empty());
}

async fn assert_provider_limit_records_failed_request(
    adapter: &str,
    provider: &str,
    message: &str,
    reason: &str,
) {
    let worktree = crate::test_support::TestWorktree::new(&format!("failed-request-{provider}"));
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should create");
    let observer = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "failed-request-observer",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("observer should attach");
    let request = LaunchProviderRequest::new(session.id(), adapter, provider, "default", "model")
        .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        format!("failed-request-{provider}-run"),
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: format!("failed-request-{provider}"),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: (adapter != "claude")
                .then(|| "ws://failed-request-test".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("run should become active");
    app.update_provider_run_projection(run.clone());
    let prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        observer.id(),
        agent.id(),
        "record r372-mcp-1, then r372-mcp-2",
        PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    runtime
        .fail_owned_provider_prompt(session.id(), run.id(), message, false)
        .await
        .expect("provider failure should settle");

    let failed = failed_requests(&runtime, agent.id());
    assert_eq!(failed.len(), 1, "{provider}");
    assert_eq!(failed[0].excerpt, "record r372-mcp-1, then r372-mcp-2");
    assert_eq!(failed[0].reason, reason, "{provider}");
    assert_eq!(
        not_carried_out_entries(&runtime, session.id(), observer.id()),
        vec![format!(
            "Request not carried out: {reason}. It was dropped; send it again to retry."
        )],
        "{provider}"
    );
    assert!(runtime
        .owned
        .agent_store
        .delivered_hidden_context(&runtime.owned.durable_state_store, agent.id(), "")
        .unwrap()
        .starts_with(&format!(
            "Your previous request (\"record r372-mcp-1, then r372-mcp-2\") failed ({reason})"
        )));
}

#[tokio::test]
async fn provider_limit_failures_record_the_failed_request_for_each_provider() {
    assert_provider_limit_records_failed_request(
        "claude",
        "claude-headless",
        "Provider prompt dispatch failed: You've hit your session limit · resets 8:30am",
        "You've hit your session limit · resets 8:30am",
    )
    .await;
    assert_provider_limit_records_failed_request(
            "codex",
            "codex",
            "Provider prompt dispatch failed: You exceeded your current quota, please check your plan and billing details.",
            "You exceeded your current quota, please check your plan and billing details",
        )
        .await;
    assert_provider_limit_records_failed_request(
        "opencode",
        "opencode",
        "Provider prompt dispatch failed: insufficient_quota",
        "insufficient_quota",
    )
    .await;
}

// The replacement is an unattended Claude launch. Without a vault setup token it
// needs a portable login file, which the credential gate reads only on Linux.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "unattended Claude launch needs a vault token or a Linux portable login"
)]
#[tokio::test]
async fn claude_headless_ack_failure_retires_poisoned_provider_run() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP claude_headless_ack_failure_retires_poisoned_provider_run: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, source_id, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let PromptSubmissionOutcome::Queued {
        prompt: queued_prompt,
    } = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "queued-after-poisoned-provider",
                &source_id,
                &agent_id,
                "continue review on a fresh provider",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("replacement prompt should queue")
        .outcome
    else {
        panic!("replacement prompt should remain queued until failure settlement");
    };

    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await
        .expect_err("acknowledgement failure should remain observable");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("poisoned provider run should remain represented")
            .state(),
        crate::provider::ProviderRunState::Ended,
    );
    let replacement_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &agent_id)
        .expect("queued prompt should launch a replacement provider");
    assert_ne!(replacement_run.id(), provider_run.id());
    assert_eq!(
        replacement_run.state(),
        crate::provider::ProviderRunState::Running
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should resolve");
    assert_eq!(session.active_provider_run_id(), Some(replacement_run.id()));
    let active_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("queued prompt should become active");
    assert_eq!(active_prompt.prompt(), queued_prompt.prompt());
    let agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should remain available");
    assert_eq!(
        agent.provider_resume_state().claude_session_id(),
        None,
        "the replacement must not reuse an unresponsive Claude resume session",
    );
    assert_eq!(
        replacement_run.resume_state().claude_session_id(),
        None,
        "the queued replacement must launch without the poisoned Claude session",
    );
    let tracking = runtime.owned.provider_process_tracking.snapshot();
    assert!(!tracking.run_processes.contains_key(provider_run.id()));
    assert!(tracking.processes.values().all(|process| !process
        .owner_provider_run_ids
        .iter()
        .any(|id| id == provider_run.id())));
}

#[tokio::test]
async fn claude_headless_ack_failure_intent_finishes_resume_clear_after_restart() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP claude_headless_ack_failure_intent_finishes_resume_clear_after_restart: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_claude_resume_clear
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'agent.runtime_profile_updated'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected Claude resume clear persistence failure');
                 END;",
        )
        .expect("failure trigger should install");

    let result = runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await;

    connection
        .execute_batch("DROP TRIGGER fail_claude_resume_clear;")
        .expect("failure trigger should be removed");
    let error = result.expect_err("durable failure must stop replacement admission");
    assert!(
        error
            .to_string()
            .contains("injected Claude resume clear persistence failure"),
        "{error}"
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .provider_resume_state()
            .claude_session_id(),
        Some("claude-session-poisoned"),
        "failed persistence must roll the in-memory resume clear back",
    );
    let durable_events = runtime
        .owned
        .durable_state_store
        .load_subject_events(&agent_id, 20)
        .expect("durable agent state should remain readable");
    assert_eq!(
        durable_events
            .last()
            .and_then(|event| event
                .payload
                .pointer("/agent/provider_resume_state/claude_session_id"))
            .and_then(serde_json::Value::as_str),
        Some("claude-session-poisoned"),
        "failed persistence must leave the prior durable resume state authoritative",
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("provider run should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
        "replacement admission must not retire the provider after a non-durable clear",
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("the durable failure intent should retain the active prompt");
    assert_eq!(prompt.status(), crate::session::PromptStatus::Cancelling);
    assert!(
        prompt.durable_delivery_failure_pending(),
        "restart must be able to identify the exact failed delivery",
    );

    runtime
        .finalize_cancelled_local_prompt_after_restart(
            &session_id,
            &agent_id,
            &prompt,
            super::prompt_cancellation_owned_state::PromptEnding::Cancelled,
        )
        .await
        .expect("restart recovery should finish the durable failure intent");
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .provider_resume_state()
            .claude_session_id(),
        None,
        "restart recovery must clear the poisoned resume before advancing",
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("failed provider run should remain auditable")
            .state(),
        crate::provider::ProviderRunState::Ended,
        "restart recovery must retire the poisoned provider run",
    );
}

#[tokio::test]
async fn claude_headless_ack_failure_does_not_clear_resume_without_durable_intent() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP claude_headless_ack_failure_does_not_clear_resume_without_durable_intent: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_claude_prompt_cancellation
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.prompt_state.updated'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected prompt cancellation persistence failure');
                 END;",
        )
        .expect("failure trigger should install");

    let result = runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await;

    connection
        .execute_batch("DROP TRIGGER fail_claude_prompt_cancellation;")
        .expect("failure trigger should be removed");
    let error = result.expect_err("non-durable cancellation must stop provider retirement");
    assert!(
        error
            .to_string()
            .contains("injected prompt cancellation persistence failure"),
        "{error}"
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available")
            .provider_resume_state()
            .claude_session_id(),
        Some("claude-session-poisoned"),
        "resume invalidation must not begin before the failure intent is durable",
    );
    let durable_agent_events = runtime
        .owned
        .durable_state_store
        .load_subject_events(&agent_id, 20)
        .expect("durable agent state should remain readable");
    assert_eq!(
        durable_agent_events
            .last()
            .and_then(|event| {
                event
                    .payload
                    .pointer("/agent/provider_resume_state/claude_session_id")
            })
            .and_then(serde_json::Value::as_str),
        Some("claude-session-poisoned"),
        "the failed intent write must leave the prior durable resume authoritative",
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("failed cancellation should leave the prompt retryable");
    assert_ne!(prompt.status(), crate::session::PromptStatus::Cancelling);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("provider should not retire before cancellation is durable")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    let durable_prompt_events = runtime
        .owned
        .durable_state_store
        .load_subject_events(&session_id, 20)
        .expect("durable prompt state should remain readable");
    assert_eq!(
        durable_prompt_events
            .iter()
            .rev()
            .find(|event| {
                event.kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
            })
            .and_then(|event| event.payload.pointer("/private_states/0/delivery_phase"))
            .and_then(serde_json::Value::as_str),
        Some("dispatching"),
        "restart must recover a dispatching prompt with the poisoned resume already cleared",
    );
}

#[tokio::test]
async fn claude_headless_late_resume_update_wins_before_delivery_phase_commit() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP claude_headless_late_resume_update_wins_before_delivery_phase_commit: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let current_resume_state =
        crate::provider::ProviderResumeState::from_claude_session_id("claude-session-current");
    runtime
        .owned
        .provider_store
        .apply_prompt_submit_acknowledgement(
            provider_run.id(),
            &crate::provider::ProviderPromptSubmitAcknowledgement {
                resume_state: current_resume_state.clone(),
            },
        )
        .expect("late provider acknowledgement should update the run");
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_durably(
            &runtime.owned.durable_state_store,
            &agent_id,
            "claude-headless",
            Some("claude-opus-5".to_string()),
            None,
            None,
            current_resume_state,
            Some(provider_run.id()),
            Some("prompt_delivery_acknowledged"),
        )
        .expect("late provider acknowledgement should persist atomically");

    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await
        .expect_err("the stale timeout should remain observable");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("current provider should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("current agent should remain available")
            .provider_resume_state()
            .claude_session_id(),
        Some("claude-session-current"),
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("the same active prompt must survive a superseded timeout");
    assert_eq!(prompt.status(), crate::session::PromptStatus::Dispatching);
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
    );
    assert_eq!(
        prompt.durable_delivery_provider_session_id(),
        Some("claude-session-current"),
    );
    assert!(!prompt.durable_delivery_failure_pending());
    let durable_events = runtime
        .owned
        .durable_state_store
        .load_subject_events(&agent_id, 20)
        .expect("durable agent state should load");
    assert_eq!(
        durable_events
            .last()
            .and_then(|event| event
                .payload
                .pointer("/agent/provider_resume_state/claude_session_id"))
            .and_then(serde_json::Value::as_str),
        Some("claude-session-current"),
        "memory and the last durable event must agree after the late acknowledgement",
    );
}

#[tokio::test]
async fn claude_headless_delivered_phase_wins_over_late_timeout() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!(
            "SKIP claude_headless_delivered_phase_wins_over_late_timeout: claude binary is absent"
        );
        return;
    }
    let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &agent_id,
            &dispatch.prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run.id().to_string()),
            Some("claude-session-poisoned".to_string()),
        )
        .expect("late delivery acknowledgement should commit");

    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await
        .expect_err("the stale timeout should remain observable");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("delivered provider should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("delivered prompt should remain active")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
    );
}

#[tokio::test]
async fn claude_headless_delivery_settlement_claim_blocks_timeout_retirement() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP claude_headless_delivery_settlement_claim_blocks_timeout_retirement: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let acknowledgement_claim = runtime
        .owned
        .prompt_state_owner
        .try_claim_active_prompt_delivery_settlement(
            &session,
            &agent_id,
            &dispatch.prompt_id,
            provider_run.id(),
        )
        .expect("acknowledgement should claim the dispatch settlement");
    let prompt_id = dispatch.prompt_id.clone();

    runtime
        .fail_prompt_dispatch(
            dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await
        .expect_err("the losing timeout should remain observable");

    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &agent_id,
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run.id().to_string()),
            Some("claude-session-poisoned".to_string()),
        )
        .expect("the acknowledgement claim owner should commit delivery");
    drop(acknowledgement_claim);

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("acknowledged provider should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("acknowledged agent should remain available")
            .provider_resume_state()
            .claude_session_id(),
        Some("claude-session-poisoned"),
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("acknowledged prompt should remain active")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
    );
}

#[tokio::test]
async fn stale_claude_headless_ack_failure_preserves_replacement_prompt_and_provider() {
    crate::test_support::isolated_env_test!();
    if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
        eprintln!("SKIP stale_claude_headless_ack_failure_preserves_replacement_prompt_and_provider: claude binary is absent");
        return;
    }
    let (_worktree, runtime, session_id, agent_id, source_id, provider_run, stale_dispatch) =
        runtime_with_claude_headless_active_prompt().await;
    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(provider_run.id()))
        .expect("original prompt should settle");
    let replacement = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "replacement-after-stale-claude-dispatch",
                &source_id,
                &agent_id,
                "replacement prompt",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("replacement prompt should be admitted");
    let PromptSubmissionOutcome::Started { prompt } = replacement.outcome else {
        panic!("replacement prompt should start");
    };
    let replacement_resume_state =
        crate::provider::ProviderResumeState::from_claude_session_id("claude-session-current");
    runtime
        .owned
        .provider_store
        .apply_prompt_submit_acknowledgement(
            provider_run.id(),
            &crate::provider::ProviderPromptSubmitAcknowledgement {
                resume_state: replacement_resume_state.clone(),
            },
        )
        .expect("replacement provider resume state should update");
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_durably(
            &runtime.owned.durable_state_store,
            &agent_id,
            "claude-headless",
            Some("claude-opus-5".to_string()),
            None,
            None,
            replacement_resume_state,
            Some(provider_run.id()),
            Some("prompt_delivery_acknowledged"),
        )
        .expect("replacement resume state should persist atomically");

    runtime
        .fail_prompt_dispatch(
            stale_dispatch,
            DaemonError::LocalTransport {
                operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                message: "provider did not acknowledge prompt after PTY injection".to_string(),
            },
        )
        .await
        .expect_err("stale failure should remain observable");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("replacement prompt provider should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("replacement prompt should remain active");
    assert_eq!(active.id(), prompt.id());
    let current_run = runtime
        .owned
        .provider_store
        .get_run(provider_run.id())
        .expect("replacement prompt provider should remain available");
    assert_eq!(
        current_run.resume_state().claude_session_id(),
        Some("claude-session-current"),
    );
    let current_agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("replacement agent should remain available");
    assert_eq!(
        current_agent.provider_resume_state().claude_session_id(),
        Some("claude-session-current"),
    );
    let durable_events = runtime
        .owned
        .durable_state_store
        .load_subject_events(&agent_id, 20)
        .expect("replacement durable state should load");
    assert_eq!(
        durable_events
            .last()
            .and_then(|event| event
                .payload
                .pointer("/agent/provider_resume_state/claude_session_id"))
            .and_then(serde_json::Value::as_str),
        Some("claude-session-current"),
        "a stale acknowledgement failure must not replace the durable current session",
    );
    assert!(runtime
        .owned
        .provider_process_tracking
        .snapshot()
        .run_processes
        .contains_key(provider_run.id()));
}

#[tokio::test]
async fn stale_dispatch_failure_does_not_settle_the_current_prompt() {
    let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
        runtime_with_admitted_prompt().await;

    let settlement = runtime
        .owned
        .settle_failed_local_prompt_without_advance(
            &session_id,
            &agent_id,
            "stale-prompt-id",
            &provider_run_id,
            "late dispatch failure",
            None,
        )
        .expect("stale failure should be ignored");
    assert!(settlement.is_none());

    let session = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("current session should project");
    let active_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("current prompt must remain active");
    assert_eq!(active_prompt.id(), dispatch.prompt_id);
    assert!(runtime
        .owned
        .terminal_stream
        .drain_completion_records(&session_id, &observer_id)
        .is_empty());
}

#[tokio::test]
async fn stale_dispatch_failure_does_not_cancel_replacement_prompt() {
    let (_worktree, runtime, session_id, agent_id, _observer_id, provider_run_id, stale_dispatch) =
        runtime_with_admitted_prompt().await;

    runtime
        .owned
        .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
        .expect("the original prompt should settle");
    let replacement = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "replacement-prompt",
                &stale_dispatch.source_attachment_id,
                &agent_id,
                "replacement prompt",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("replacement prompt should be admitted");
    let PromptSubmissionOutcome::Started { prompt } = replacement.outcome else {
        panic!("replacement prompt should start");
    };

    runtime
        .fail_prompt_dispatch(
            stale_dispatch,
            DaemonError::LocalTransport {
                operation: "stale dispatch",
                message: "late provider failure".to_string(),
            },
        )
        .await
        .expect_err("the original dispatch failure remains observable");

    let session = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("session should remain available");
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("replacement prompt should remain active");
    assert_eq!(active.id(), prompt.id());
}
async fn mp11_retirement_launch_fixture(during_delay: bool) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("mp11-launch-retirement");
    let mut config = DaemonConfig::for_tests();
    config.provider_runtime_init_delay_ms = 300;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("mp11-workflow"))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let mut runtime = owned_runtime_state(&app).await;
    let (run_id, _) = runtime
        .owned
        .workflow_ensure_provider_run(session.id(), agent.id(), false, None)
        .unwrap();
    let probe = crate::provider::ProviderCredentialDeliveryProbe::install(
        &run_id,
        &[("SYNTHETIC_CREDENTIAL", "synthetic")],
    );
    let mut credential = crate::provider::ProviderCredentialEnvironment::default();
    credential.insert(
        "SYNTHETIC_CREDENTIAL",
        zeroize::Zeroizing::new("synthetic".to_string()),
    );
    runtime
        .owned
        .retain_pending_provider_launch_credentials(&run_id, credential);
    if during_delay {
        runtime.spawn_detached_workflow_provider_launch(run_id.clone());
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !probe.observed_exactly("pty_spawn") {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), &run_id)
            .unwrap();
    } else {
        let wait = Arc::new(tokio::sync::Notify::new());
        runtime.observe_app_lock_wait_for_test(wait.clone());
        let held = app.lock().await;
        runtime.spawn_detached_workflow_provider_launch(run_id.clone());
        tokio::time::timeout(std::time::Duration::from_secs(3), wait.notified())
            .await
            .unwrap();
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), &run_id)
            .unwrap();
        drop(held);
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while runtime
            .detached_workflow_provider_launches
            .lock()
            .unwrap()
            .contains(&run_id)
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    if !during_delay {
        assert!(
            !probe.observed_exactly("pty_spawn"),
            "retired run received spawn credentials"
        );
    }
    assert!(
        !probe.observed_exactly("runtime_binding"),
        "retired run received delayed binding credentials"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&run_id)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
}
#[tokio::test]
async fn mp11_retirement_while_app_admission_waits_prevents_credential_spawn() {
    mp11_retirement_launch_fixture(false).await;
}

#[tokio::test]
async fn mp11_retirement_during_init_delay_prevents_credential_binding() {
    mp11_retirement_launch_fixture(true).await;
}

/// Row 2886: if a turn ends AND the periodic sweep retires its stopped provider run between
/// admission's first active check and run lookup, local admission must return `Ok(None)` without
/// mutating prompt state or history so `submit_prepared_prompt` launches a fresh run and
/// dispatches once (both `allow_queue = true` and `allow_queue = false`).
#[tokio::test]
async fn row2886_periodic_sweep_during_turn_end_launches_fresh_run_without_stuck_busy() {
    for allow_queue in [true, false] {
        let root = crate::test_support::TestTempDir::new("row2886-sweep-fresh-run");
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
        ));
        let (session_id, agent_id, attachment_id) = {
            let mut app = app.lock().await;
            let (session, _default_agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    root.path().display().to_string(),
                    root.path().display().to_string(),
                ))
                .unwrap();
            let agent = KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(session.id(), "dev-stub")
                        .with_account_profile("acct-a")
                        .with_model("model-a"),
                )
                .unwrap();
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "row2886-client",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap();
            (
                session.id().to_string(),
                agent.id().to_string(),
                attachment.id().to_string(),
            )
        };
        let runtime = owned_runtime_state(&app).await;
        let pid_file = root.path().join("row2886-sweep.pid");
        let old_run = start_fixture_claude_run(
            &runtime,
            root.path(),
            &session_id,
            &agent_id,
            "row2886-old-run",
            &format!("echo $$ > '{}'; exit 0", pid_file.display()),
            None,
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert!(matches!(
            runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(
                    &session,
                    PromptQueueItem::new(
                        "old-active-turn",
                        &attachment_id,
                        &agent_id,
                        "previous request",
                        PromptStatus::Queued,
                    ),
                    false,
                )
                .unwrap(),
            PromptSubmissionOutcome::Started { .. }
        ));
        wait_for_pid(&pid_file);
        for _ in 0..100 {
            if runtime
                .owned
                .provider_store
                .provider_child_exited_while_idle(old_run.id())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(runtime
            .owned
            .provider_store
            .provider_child_exited_while_idle(old_run.id()));

        // Right after admission observes `queued_while_active == true`, the active turn ends and
        // the periodic sweep retires the exited run before `get_run_for_agent` runs.
        let swept = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (owned, sid, aid, old_run_id, swept) = (
                runtime.owned.clone(),
                session_id.clone(),
                agent_id.clone(),
                old_run.id().to_string(),
                swept.clone(),
            );
            super::super::local_prompt_submission_owned_state::AFTER_ACTIVE_TURN_READ.with(
                |hook| {
                    *hook.borrow_mut() = Some(Box::new(move || {
                        owned
                            .complete_local_prompt_without_advance(&sid, &aid, Some(&old_run_id))
                            .unwrap()
                            .expect("old turn ends inside race window");
                        let ended_runs = owned.end_runs_whose_idle_process_exited(None);
                        assert!(
                            ended_runs.contains(&old_run_id),
                            "periodic sweep must retire the exited run before run lookup"
                        );
                        swept.store(true, std::sync::atomic::Ordering::SeqCst);
                    }));
                },
            );
        }

        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "prompt-after-swept-race",
                &attachment_id,
                &agent_id,
                "hello during periodic sweep race",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        };
        let submission = runtime
            .submit_prepared_prompt_with_queue_policy(prepared, allow_queue)
            .await
            .expect("sweep race must launch a fresh provider run instead of failing with no_active_provider_run");
        assert!(swept.load(std::sync::atomic::Ordering::SeqCst));

        let PromptSubmissionOutcome::Started { prompt: started } = &submission.outcome else {
            panic!(
                "allow_queue={allow_queue}: expected fresh-run Started outcome, got {:?}",
                submission.outcome
            );
        };
        let dispatch = submission
            .dispatch
            .as_ref()
            .expect("fresh-run submission must produce one local dispatch");
        assert_ne!(dispatch.provider_run_id, old_run.id());
        assert_eq!(dispatch.prompt_id, started.id());
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(
                    &runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap(),
                    &agent_id,
                )
                .expect("new prompt should be the single active turn")
                .id(),
            started.id()
        );
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .queued_prompt_count_for_agent(
                    &runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap(),
                    &agent_id,
                ),
            0
        );
        let user_prompts: Vec<_> = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                    && entry.text.contains("hello during periodic sweep race")
            })
            .collect();
        assert_eq!(
            user_prompts.len(),
            1,
            "allow_queue={allow_queue}: fresh-run recovery must record exactly one user prompt history entry"
        );
        // Stop/cancel on the recovered turn targets the fresh run and finishes cleanly.
        let cancelled = runtime
            .owned
            .cancel_local_prompt_if_matches(
                &session_id,
                &agent_id,
                &attachment_id,
                Some(started.id()),
            )
            .unwrap()
            .expect("recovered turn should cancel cleanly");
        assert_eq!(cancelled.cancellation.prompt.id(), started.id());
        assert_eq!(
            cancelled.cancellation.prompt.status(),
            PromptStatus::Cancelling
        );
        assert_eq!(
            cancelled
                .dispatch
                .as_ref()
                .expect("cancel should emit an abort dispatch for the fresh run")
                .provider_run_id,
            dispatch.provider_run_id
        );
        runtime
            .owned
            .complete_local_prompt_without_advance(
                &session_id,
                &agent_id,
                Some(&dispatch.provider_run_id),
            )
            .unwrap()
            .expect("cancelled recovered turn should settle cleanly");
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap(),
                &agent_id,
            )
            .is_none());
        let runs: Vec<String> = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .map(|run| run.id().to_string())
            .collect();
        runtime.remove_terminated_provider_processes(runs).await;
    }
}

/// Row 2886: direct local submission (such as `/sudo`) under the active -> idle + swept-run race
/// must return `Ok(None)` without mutating active prompt, queue, mirrored session state, or history.
#[tokio::test]
async fn row2886_direct_local_submission_active_to_idle_without_run_returns_none_with_no_side_effects(
) {
    let root = crate::test_support::TestTempDir::new("row2886-direct-local-no-side-effects");
    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_account_profile("acct-a")
                    .with_model("model-a"),
            )
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "row2886-direct-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;

    for allow_queue in [true, false] {
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let old_turn = PromptQueueItem::new(
            format!("old-turn-{allow_queue}"),
            &attachment_id,
            &agent_id,
            "previous request",
            PromptStatus::Queued,
        );
        assert!(matches!(
            runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(&session, old_turn, false)
                .unwrap(),
            PromptSubmissionOutcome::Started { .. }
        ));

        let (owned, sid, aid) = (runtime.owned.clone(), session_id.clone(), agent_id.clone());
        super::super::local_prompt_submission_owned_state::AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let session = owned.session_store.get_session(&sid).unwrap();
                let _ = owned
                    .prompt_state_owner
                    .complete_active_prompt_only(&session, &aid);
            }));
        });

        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                format!("race-prompt-{allow_queue}"),
                &attachment_id,
                &agent_id,
                "must not stick busy",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        };
        let result = runtime
            .owned
            .submit_local_prepared_prompt_with_queue_policy(&prepared, allow_queue)
            .expect(
                "absent run on active->idle race must return Ok(None), not NoActiveProviderRun",
            );
        assert!(
            result.is_none(),
            "allow_queue={allow_queue}: must ask caller to launch a fresh run"
        );
        let session_after = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session_after, &agent_id)
                .is_none(),
            "allow_queue={allow_queue}: must leave no active prompt behind"
        );
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .queued_prompt_count_for_agent(&session_after, &agent_id),
            0
        );
        assert!(
            session_after.active_prompt_for_agent(&agent_id).is_none(),
            "allow_queue={allow_queue}: mirrored session must have no active prompt"
        );
        assert!(
            session_after
                .queued_prompts_for_agent(&agent_id)
                .is_none_or(|queued| queued.is_empty()),
            "allow_queue={allow_queue}: mirrored session must have no queued prompts"
        );
        assert!(
            runtime
                .owned
                .operational_history_store
                .load_session_history_entries(&session_id, Some(&agent_id))
                .unwrap()
                .iter()
                .all(|entry| !entry.text.contains("must not stick busy")),
            "allow_queue={allow_queue}: must not append user prompt history when returning None"
        );
    }
}

/// Row 2886: an event for an assistant whose turn ends, and whose stopped run is retired, while the
/// event is being admitted is kept in the queue and delivered once on a fresh run.
#[tokio::test]
async fn row2886_event_for_an_assistant_at_turn_end_is_delivered_once() {
    let root = crate::test_support::TestTempDir::new("row2886-event-at-turn-end");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "row2886-event-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert!(matches!(
        runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "turn-that-ends",
                    &attachment_id,
                    &agent_id,
                    "previous request",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap(),
        PromptSubmissionOutcome::Started { .. }
    ));
    let (owned, sid, aid) = (runtime.owned.clone(), session_id.clone(), agent_id.clone());
    super::super::local_prompt_submission_owned_state::AFTER_ACTIVE_TURN_READ.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            let session = owned.session_store.get_session(&sid).unwrap();
            owned
                .prompt_state_owner
                .complete_active_prompt_only(&session, &aid)
                .expect("the turn ends inside the race window");
        }));
    });

    let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    let dispatches = runtime.owned.metaagent_event_prompt_for_metaagent(
        &session_id,
        &agent,
        "agent.turn.completed",
        None,
        &attachment_id,
        "worker completed",
        "worker completed at the end of the turn",
        serde_json::json!({}),
        "test".into(),
    );
    let events =
        runtime
            .owned
            .metaagent_events
            .list(&agent_id, Some("agent.turn.completed"), None, 10);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].prompt_delivery_status,
        crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Queued,
        "the event must wait for a fresh run: {:?}",
        events[0]
    );
    assert!(dispatches.local.is_empty());
    assert_eq!(
        dispatches.project_queue_promotions,
        vec![(session_id.clone(), agent_id.clone())]
    );

    let started = runtime
        .advance_project_queued_prompt_after_settlement(&session_id, &agent_id)
        .await
        .expect("the queue starts the event on a fresh run");
    assert_eq!(
        started.prompt(),
        crate::scheduler::prompt_injection::METAAGENT_EVENT_VISIBLE_PROMPT,
        "the started turn is the event itself"
    );
    assert!(
        runtime
            .advance_project_queued_prompt_after_settlement(&session_id, &agent_id)
            .await
            .is_none(),
        "the event must not start a second time"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .queued_prompt_count_for_agent(&session, &agent_id),
        0
    );
    let shown = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&session_id, Some(&agent_id))
        .unwrap()
        .into_iter()
        .filter(|entry| {
            entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                && entry.text.trim_end()
                    == crate::scheduler::prompt_injection::METAAGENT_EVENT_VISIBLE_PROMPT
        })
        .count();
    assert_eq!(shown, 1, "the event stands once in the conversation");
    let runs: Vec<String> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .map(|run| run.id().to_string())
        .collect();
    runtime.remove_terminated_provider_processes(runs).await;
}

/// Row 2886: while the old turn remains active without a run, `allow_queue = false` refuses as
/// busy, `allow_queue = true` queues cleanly, and durable replay stays idempotent with no dispatch.
#[tokio::test]
async fn row2886_active_still_active_without_run_queues_or_refuses_and_replay_stays_idempotent() {
    let root = crate::test_support::TestTempDir::new("row2886-still-active-and-replay");
    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_account_profile("acct-a")
                    .with_model("model-a"),
            )
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "row2886-still-active-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();

    let active = PromptQueueItem::new(
        "active-durable-turn",
        &attachment_id,
        &agent_id,
        "original durable work",
        PromptStatus::Queued,
    )
    .with_durable_operation("op-row2886-replay", "fp-row2886-replay");
    assert!(matches!(
        runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, active.clone(), false)
            .unwrap(),
        PromptSubmissionOutcome::Started { .. }
    ));

    let replayed = runtime
        .owned
        .submit_local_prepared_prompt_with_queue_policy(
            &crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: active,
                force_queue: false,
                refresh_projection: true,
            },
            false,
        )
        .expect("durable replay must succeed even without a selected provider run")
        .expect("durable replay must return the existing submission");
    assert!(matches!(
        replayed.outcome,
        PromptSubmissionOutcome::Started { ref prompt } if prompt.id() == "active-durable-turn"
    ));
    assert!(
        replayed.dispatch.is_none(),
        "durable replay must not re-dispatch an already-started turn"
    );

    let busy_err = runtime
        .owned
        .submit_local_prepared_prompt_with_queue_policy(
            &crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "distinct-no-queue",
                    &attachment_id,
                    &agent_id,
                    "refused when busy",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            },
            false,
        )
        .err()
        .expect("allow_queue=false while still active must return busy error");
    assert!(busy_err
        .to_string()
        .contains(crate::runtime::prompt_state::TARGET_BUSY_MESSAGE));
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .queued_prompt_count_for_agent(&session, &agent_id),
        0
    );

    let queued = runtime
        .owned
        .submit_local_prepared_prompt_with_queue_policy(
            &crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "distinct-queued",
                    &attachment_id,
                    &agent_id,
                    "wait behind active",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            },
            true,
        )
        .expect("allow_queue=true while still active must succeed")
        .expect("allow_queue=true while still active must return Queued submission");
    assert!(matches!(
        queued.outcome,
        PromptSubmissionOutcome::Queued { .. }
    ));
    assert!(queued.dispatch.is_none());
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .queued_prompt_count_for_agent(&session, &agent_id),
        1
    );
}

/// Row 2886 (workflow retry preservation): when a direct caller such as `workflow.rs:558` passes
/// `expected_provider_run_id = Some(run_id)` and the first `session.prompt_state.updated` mirror
/// write fails after in-memory admission, retrying the durable operation must still mirror prompt
/// state and produce one local dispatch instead of returning early with `dispatch: None`.
#[tokio::test]
async fn row2886_workflow_retry_after_refused_prompt_state_mirror_still_dispatches_once() {
    let root = crate::test_support::TestTempDir::new("row2886-workflow-retry-mirror");
    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let (session_id, agent_id, attachment_id, run_id) = {
        let mut app = app.lock().await;
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.path().display().to_string(),
                root.path().display().to_string(),
            ))
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_account_profile("acct-a")
                    .with_model("model-a"),
            )
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "row2886-workflow-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let run = app
            .providers()
            .launch_run_detached(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("target provider run should launch");
        app.update_provider_run_projection(run.clone());
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
            run.id().to_string(),
        )
    };
    let runtime = owned_runtime_state(&app).await;
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_row2886_prompt_state_mirror
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.prompt_state.updated'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected prompt state mirror failure');
                 END;",
        )
        .expect("failure trigger should install");

    let before_events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.prompt_state.updated")
        .unwrap()
        .len();
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session_id.clone(),
        prompt: PromptQueueItem::new(
            "workflow-retry-prompt",
            &attachment_id,
            &agent_id,
            "workflow step retry after mirror failure",
            PromptStatus::Queued,
        )
        .with_durable_operation("workflow-dispatch:row2886", "fp-workflow-row2886"),
        force_queue: false,
        refresh_projection: true,
    };

    let first_err = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&prepared, Some(&run_id), None)
        .err()
        .expect("injected trigger must fail the first mirror write");
    assert!(first_err
        .to_string()
        .contains("injected prompt state mirror failure"));

    connection
        .execute_batch("DROP TRIGGER fail_row2886_prompt_state_mirror;")
        .expect("failure trigger should drop");

    let retried = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&prepared, Some(&run_id), None)
        .expect("workflow retry after mirror failure must succeed")
        .expect("workflow retry must return an admitted submission");
    assert!(matches!(
        retried.outcome,
        PromptSubmissionOutcome::Started { .. }
    ));
    let dispatch = retried
        .dispatch
        .as_ref()
        .expect("workflow retry must still produce one local dispatch");
    assert_eq!(dispatch.provider_run_id, run_id);

    let after_events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.prompt_state.updated")
        .unwrap()
        .len();
    assert!(
        after_events > before_events,
        "workflow retry must persist session.prompt_state.updated once the trigger is dropped"
    );
    let runs: Vec<String> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .map(|run| run.id().to_string())
        .collect();
    runtime.remove_terminated_provider_processes(runs).await;
}
