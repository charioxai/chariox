//! MP-08 / MP-10: provider controls share kernel-owned account selection.
use super::*;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};

#[path = "model_resolution.rs"]
pub(crate) mod model_resolution;

#[tokio::test]
async fn provider_family_switch_stores_the_target_default_model_and_variant() {
    for source in ["codex", "claude-p", "opencode"] {
        for target in ["codex", "claude-p", "opencode"] {
            if source == target {
                continue;
            }
            let (app, runtime, session, agent) = agent_config_runtime().await;
            let registry = app.lock().await.provider_account_profile_registry();
            let owner = crate::session::DEFAULT_LOCAL_USER_ID;
            let source_profile = registry.create_managed(owner, source, "Source").unwrap();
            let target_profile = registry.create_managed(owner, target, "Target").unwrap();
            registry
                .set_default(owner, target, &target_profile.profile_id)
                .unwrap();
            model_resolution::seed_account_models(
                &app,
                owner,
                source,
                &source_profile.profile_id,
                &["source-model"],
            )
            .await;
            runtime
                .update_agent_profile(
                    &session,
                    &agent,
                    owner,
                    Some(source.into()),
                    Some(source_profile.profile_id.clone()),
                    Some("source-model".into()),
                    Some(Some("high".into())),
                )
                .await
                .unwrap();
            model_resolution::seed_account_catalog(&app, owner, target, &target_profile.profile_id)
                .await;
            let switched = runtime
                .update_agent_profile(
                    &session,
                    &agent,
                    owner,
                    Some(target.into()),
                    None,
                    None,
                    None,
                )
                .await
                .expect("provider-only control must resolve the target family");
            assert_eq!(switched.provider(), target);
            assert_eq!(
                switched.provider_account_profile(),
                target_profile.profile_id
            );
            let (model, effort) = model_resolution::default_selection(target);
            assert_eq!(switched.model(), Some(model), "{source} -> {target}");
            assert_eq!(switched.effort(), effort, "{source} -> {target}");
        }
    }
}

#[tokio::test]
async fn same_family_switch_keeps_pinned_account_model_and_effort() {
    let (app, runtime, session, agent) = agent_config_runtime().await;
    let registry = app.lock().await.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let pinned = registry.create_managed(owner, "claude", "Pinned").unwrap();
    model_resolution::seed_account_models(&app, owner, "claude-p", &pinned.profile_id, &["sonnet"])
        .await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("claude-p".into()),
            Some(pinned.profile_id.clone()),
            Some("sonnet".into()),
            Some(Some("high".into())),
        )
        .await
        .unwrap();
    let other = registry.create_managed(owner, "claude", "Other").unwrap();
    registry
        .set_default(owner, "claude", &other.profile_id)
        .unwrap();
    let switched = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("claude-headless".into()),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(switched.provider_account_profile(), pinned.profile_id);
    assert_eq!(switched.model(), Some("sonnet"));
    assert_eq!(switched.effort(), Some("high"));
}

#[tokio::test]
async fn provider_switch_validates_explicit_account_and_preserves_explicit_selection() {
    let (app, runtime, session, agent) = agent_config_runtime().await;
    let registry = app.lock().await.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let source = registry.create_managed(owner, "codex", "Source").unwrap();
    let target = registry
        .create_managed(owner, "opencode", "Target")
        .unwrap();
    model_resolution::seed_account_catalog(&app, owner, "codex", &source.profile_id).await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("codex".into()),
            Some(source.profile_id.clone()),
            Some("gpt-6.1-sol".into()),
            None,
        )
        .await
        .unwrap();
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("opencode".into()),
            Some(source.profile_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("an explicit wrong-family account must still be rejected");
    let unchanged = runtime.owned.agent_store.get_agent(&agent).unwrap();
    assert_eq!(unchanged.provider(), "codex");
    assert_eq!(unchanged.provider_account_profile(), source.profile_id);
    model_resolution::seed_account_models(
        &app,
        owner,
        "opencode",
        &target.profile_id,
        &["openai/gpt-6.1-sol"],
    )
    .await;
    let switched = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("opencode".into()),
            Some(target.profile_id.clone()),
            Some("openai/gpt-6.1-sol".into()),
            Some(Some("low".into())),
        )
        .await
        .unwrap();
    assert_eq!(switched.provider_account_profile(), target.profile_id);
    assert_eq!(switched.model(), Some("openai/gpt-6.1-sol"));
    assert_eq!(switched.effort(), Some("low"));
}

// MP-08 / MP-11: OpenCode's own window sends each prompt through the kernel, so its run takes
// another model in place, idle and during a turn. Everything else stays with the window, and so
// does everything of another provider's own window.
#[tokio::test]
async fn an_agent_in_opencodes_own_window_takes_another_model_in_place() {
    for (provider, busy, first, second) in [
        ("opencode", false, "made/one", "other/two"),
        ("opencode", true, "made/one", "other/two"),
        ("codex", false, "one", "two"),
    ] {
        let (app, runtime, session, agent) = agent_config_runtime().await;
        let registry = app.lock().await.provider_account_profile_registry();
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let account = registry.create_managed(owner, provider, "Own").unwrap();
        model_resolution::seed_account_models(
            &app,
            owner,
            provider,
            &account.profile_id,
            &[first, second],
        )
        .await;
        let choose = |provider: Option<&str>, account: Option<&str>, model: &str| {
            runtime.update_agent_profile(
                &session,
                &agent,
                owner,
                provider.map(str::to_string),
                account.map(str::to_string),
                Some(model.into()),
                Some(None),
            )
        };
        choose(Some(provider), Some(&account.profile_id), first)
            .await
            .unwrap();
        let launch =
            LaunchProviderRequest::new(&session, provider, provider, &account.profile_id, first)
                .with_agent_id(&agent)
                .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
        let mut run = RuntimeProviderRun::new(
            "own-window",
            &launch,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "own-window".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run);
        if busy {
            sync_active_prompt(&app, &session, &agent).await;
        }

        let chosen = choose(None, None, second).await;
        let run = runtime.owned.provider_store.get_run("own-window").unwrap();
        assert_eq!(run.state(), crate::provider::ProviderRunState::Running);
        if provider == "codex" {
            let refused = chosen.unwrap_err().to_string();
            assert!(refused.contains("provider-native TUI"), "{refused}");
            assert_eq!(run.model(), first);
            continue;
        }
        let chosen = chosen.unwrap();
        assert_eq!(chosen.model(), Some(second), "busy: {busy}");
        assert_eq!(run.model(), second, "busy: {busy}");
        // The next message, a queued one as well, goes to this run and its model.
        assert!(
            !crate::runtime::state::agent_settings_change::run_profile_is_stale_for_agent(
                &run, &chosen
            )
        );

        let other_account = choose(None, Some("default"), first).await;
        let refused = other_account.unwrap_err().to_string();
        assert!(refused.contains("provider-native TUI"), "{refused}");
    }
}
