//! MP-08 / MP-10 / MP-11: native confirmation before profile commit survives.
use super::*;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderPromptSignalBatch,
    ProviderResumeState, RuntimeProviderRun,
};

#[tokio::test]
async fn native_confirmation_survives_cases() {
    {
        eprintln!("case: native_confirmation_before_same_account_model_commit_survives");
        assert_native_confirmation_survives("model").await;
    }
    {
        eprintln!("case: native_confirmation_before_same_account_effort_commit_survives");
        assert_native_confirmation_survives("effort").await;
    }
    {
        eprintln!("case: native_confirmation_before_selection_only_account_pin_survives");
        assert_native_confirmation_survives("pin").await;
    }
}

async fn assert_native_confirmation_survives(change: &str) {
    for initial_session in [None, Some("initial-native-session")] {
        let root = crate::test_support::TestWorktree::new("profile-native-confirmation");
        let config = crate::config::DaemonConfig::for_tests();
        let (app, runtime, session, agent) = agent_config_runtime_in_worktree(
            config.clone(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            root.session_request(),
        )
        .await;
        super::seeded_catalog::seed_claude_aliases(&app, "claude-headless").await;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let account = runtime
            .owned
            .provider_account_profiles
            .get(owner, "claude", "default")
            .unwrap()
            .profile_id;
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_with_account_profile(
                &agent,
                "claude-headless",
                Some("haiku".into()),
                None,
                Some("default".into()),
                initial_session
                    .map(ProviderResumeState::from_claude_session_id)
                    .unwrap_or_default(),
            )
            .unwrap();
        let mut request = LaunchProviderRequest::new(
            &session,
            "claude",
            "claude-headless",
            &account,
            "claude-haiku-5-5",
        )
        .with_agent_id(&agent);
        crate::account_profile::bind_provider_account_authority(
            &mut request,
            owner.into(),
            "default".into(),
        );
        let mut run = RuntimeProviderRun::new(
            "current-native-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "metadata-only-profile-native-confirmation".into(),
                pty_target: None,
                pty_program: None,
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
        let confirming_app = Arc::clone(&app);
        let confirming_run = run.clone();
        // The actual profile writer has copied A (or no SID). Now the current
        // native run durably confirms B before that writer can retire it.
        super::super::super::agent_profile_owned_state::AFTER_PROFILE_VALIDATION.with(|gate| {
            *gate.borrow_mut() = Some(Box::new(move || {
                crate::app::persist_resolved_resume_state(
                    &mut confirming_app.try_lock().unwrap(),
                    &confirming_run,
                    &ProviderPromptSignalBatch {
                        resolved_resume_state: Some(ProviderResumeState::from_claude_session_id(
                            "confirmed-native-session",
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            }));
        });
        let updated = runtime
            .update_agent_profile(
                &session,
                &agent,
                owner,
                None,
                (change == "pin").then(|| account.clone()),
                (change == "model").then(|| "sonnet".into()),
                (change == "effort").then(|| Some("low".into())),
            )
            .await
            .unwrap();
        let retained_run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session, &agent);
        assert_eq!(retained_run.is_some(), change == "pin");
        if let Some(retained_run) = retained_run {
            assert_eq!(retained_run.id(), run.id());
        }
        assert_eq!(updated.provider_account_profile(), account);
        assert_eq!(
            updated.model(),
            Some(if change == "model" { "sonnet" } else { "haiku" })
        );
        assert_eq!(updated.effort(), (change == "effort").then_some("low"));
        assert_eq!(
            updated.provider_resume_state().claude_session_id(),
            Some("confirmed-native-session"),
            "{change} restored the stale validation snapshot {initial_session:?}"
        );
        let events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&agent, 100)
            .unwrap();
        let profile_event = events
            .iter()
            .rev()
            .find(|event| event.kind == "agent.updated")
            .unwrap();
        let durable: crate::agent::AgentInstance =
            serde_json::from_value(profile_event.payload["agent"].clone()).unwrap();
        assert_eq!(
            durable.provider_resume_state(),
            updated.provider_resume_state()
        );
        drop(runtime);
        drop(app);
        let restored = crate::test_support::bootstrap_after_test_owner_exit(config).await;
        let restored_agent = restored.agents().get_agent(&agent).unwrap();
        assert_eq!(
            restored_agent.provider_resume_state(),
            updated.provider_resume_state()
        );
        assert_eq!(restored_agent.model(), updated.model());
        assert_eq!(restored_agent.effort(), updated.effort());
        assert_eq!(restored_agent.provider_account_profile(), account);
    }
}

/// An account change sent while the agent's turn runs stays: the old process keeps reporting its
/// native identity until the turn boundary, and that report must not write its own account back.
#[tokio::test]
async fn a_running_process_output_never_writes_its_account_over_a_mid_turn_account_change() {
    let root = crate::test_support::TestWorktree::new("profile-mid-turn-account");
    let (app, runtime, session, agent) = agent_config_runtime_in_worktree(
        crate::config::DaemonConfig::for_tests(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        root.session_request(),
    )
    .await;
    super::seeded_catalog::seed_claude_aliases(&app, "claude-headless").await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let first = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", "default")
        .unwrap()
        .profile_id;
    let second = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Second")
        .unwrap()
        .profile_id;
    super::profile_selection::model_resolution::seed_account_models(
        &app,
        owner,
        "claude-headless",
        &second,
        &["haiku"],
    )
    .await;
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent,
            "claude-headless",
            Some("haiku".into()),
            None,
            Some(first.clone()),
            ProviderResumeState::from_claude_session_id("native-session"),
        )
        .unwrap();
    let mut request = LaunchProviderRequest::new(
        &session,
        "claude",
        "claude-headless",
        &first,
        "claude-haiku-5-5",
    )
    .with_agent_id(&agent);
    crate::account_profile::bind_provider_account_authority(
        &mut request,
        owner.into(),
        first.clone(),
    );
    let mut run = RuntimeProviderRun::new(
        "running-native-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "metadata-only-mid-turn-account".into(),
            pty_target: None,
            pty_program: None,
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
    sync_active_prompt(&app, &session, &agent).await;

    let updated = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            None,
            Some(second.clone()),
            None,
            None,
        )
        .await
        .expect("a running agent accepts an account change");
    assert_eq!(updated.provider_account_profile(), second);

    runtime
        .apply_owned_structured_output_batch(
            &session,
            run.id(),
            Vec::new(),
            ProviderPromptSignalBatch {
                resolved_resume_state: Some(ProviderResumeState::from_claude_session_id(
                    "native-session",
                )),
                ..Default::default()
            },
        )
        .await
        .expect("the running process's output is applied");

    let after = runtime.owned.agent_store.get_agent(&agent).unwrap();
    assert_eq!(
        after.provider_account_profile(),
        second,
        "the old process's output wrote its account back over the change"
    );
}

/// A -> B -> A while a turn runs: the switch back restores A's own conversation, but the turn
/// runs in B's. The next process starts A's, so the turn's request is repeated there and B's
/// conversation is never written over A's link.
#[tokio::test]
async fn row_463_a_mid_turn_switch_back_does_not_take_the_restored_link_for_the_running_one() {
    let root = crate::test_support::TestWorktree::new("profile-mid-turn-switch-back");
    let (app, runtime, session, agent) = agent_config_runtime_in_worktree(
        crate::config::DaemonConfig::for_tests(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        root.session_request(),
    )
    .await;
    super::seeded_catalog::seed_claude_aliases(&app, "claude-headless").await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let first = runtime
        .owned
        .provider_account_profiles
        .get(owner, "claude", "default")
        .unwrap()
        .profile_id;
    let second = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Second")
        .unwrap()
        .profile_id;
    let run_on = |account: &str, native_session: &str| {
        let mut request = LaunchProviderRequest::new(
            &session,
            "claude",
            "claude-headless",
            account,
            "claude-haiku-5-5",
        )
        .with_agent_id(&agent)
        .with_resume_state(ProviderResumeState::from_claude_session_id(native_session));
        crate::account_profile::bind_provider_account_authority(
            &mut request,
            owner.into(),
            account.to_string(),
        );
        let mut run = RuntimeProviderRun::new(
            format!("run-of-{native_session}"),
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "metadata-only-switch-back".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        run
    };

    // The agent left the first account's conversation and runs a turn on the second.
    let left_first = ProviderResumeState::from_claude_session_id("first-session")
        .after_profile_change(
            "claude-headless",
            &first,
            Some("haiku"),
            "claude-headless",
            &second,
            Some("haiku"),
        );
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile_with_account_profile(
            &agent,
            "claude-headless",
            Some("haiku".into()),
            None,
            Some(second.clone()),
            ProviderResumeState::from_claude_session_id("second-session")
                .with_preserved_remembered_sessions(&left_first),
        )
        .unwrap();
    let running = run_on(&second, "second-session");
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(running.clone());
    sync_active_prompt(&app, &session, &agent).await;
    let on_second = runtime.owned.agent_store.get_agent(&agent).unwrap();
    let continues = crate::runtime::state::agent_settings_swap_runtime::continues_native_session;
    assert!(continues(&on_second, &running), "its own turn goes on");

    let back = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            None,
            Some(first.clone()),
            None,
            None,
        )
        .await
        .expect("a running agent accepts an account change");

    assert_eq!(back.provider_account_profile(), first);
    assert_eq!(
        back.provider_resume_state().claude_session_id(),
        Some("first-session"),
        "the first account's link is restored"
    );
    assert_eq!(
        back.provider_resume_state()
            .remembered_session_id("claude", &second),
        Some("second-session")
    );
    assert!(
        !continues(&back, &running),
        "the restored conversation has not seen the running turn"
    );
    assert!(
        continues(&back, &run_on(&first, "first-session")),
        "a turn that ran on the first account all along goes on in its conversation"
    );
}
