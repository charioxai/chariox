//! Row 894: an agent's explicit effort survives provider launches, cold restarts, and hot reloads
//! without flipping `low -> empty -> high` or posting a spurious `"Effort changed to high by you."`.
use super::*;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult,
    ProviderPromptSubmitAcknowledgement, ProviderResumeState, RuntimeProviderRun,
};

fn history_notice_texts(runtime: &KernelRuntimeState, session_id: &str) -> Vec<String> {
    runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session_id, None)
        .expect("session history should load")
        .into_iter()
        .map(|entry| entry.text)
        .collect()
}

fn settings_change_events(runtime: &KernelRuntimeState) -> Vec<serde_json::Value> {
    runtime
        .owned
        .durable_state_store
        .load_events_after(0)
        .expect("durable events should load")
        .into_iter()
        .filter(|event| event.kind == "agent.settings_changed")
        .map(|event| event.payload)
        .collect()
}

fn stub_launch_result(label: &str) -> ProviderLaunchResult {
    ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: label.to_string(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: Default::default(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: None,
    }
}

#[tokio::test]
async fn cold_restart_preserves_effort_after_variantless_provider_launch_without_spurious_notice() {
    let root = crate::test_support::TestWorktree::new("row894-cold-restart-effort");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    let (session_id, agent_id, account_id) = {
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("authenticated daemon bootstrap should succeed");
        let account_id = app
            .provider_account_profile_registry()
            .get(owner, "codex", "default")
            .expect("codex account")
            .profile_id;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                root.session_request()
                    .with_owner_user_id(owner)
                    .with_agent_defaults(
                        crate::session::SessionAgentDefaults::new("codex")
                            .with_account_profile(&account_id)
                            .with_model("gpt-6.1-sol")
                            .with_effort("low"),
                    ),
            )
            .expect("session should be created");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        // A local LaunchProviderRun omitting variant must inherit the agent's configured effort
        // and must never wipe it to None when the launch finishes.
        let launch_request = runtime.owned.launch_provider_request_from_local_request(
            crate::local::LaunchProviderRunRequest {
                session_id: session.id().to_string(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "codex".to_string(),
                provider: "codex".to_string(),
                account_profile: account_id.clone(),
                model: "gpt-6.1-sol".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_server_password: None,
                native_checkpoint_binding: None,
            },
        );
        assert_eq!(
            launch_request.variant.as_deref(),
            Some("low"),
            "LaunchProviderRun without variant must inherit the agent's explicit effort"
        );

        // Even if a run starts without a variant on the same provider family, finishing its launch
        // must not erase the agent's explicit effort.
        let variantless_request =
            LaunchProviderRequest::new(session.id(), "codex", "codex", &account_id, "gpt-6.1-sol")
                .with_agent_id(agent.id());
        let run = RuntimeProviderRun::new(
            "run-row894-cold",
            &variantless_request,
            stub_launch_result("row894-cold"),
        );
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        let started = crate::app::StartedProviderLaunch {
            run: run.clone(),
            previous_active_run_id: None,
            older_launches: Vec::new(),
            focus_generation: 0,
            provider_credential_env: Default::default(),
        };
        runtime
            .owned
            .finish_provider_launch_success(&started, None)
            .expect("finish_provider_launch_success should succeed");

        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(agent.id())
                .unwrap()
                .effort(),
            Some("low"),
            "provider launch completion must not wipe explicit effort to None"
        );
        (session.id().to_string(), agent.id().to_string(), account_id)
    };

    // Cold restart from durable SQLite state + startup stored-agent model resolution.
    let restarted_app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("cold restart bootstrap should succeed"),
    ));
    let restarted_runtime = owned_runtime_state(&restarted_app).await;
    profile_selection::model_resolution::seed_account_models(
        &restarted_app,
        owner,
        "codex",
        &account_id,
        &[],
    )
    .await;
    restarted_runtime.resolve_stored_agent_models().await;

    let restored = restarted_runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should survive cold restart");
    assert_eq!(restored.effort(), Some("low"));
    assert!(
        history_notice_texts(&restarted_runtime, &session_id)
            .iter()
            .all(|text| !text.contains("Effort changed to high by you")),
        "cold restart must not append a spurious settings-change notice: {:?}",
        history_notice_texts(&restarted_runtime, &session_id)
    );
    assert!(
        settings_change_events(&restarted_runtime).is_empty(),
        "cold restart must not record a spurious agent.settings_changed event"
    );
}

#[tokio::test]
async fn hot_reload_handover_and_prompt_ack_preserve_effort_without_spurious_notice() {
    let root = crate::test_support::TestWorktree::new("row894-hot-reload-effort");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    let (session_id, agent_id, account_id, handed_over_run) = {
        let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
            .expect("authenticated daemon bootstrap should succeed");
        let account_id = app
            .provider_account_profile_registry()
            .get(owner, "claude", "default")
            .expect("claude account")
            .profile_id;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                root.session_request()
                    .with_owner_user_id(owner)
                    .with_agent_defaults(
                        crate::session::SessionAgentDefaults::new("claude-p")
                            .with_account_profile(&account_id)
                            .with_model("claude-sonnet-5-5")
                            .with_effort("low"),
                    ),
            )
            .expect("session should be created");

        // Run a variantless prompt delivery acknowledgement against the agent (e.g. a run whose
        // variant was omitted or predated an effort update) and also verify handover identity.
        let run_request = LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude-p",
            &account_id,
            "claude-sonnet-5-5",
        )
        .with_agent_id(agent.id())
        .with_variant(Some("low".to_string()));
        let mut live_run = RuntimeProviderRun::new(
            "run-row894-handover",
            &run_request,
            stub_launch_result("row894-handover"),
        );
        live_run.mark_running();
        #[cfg(unix)]
        let handed_over = crate::hot_reload::run_after_handover_for_tests(&live_run);
        #[cfg(not(unix))]
        let handed_over = live_run.clone();
        assert_eq!(
            handed_over.variant(),
            Some("low"),
            "SIGUSR2 RunIdentity handover must retain variant"
        );

        let variantless_request = LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude-p",
            &account_id,
            "claude-sonnet-5-5",
        )
        .with_agent_id(agent.id());
        let mut ack_run = RuntimeProviderRun::new(
            "run-row894-ack",
            &variantless_request,
            stub_launch_result("row894-ack"),
        );
        ack_run.mark_running();
        app.providers_mut().insert_run_for_test(ack_run.clone());
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-row894-ack",
            "attachment-1",
            agent.id(),
            "continue",
            crate::session::PromptStatus::Running,
        );
        app.sessions_mut()
            .mirror_agent_prompt_state(session.id(), agent.id(), Some(prompt), Default::default())
            .expect("active prompt should be stored");
        app.prompt_state_owner()
            .restore_session_state(&app.sessions().get_session(session.id()).unwrap());
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            "prompt-row894-ack",
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(ack_run.id().to_string()),
            None,
        )
        .expect("prompt should enter Dispatching");
        app.finish_kernel_prompt_dispatch(
            session.id().to_string(),
            ack_run.id().to_string(),
            agent.id().to_string(),
            "prompt-row894-ack".to_string(),
            Ok(ProviderPromptSubmitAcknowledgement {
                resume_state: ProviderResumeState::from_claude_session_id("claude-sess-row894"),
            }),
        )
        .expect("finish_kernel_prompt_dispatch should succeed");

        assert_eq!(
            app.agents().get_agent(agent.id()).unwrap().effort(),
            Some("low"),
            "prompt delivery acknowledgement must not overwrite explicit effort"
        );
        (
            session.id().to_string(),
            agent.id().to_string(),
            account_id,
            handed_over,
        )
    };

    // Simulate post-SIGUSR2 bootstrap + stored-model resolution with handed-over run identity.
    let reloaded_app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("hot reload bootstrap should succeed"),
    ));
    let reloaded_runtime = owned_runtime_state(&reloaded_app).await;
    profile_selection::model_resolution::seed_account_models(
        &reloaded_app,
        owner,
        "claude-p",
        &account_id,
        &[],
    )
    .await;
    reloaded_runtime.resolve_stored_agent_models().await;

    assert_eq!(handed_over_run.variant(), Some("low"));
    let restored = reloaded_runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent should survive hot reload");
    assert_eq!(restored.effort(), Some("low"));
    assert_eq!(
        restored.provider_resume_state().claude_session_id(),
        Some("claude-sess-row894")
    );
    assert!(
        history_notice_texts(&reloaded_runtime, &session_id)
            .iter()
            .all(|text| !text.contains("Effort changed to high by you")),
        "hot reload must not append a spurious settings-change notice"
    );
    assert!(
        settings_change_events(&reloaded_runtime).is_empty(),
        "hot reload must not record a spurious agent.settings_changed event"
    );
}

#[tokio::test]
async fn startup_model_backfill_skips_busy_agents_and_never_claims_person_changed_effort() {
    let root = crate::test_support::TestWorktree::new("row894-startup-backfill");
    let config = crate::config::DaemonConfig::for_tests();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let request =
        root.session_request()
            .with_agent_defaults(crate::session::SessionAgentDefaults {
                provider: "codex".into(),
                model: Some("gpt-6.1-sol".into()),
                effort: None,
                ..Default::default()
            });
    let (app, runtime, session_id, agent_id) =
        agent_config_runtime_in_worktree(config, owner, request).await;
    let account = app
        .lock()
        .await
        .provider_account_profile_registry()
        .get(owner, "codex", "default")
        .expect("codex account")
        .profile_id;
    profile_selection::model_resolution::seed_account_models(&app, owner, "codex", &account, &[])
        .await;

    // 1. Busy agent (e.g. active turn across restart/hot reload): startup backfill leaves it alone.
    sync_active_prompt(&app, &session_id, &agent_id).await;
    runtime.resolve_stored_agent_models().await;
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .effort(),
        None,
        "startup backfill must not mutate a busy agent mid-turn"
    );
    assert!(
        history_notice_texts(&runtime, &session_id).is_empty(),
        "startup backfill on a busy agent must not post notices"
    );
    assert!(settings_change_events(&runtime).is_empty());

    // 2. Idle agent genuinely missing effort: startup backfill fills in the default silently,
    // without claiming `"Effort changed to high by you."` or recording `"by": {"kind": "person"}`.
    {
        let locked = app.lock().await;
        locked
            .sessions_mut()
            .mirror_agent_prompt_state(&session_id, &agent_id, None, Default::default())
            .expect("active prompt should clear");
        let session = locked.sessions().get_session(&session_id).unwrap();
        locked.prompt_state_owner().restore_session_state(&session);
    }
    runtime.resolve_stored_agent_models().await;

    let resolved = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(resolved.effort(), Some("high"));
    assert!(
        history_notice_texts(&runtime, &session_id)
            .iter()
            .all(|text| !text.contains("by you")),
        "startup backfill must never claim the person changed effort: {:?}",
        history_notice_texts(&runtime, &session_id)
    );
    assert!(
        settings_change_events(&runtime).is_empty(),
        "startup backfill must not record a fake person settings-change event: {:?}",
        settings_change_events(&runtime)
    );
}

#[tokio::test]
async fn durable_replay_keeps_agent_effort_when_stale_session_updated_follows_agent_updated() {
    let root = crate::test_support::TestWorktree::new("row894-stale-session-replay");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;

    let (session_id, agent_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap");
        let (stale_session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                root.session_request()
                    .with_owner_user_id(owner)
                    .with_agent_defaults(
                        crate::session::SessionAgentDefaults::new("dev-stub")
                            .with_model("test-model"),
                    ),
            )
            .expect("session should be created");
        assert_eq!(agent.effort(), None);

        let updated = app
            .agents()
            .update_agent_profile(agent.id(), None, None, Some(Some("low".to_string())))
            .expect("agent effort should update");
        app.durable_state_store()
            .append_event(
                "agent.updated",
                Some(updated.id().to_string()),
                serde_json::json!({ "agent": &updated, "capability_name": null }),
            )
            .expect("agent.updated should persist");
        // A later session.updated captured from SessionStateStore before agent projection refresh
        // carries the older embedded session.agents (effort: None).
        app.durable_state_store()
            .append_event(
                "session.updated",
                Some(stale_session.id().to_string()),
                serde_json::json!({
                    "session": stale_session.durable_runtime_snapshot(),
                    "reason": "stale_agent_list_check",
                }),
            )
            .expect("session.updated should persist");
        (stale_session.id().to_string(), agent.id().to_string())
    };

    let restored = DaemonApp::bootstrap(config).expect("restart bootstrap should succeed");
    assert_eq!(
        restored.agents().get_agent(&agent_id).unwrap().effort(),
        Some("low")
    );
    let projected = restored
        .session_state_projection_store()
        .get(&session_id)
        .expect("session projection should be populated on restart");
    let projected_agent = projected
        .agents()
        .iter()
        .find(|agent| agent.id() == agent_id)
        .expect("agent should appear in projected session");
    assert_eq!(
        projected_agent.effort(),
        Some("low"),
        "replaying a stale session.updated after agent.updated must not serve stale effort in session projection"
    );
}

#[test]
fn detached_launch_and_local_provider_request_preserve_agent_effort() {
    let root = crate::test_support::TestWorktree::new("row894-detached-launch");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            root.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("dev-stub")
                    .with_model("model-a")
                    .with_effort("low"),
            ),
        )
        .expect("session should be created");

    let local_launch = crate::local::provider_requests::launch_provider_request_from_local(
        &app,
        crate::local::LaunchProviderRunRequest {
            session_id: session.id().to_string(),
            agent_id: Some(agent.id().to_string()),
            adapter_key: "dev-stub".to_string(),
            provider: "dev-stub".to_string(),
            account_profile: "default".to_string(),
            model: "model-a".to_string(),
            variant: None,
            structured_endpoint: None,
            provider_session_id: None,
            native_tui: false,
            native_server_password: None,
            native_checkpoint_binding: None,
        },
    );
    assert_eq!(
        local_launch.variant.as_deref(),
        Some("low"),
        "local LaunchProviderRun without variant must inherit agent effort"
    );

    // Direct detached launch with variant: None on the same provider family must still keep effort.
    let run = app
        .launch_provider_detached(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "model-a")
                .with_agent_id(agent.id()),
        )
        .expect("detached provider launch should succeed");
    assert_eq!(
        app.agents().get_agent(agent.id()).unwrap().effort(),
        Some("low"),
        "finish_detached_provider_launch must preserve agent effort when run variant is None"
    );
    let _ = app.end_agent_provider_run(session.id(), agent.id());
    crate::test_support::finish_provider_retirements(&mut app);
    let _ = run;
}

#[tokio::test]
async fn mid_turn_profile_update_marks_starting_and_native_tui_runs_stale_synchronously() {
    let root = crate::test_support::TestWorktree::new("row894-mid-turn-stale-sync");
    let config = crate::config::DaemonConfig::for_tests();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let request = root.session_request().with_agent_defaults(
        crate::session::SessionAgentDefaults::new("codex")
            .with_model("gpt-6.1-sol")
            .with_effort("high"),
    );
    let (app, runtime, session_id, agent_id) =
        agent_config_runtime_in_worktree(config, owner, request).await;
    let account_id = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .unwrap()
        .provider_account_profile()
        .to_string();

    // Active turn is in flight.
    sync_active_prompt(&app, &session_id, &agent_id).await;

    // Register a Starting NativeTui run AND a Starting Chariox run (Chariox inserted second so
    // it is the primary selected run while both remain non-ended).
    let native_request =
        LaunchProviderRequest::new(&session_id, "codex", "codex", &account_id, "gpt-6.1-sol")
            .with_agent_id(&agent_id)
            .with_variant(Some("high".to_string()))
            .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let native_run = RuntimeProviderRun::new(
        "run-row894-a-starting-native",
        &native_request,
        stub_launch_result("row894-starting-native"),
    );
    let chariox_request =
        LaunchProviderRequest::new(&session_id, "codex", "codex", &account_id, "gpt-6.1-sol")
            .with_agent_id(&agent_id)
            .with_variant(Some("high".to_string()))
            .with_client_interface(crate::provider::ProviderClientInterface::Chariox);
    let chariox_run = RuntimeProviderRun::new(
        "run-row894-z-starting-chariox",
        &chariox_request,
        stub_launch_result("row894-starting-chariox"),
    );
    {
        let mut providers = runtime.owned.provider_store.write();
        providers.insert_run_for_test(native_run.clone());
        providers.insert_run_for_test(chariox_run.clone());
    }

    // Commit a mid-turn profile update directly via `self.owned.update_agent_profile`, representing
    // the exact window before `update_agent_profile_with_selections` awaits
    // `sync_usage_limit_interaction` and calls `settle_settings_change`.
    let mut terminated_run_ids = Vec::new();
    let update = runtime
        .owned
        .update_agent_profile(
            &session_id,
            &agent_id,
            owner,
            super::super::agent_profile_owned_state::AgentProfileSelections {
                provider: None,
                account_profile: None,
                model: None,
                effort: Some(Some("low".to_string())),
                service_tier: None,
                continue_limit: None,
            },
            &mut terminated_run_ids,
        )
        .expect("mid-turn profile update should commit");
    assert_eq!(update.agent.effort(), Some("low"));

    assert!(
        runtime
            .owned
            .provider_store
            .get_run(chariox_run.id())
            .unwrap()
            .settings_stale(),
        "Starting Chariox run must be marked stale synchronously during mid-turn profile commit"
    );
    assert!(
        runtime
            .owned
            .provider_store
            .get_run(native_run.id())
            .unwrap()
            .settings_stale(),
        "Starting NativeTui run must also be marked stale synchronously during mid-turn profile commit"
    );

    // Finishing the Starting Chariox run inside that window must not revert effort back to high.
    let started_chariox = crate::app::StartedProviderLaunch {
        run: chariox_run.clone(),
        previous_active_run_id: None,
        older_launches: Vec::new(),
        focus_generation: 0,
        provider_credential_env: Default::default(),
    };
    runtime
        .owned
        .finish_provider_launch_success(&started_chariox, None)
        .expect("Starting Chariox launch completion should succeed");
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .effort(),
        Some("low"),
        "finishing a Starting Chariox run after a mid-turn profile commit must not revert effort"
    );

    // Even if a caller already cloned `native_run` before it was marked stale, syncing from it
    // must observe the live `settings_stale` flag and refuse to revert effort.
    assert!(
        !native_run.settings_stale(),
        "pre-update snapshot should still have settings_stale == false"
    );
    runtime
        .owned
        .agent_store
        .sync_agent_profile_from_launched_run_durably(
            &runtime.owned.durable_state_store,
            Some(&runtime.owned.provider_store),
            &agent_id,
            &native_run,
        )
        .expect("stale-snapshot launch sync should succeed as a no-op");
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .effort(),
        Some("low"),
        "live provider_store stale re-check must prevent a pre-update run clone from reverting effort"
    );

    // Retire the Chariox run so the Starting NativeTui run is the current launch, then finish it
    // through `finish_provider_launch_success`: it must still not revert effort.
    let _ = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, chariox_run.id());
    let started_native = crate::app::StartedProviderLaunch {
        run: native_run,
        previous_active_run_id: None,
        older_launches: Vec::new(),
        focus_generation: 0,
        provider_credential_env: Default::default(),
    };
    runtime
        .owned
        .finish_provider_launch_success(&started_native, None)
        .expect("Starting NativeTui launch completion should succeed");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .effort(),
        Some("low"),
        "finishing a Starting NativeTui run after a mid-turn profile commit must not revert effort"
    );
}

#[tokio::test]
async fn persist_recovered_provider_session_updates_resume_state_atomically_without_toctou_overwrite(
) {
    let root = crate::test_support::TestWorktree::new("row894-recovered-session-toctou");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let request = root.session_request().with_agent_defaults(
        crate::session::SessionAgentDefaults::new("claude-p")
            .with_model("claude-sonnet-5-5")
            .with_effort("0"),
    );
    let (_app, runtime, _session_id, agent_id) =
        agent_config_runtime_in_worktree(config, owner, request).await;
    let stale_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();

    // Concurrently advance effort monotonically while `persist_recovered_provider_session` writes
    // discovered session IDs. Any TOCTOU read-modify-write of the whole profile reverts effort.
    let agent_store = runtime.owned.agent_store.clone();
    let writer_agent_id = agent_id.clone();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_for_writer = done.clone();
    let reverted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reverted_for_writer = reverted.clone();
    let final_seq = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let final_seq_for_writer = final_seq.clone();

    let writer = std::thread::spawn(move || {
        let mut seq = 0usize;
        while !done_for_writer.load(std::sync::atomic::Ordering::Acquire) || seq < 50 {
            let mut agents = agent_store.write();
            let current = agents.get_agent(&writer_agent_id).unwrap();
            let observed: usize = current
                .effort()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if observed < seq {
                reverted_for_writer.store(true, std::sync::atomic::Ordering::Release);
                break;
            }
            seq += 1;
            agents
                .update_agent_profile(&writer_agent_id, None, None, Some(Some(seq.to_string())))
                .unwrap();
            final_seq_for_writer.store(seq, std::sync::atomic::Ordering::Release);
            drop(agents);
            std::thread::yield_now();
        }
    });

    for idx in 0..80usize {
        if reverted.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        runtime
            .persist_recovered_provider_session(
                &stale_agent,
                "claude",
                &format!("claude-sess-toctou-{idx}"),
            )
            .expect("persisting recovered provider session should succeed");
    }
    done.store(true, std::sync::atomic::Ordering::Release);
    writer.join().expect("effort writer thread should finish");

    assert!(
        !reverted.load(std::sync::atomic::Ordering::Acquire),
        "persist_recovered_provider_session must not overwrite concurrent profile updates via TOCTOU"
    );
    let expected_effort = final_seq
        .load(std::sync::atomic::Ordering::Acquire)
        .to_string();
    let live = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(live.effort(), Some(expected_effort.as_str()));
    assert!(live.provider_resume_state().claude_session_id().is_some());

    // A mismatched (provider, account_profile) must also be skipped atomically without altering
    // the switched profile or its resume state.
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent_id,
            "codex",
            Some("gpt-6.1-sol".to_string()),
            Some("low".to_string()),
            Some("codex-other".to_string()),
            ProviderResumeState::default(),
        )
        .unwrap();
    runtime
        .persist_recovered_provider_session(&stale_agent, "claude", "claude-sess-mismatched")
        .expect("mismatched selection should be skipped cleanly");
    let switched = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    assert_eq!(switched.provider(), "codex");
    assert_eq!(switched.model(), Some("gpt-6.1-sol"));
    assert_eq!(switched.effort(), Some("low"));
    assert_eq!(switched.provider_account_profile(), "codex-other");
    assert_eq!(switched.provider_resume_state().claude_session_id(), None);
}

#[tokio::test(start_paused = true)]
async fn policy_reload_prefers_agent_effort_when_idle_run_is_settings_stale() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row894-policy-reload-stale-variant");
    let fake_claude = root.path().join("fake-claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").expect("fake claude should write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o700))
            .expect("fake claude should be executable");
    }
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let config = crate::config::DaemonConfig::for_tests();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let request = root.session_request().with_agent_defaults(
        crate::session::SessionAgentDefaults::new("claude-p")
            .with_model("claude-sonnet-5-5")
            .with_effort("low"),
    );
    let (_app, runtime, session_id, agent_id) =
        agent_config_runtime_in_worktree(config, owner, request).await;
    let account_id = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .unwrap()
        .provider_account_profile()
        .to_string();
    crate::test_support::authenticate_provider_account(
        &runtime.owned.provider_account_profiles,
        owner,
        "claude",
        &account_id,
    )
    .expect("claude account should authenticate");
    let environment = runtime
        .owned
        .provider_account_profiles
        .resolve_environment(owner, "claude", &account_id)
        .expect("claude account environment should resolve");
    let config_dir = environment
        .get("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated_env_test sets HOME"))
                .join(".claude")
        });
    std::fs::create_dir_all(&config_dir).expect("claude config dir should exist");
    std::fs::write(
        config_dir.join(".credentials.json"),
        br#"{"claudeAiOauth":{"refreshToken":"synthetic-fixture"}}"#,
    )
    .expect("synthetic claude credentials fixture should write");

    // Simulate an idle run originally launched with variant `high` that was later marked
    // `settings_stale` when the user changed effort to `low` (e.g. while a background command ran).
    let old_request = LaunchProviderRequest::new(
        &session_id,
        "claude",
        "claude-p",
        &account_id,
        "claude-sonnet-5-5",
    )
    .with_agent_id(&agent_id)
    .with_owner_user_id(owner)
    .with_variant(Some("high".to_string()));
    let mut old_run = RuntimeProviderRun::new(
        "run-row894-stale-reload",
        &old_request,
        stub_launch_result("row894-stale-reload"),
    );
    old_run.mark_running();
    old_run.mark_settings_stale();
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(old_run.clone());

    let outcome = runtime
        .reload_agent_provider_if_idle_for_reason(
            &session_id,
            &agent_id,
            &super::super::provider_reload::ProviderReloadReason::RuntimeToolCatalog,
        )
        .await
        .expect("idle policy reload should schedule relaunch");
    assert_eq!(
        outcome,
        super::super::provider_reload::ProviderReloadOutcome::Reloaded
    );

    // `spawn_provider_relaunch` retires the old run via `spawn_blocking` before registering its
    // 12s policy-relaunch sleep timer. Step virtual time alongside brief real yields so the
    // blocking retirement finishes and the 12s timer fires deterministically.
    let mut relaunched = None;
    for _ in 0..40 {
        tokio::task::yield_now().await;
        relaunched = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .find(|run| {
                run.agent_instance_id() == Some(agent_id.as_str()) && run.id() != old_run.id()
            });
        if relaunched.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
    }
    let relaunched = relaunched.expect("policy reload should launch a replacement run");
    assert_eq!(
        relaunched.variant(),
        Some("low"),
        "policy reload of a settings_stale run must use the agent's current effort instead of the stale run variant"
    );
    let _ = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&session_id, relaunched.id());
    let _ = runtime
        .finish_provider_process_retirement(relaunched.id())
        .await;
}
