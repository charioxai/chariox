// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An agent always stores a concrete model and variant, chosen from its account's catalog.
use super::*;
use crate::provider::{OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel};
use std::collections::BTreeMap;

fn model(id: &str, variants: &[&str]) -> OpenCodeProviderModel {
    OpenCodeProviderModel {
        id: id.to_string(),
        name: id.to_string(),
        status: "active".to_string(),
        aliases: Vec::new(),
        limit: None,
        variants: variants
            .iter()
            .map(|variant| (variant.to_string(), serde_json::json!({})))
            .collect(),
        service_tiers: Vec::new(),
        default_service_tier: None,
    }
}

fn provider(id: &str, models: &[(&str, &[&str])]) -> OpenCodeProviderInfo {
    OpenCodeProviderInfo {
        id: id.to_string(),
        name: id.to_string(),
        remote_machine_aliases: Vec::new(),
        models: models
            .iter()
            .map(|(model_id, variants)| (model_id.to_string(), model(model_id, variants)))
            .collect(),
    }
}

/// What a switch to the provider must store with `catalog_for`'s default, and the variant.
pub(super) fn default_selection(provider: &str) -> (&'static str, Option<&'static str>) {
    match provider {
        "codex" => ("gpt-6.1-sol", Some("high")),
        "claude-p" | "claude-headless" => ("claude-sonnet-5-5", Some("high")),
        _ => ("opencode-go/kimi", None),
    }
}

fn catalog_for(provider_name: &str) -> OpenCodeProviderCatalog {
    match provider_name {
        "codex" => OpenCodeProviderCatalog {
            all: vec![provider(
                "codex",
                &[
                    ("gpt-6-luna", &["low", "medium"]),
                    ("gpt-6.1-sol", &["low", "medium", "high"]),
                ],
            )],
            default: BTreeMap::from([("codex".to_string(), "gpt-6.1-sol".to_string())]),
            connected: vec!["codex".to_string()],
        },
        "claude-p" | "claude-headless" => OpenCodeProviderCatalog {
            all: vec![provider(
                provider_name,
                &[
                    ("claude-haiku-5-5", &["low"]),
                    ("claude-sonnet-5-5", &["low", "high"]),
                ],
            )],
            default: BTreeMap::from([(provider_name.to_string(), "claude-sonnet-5-5".to_string())]),
            connected: vec![provider_name.to_string()],
        },
        _ => OpenCodeProviderCatalog {
            all: vec![provider("opencode-go", &[("kimi", &[]), ("glm", &[])])],
            default: BTreeMap::from([("opencode-go".to_string(), "kimi".to_string())]),
            connected: vec!["opencode-go".to_string()],
        },
    }
}

/// Puts the catalog the kernel would read for the account into the projection, as a live read does.
pub(super) async fn seed_account_catalog(
    app: &Arc<Mutex<DaemonApp>>,
    owner: &str,
    provider_name: &str,
    profile_id: &str,
) {
    seed_account_models(app, owner, provider_name, profile_id, &[]).await;
}

/// The same, with `extra` models listed too: the ones a fixture runs an agent on.
pub(crate) async fn seed_account_models(
    app: &Arc<Mutex<DaemonApp>>,
    owner: &str,
    provider_name: &str,
    profile_id: &str,
    extra: &[&str],
) {
    let family = crate::provider::canonical_provider_family(provider_name).unwrap();
    let request = crate::local::GetProviderCatalogRequest {
        provider: Some(provider_name.to_string()),
        account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
        ..Default::default()
    };
    let key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(owner, &request);
    let mut catalog = catalog_for(provider_name);
    for id in extra {
        match id.split_once('/') {
            // OpenCode lists a model under its backend: `backend/model`.
            Some((backend, model_id)) => {
                catalog
                    .all
                    .push(provider(backend, &[(model_id, &["low", "high"])]));
                catalog.connected.push(backend.to_string());
            }
            None => {
                for info in &mut catalog.all {
                    info.models
                        .insert(id.to_string(), model(id, &["low", "high"]));
                }
            }
        }
    }
    app.lock()
        .await
        .provider_catalog_projection_store()
        .update_scoped(&key, catalog);
}

#[tokio::test]
async fn an_account_switch_keeps_the_model_the_new_account_offers() {
    let (app, runtime, session, agent) = agent_config_runtime().await;
    let registry = app.lock().await.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let first = registry.create_managed(owner, "codex", "First").unwrap();
    let second = registry.create_managed(owner, "codex", "Second").unwrap();
    seed_account_catalog(&app, owner, "codex", &first.profile_id).await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("codex".into()),
            Some(first.profile_id.clone()),
            Some("gpt-6-luna".into()),
            Some(Some("medium".into())),
        )
        .await
        .unwrap();
    seed_account_catalog(&app, owner, "codex", &second.profile_id).await;
    let switched = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("codex".into()),
            Some(second.profile_id.clone()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(switched.provider_account_profile(), second.profile_id);
    assert_eq!(switched.model(), Some("gpt-6-luna"));
    assert_eq!(switched.effort(), Some("medium"));
}

#[tokio::test]
async fn an_account_switch_replaces_a_model_the_new_account_lacks() {
    let (app, runtime, session, agent) = agent_config_runtime().await;
    let registry = app.lock().await.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let first = registry.create_managed(owner, "codex", "First").unwrap();
    let second = registry.create_managed(owner, "codex", "Second").unwrap();
    seed_account_models(&app, owner, "codex", &first.profile_id, &["retired-model"]).await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("codex".into()),
            Some(first.profile_id.clone()),
            Some("retired-model".into()),
            Some(Some("low".into())),
        )
        .await
        .unwrap();
    seed_account_catalog(&app, owner, "codex", &second.profile_id).await;
    let switched = runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            Some("codex".into()),
            Some(second.profile_id.clone()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(switched.model(), Some("gpt-6.1-sol"));
    assert_eq!(switched.effort(), Some("low"));
}

#[tokio::test]
async fn a_new_agent_and_a_new_room_get_the_account_default() {
    let (app, runtime, _session, _agent) = agent_config_runtime().await;
    let registry = app.lock().await.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = registry.create_managed(owner, "claude", "Work").unwrap();
    seed_account_catalog(&app, owner, "claude-p", &profile.profile_id).await;
    let (model, effort, service_tier) = runtime
        .resolve_new_agent_selection(
            owner,
            "claude-p",
            Some(&profile.profile_id),
            None,
            crate::runtime::state::ModelSource::Kept,
            None,
            None,
            crate::runtime::state::ModelSource::Inherited,
        )
        .await
        .unwrap();
    assert_eq!(model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(effort.as_deref(), Some("high"));
    assert_eq!(service_tier, None);

    registry
        .set_default(owner, "claude", &profile.profile_id)
        .unwrap();
    seed_account_catalog(&app, owner, "claude-p", &profile.profile_id).await;
    let defaults = runtime
        .resolve_new_session_defaults(
            owner,
            Some(crate::session::SessionAgentDefaults {
                provider: "claude-p".into(),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(defaults.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(defaults.effort.as_deref(), Some("high"));
}

/// The stable account a stored `default` selector stands for; catalogs are read under that id.
async fn registry_account(app: &Arc<Mutex<DaemonApp>>, owner: &str, selector: &str) -> String {
    app.lock()
        .await
        .provider_account_profile_registry()
        .get(owner, "codex", selector)
        .expect("stored agent account")
        .profile_id
}

async fn stored_codex_agent_without_model(
) -> (Arc<Mutex<DaemonApp>>, KernelRuntimeState, String, String) {
    let request = crate::session::CreateSessionRequest::new("workspace-1", "worktree-1")
        .with_agent_defaults(crate::session::SessionAgentDefaults {
            provider: "codex".into(),
            ..Default::default()
        });
    agent_config_runtime_in_worktree(
        crate::config::DaemonConfig::for_tests(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        request,
    )
    .await
}

#[tokio::test]
async fn start_up_gives_a_stored_agent_without_model_its_account_default() {
    let (app, runtime, _session, agent) = stored_codex_agent_without_model().await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let stored = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent)
        .unwrap();
    assert!(stored.model().is_none() && stored.effort().is_none());
    let account = registry_account(&app, owner, stored.provider_account_profile()).await;
    seed_account_catalog(&app, owner, "codex", &account).await;

    runtime.resolve_stored_agent_models().await;

    let resolved = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent)
        .unwrap();
    assert_eq!(resolved.model(), Some("gpt-6.1-sol"));
    assert_eq!(resolved.effort(), Some("high"));
    assert!(runtime.agents_missing_model_choice().is_empty());
}

#[tokio::test]
async fn start_up_leaves_an_agent_that_already_has_model_and_variant_as_it_is() {
    let (app, runtime, session, agent) = stored_codex_agent_without_model().await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let stored = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent)
        .unwrap();
    let account = registry_account(&app, owner, stored.provider_account_profile()).await;
    seed_account_models(&app, owner, "codex", &account, &["retired-model"]).await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            owner,
            None,
            None,
            Some("retired-model".into()),
            Some(Some("low".into())),
        )
        .await
        .unwrap();
    assert!(runtime.agents_missing_model_choice().is_empty());

    runtime.resolve_stored_agent_models().await;

    let kept = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent)
        .unwrap();
    assert_eq!(kept.model(), Some("retired-model"));
    assert_eq!(kept.effort(), Some("low"));
}

// MP-08 / MP-10: a model whose catalog entry has no variants is complete, so a restart neither
// rewrites the agent nor retires the workflow copies that were made from it.
#[tokio::test]
async fn start_up_keeps_a_variantless_model_and_the_workflow_copies_made_from_it() {
    let request = crate::session::CreateSessionRequest::new("workspace-1", "worktree-1")
        .with_agent_defaults(crate::session::SessionAgentDefaults {
            provider: "claude-p".into(),
            ..Default::default()
        });
    let (app, runtime, session, agent) = agent_config_runtime_in_worktree(
        crate::config::DaemonConfig::for_tests(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        request,
    )
    .await;
    super::seeded_catalog::seed_claude_aliases(&app, "claude-p").await;
    runtime
        .update_agent_profile(
            &session,
            &agent,
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            None,
            Some("haiku".into()),
            None,
        )
        .await
        .unwrap();
    let (workflow, revision) = {
        let mut store = runtime.owned.session_store.write();
        let workflow = store
            .create_workflow(&session, Some("review".into()))
            .unwrap();
        let node = store
            .add_workflow_node(&session, workflow.id(), &agent)
            .unwrap();
        let endpoint = store
            .create_workflow_endpoint(&session, workflow.id(), node.id(), Some("entry".into()))
            .unwrap();
        let workflow = store.resolve_workflow_ref(&session, workflow.id()).unwrap();
        let node_agents = workflow
            .nodes()
            .iter()
            .map(|node| (node.id().to_string(), node.agent_id().to_string()))
            .collect();
        store
            .register_workflow_runtime_instance(
                &session,
                crate::session::WorkflowEndpointRuntimeInstance::new(
                    "instance-copy",
                    workflow.id(),
                    endpoint.id(),
                    workflow.revision(),
                    2,
                    false,
                    node_agents,
                    "worktree-2",
                ),
            )
            .unwrap();
        (workflow.id().to_string(), workflow.revision())
    };
    let kept = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent)
        .unwrap();
    assert!(kept.model() == Some("haiku") && kept.effort().is_none());

    for _ in 0..2 {
        runtime.resolve_stored_agent_models().await;
    }

    let snapshot = runtime.owned.session_store.get_session(&session).unwrap();
    let after = snapshot.workflow(&workflow).unwrap();
    assert!(
        after.revision() == revision,
        "a restart bumped the workflow from revision {revision} to {}",
        after.revision()
    );
    let copy = snapshot.workflow_runtime_instance("instance-copy");
    assert!(
        copy.is_some_and(|copy| copy.workflow_revision() == revision),
        "the workflow copy was retired by a restart"
    );
}

struct EnvVarGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

async fn dispatch_local_command(
    router: &crate::runtime::router::CommandRouter,
    request: crate::local::LocalDaemonRequest,
) -> Result<crate::local::LocalDaemonResponse, crate::error::DaemonError> {
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        format!("model-resolution-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            "model-resolution",
        )
        .await;
    router.dispatch(command, request).await
}

fn account_catalog_key(owner: &str, provider: &str, profile_id: &str) -> String {
    let family = crate::provider::canonical_provider_family(provider).expect("provider family");
    crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        owner,
        &crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
            ..Default::default()
        },
    )
}

async fn wait_for_background_refresh_to_end(
    projection: &crate::runtime::projection::ProviderCatalogProjectionStore,
    key: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(generation) =
            projection.begin_refresh(key, crate::runtime::projection::FailureKept::No)
        {
            projection.finish_refresh(key, generation, None);
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background catalog discovery did not finish in time"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Row 715: Creating a Room never waits for cold provider CLI or network catalog discovery;
/// it creates the Room immediately and loads the account's model catalog in the background.
#[tokio::test]
async fn creating_a_room_never_waits_for_model_discovery_and_loads_catalog_in_background() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let worktree = crate::test_support::TestWorktree::new("row-715-create-session-bg");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Cold")
        .unwrap();
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "claude-p", &profile.profile_id);

    // Block catalog discovery for this account until CreateSession has returned.
    let discovering = projection.lock_load(&key).await;

    let response = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        dispatch_local_command(
            &router,
            crate::local::LocalDaemonRequest::CreateSession(
                worktree.session_request().with_agent_defaults(
                    crate::session::SessionAgentDefaults {
                        account_profile: Some(profile.profile_id.clone()),
                        ..crate::session::SessionAgentDefaults::new("claude-p")
                            .with_model("default")
                    },
                ),
            ),
        ),
    )
    .await
    .expect("CreateSession must return immediately without waiting on catalog discovery")
    .expect("CreateSession must succeed while catalog is cold");
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = response
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.provider(), "claude-p");
    assert_eq!(
        agent.model(),
        None,
        "placeholder \"default\" must not be stored as a literal model id"
    );

    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(config.providers.default.as_deref(), Some("claude-p"));
    assert_eq!(config.providers.model, None);

    // Release the load lock and confirm the background load kicked off by CreateSession finishes.
    drop(discovering);
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let seen = projection.change_sequence();
            if projection.cached_scoped(&key).is_some() {
                break;
            }
            projection.wait_for_change_after(seen).await;
        }
    })
    .await
    .expect("background catalog load triggered by CreateSession must populate the projection");
    wait_for_background_refresh_to_end(&projection, &key).await;
    assert!(
        projection
            .get_scoped(&key, std::time::Duration::from_secs(60))
            .is_some(),
        "background catalog load must land fresh, not overtaken by providers.* default persistence"
    );

    // Once the catalog is held, explicit invalid models are refused and omitted models resolve.
    let refused = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("claude-p").with_model("haiku-5-5")
                }),
        ),
    )
    .await
    .expect_err("explicit unknown model must be refused once the catalog is held");
    assert!(
        refused.to_string().contains("unknown model \"haiku-5-5\""),
        "{refused}"
    );

    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(second_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("claude-p")
                }),
        ),
    )
    .await
    .expect("second Room must resolve default model from the now-held catalog")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(second_agent.model(), Some("claude-sonnet-5-5"));
}

/// Row 715: Creating a Room still succeeds immediately when background catalog discovery fails
/// (for example when the provider CLI is missing or unreachable).
#[tokio::test]
async fn creating_a_room_succeeds_immediately_when_catalog_discovery_fails() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-715-create-session-failed-catalog");
    let _codex_bin = EnvVarGuard::set("CHARIOX_CODEX_BIN", worktree.path().join("no-such-codex"));
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "codex", "Broken")
        .unwrap();
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "codex", &profile.profile_id);

    let response = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("codex")
                }),
        ),
    )
    .await
    .expect("CreateSession must succeed even when catalog discovery will fail");
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = response
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.provider(), "codex");
    assert_eq!(agent.model(), None);

    wait_for_background_refresh_to_end(&projection, &key).await;
    assert!(
        projection.load_failure(&key).is_some(),
        "background discovery failure must be recorded asynchronously"
    );

    // Even after a recorded failure, creating a Room with an explicit model still succeeds
    // without blocking on the failing CLI.
    let response = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("codex").with_model("gpt-6-luna")
                }),
        ),
    )
    .await
    .expect("CreateSession with explicit model must not fail when catalog is unavailable");
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = response
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.model(), Some("gpt-6-luna"));

    wait_for_background_refresh_to_end(&projection, &key).await;
}

/// Row 715: Creating a Room with an OpenCode Go model does not block on the provider CLI.
#[tokio::test]
async fn creating_a_room_with_opencode_go_model_does_not_block_on_provider_cli() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-715-create-session-opencode-go");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "opencode", "Go")
        .unwrap();
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "opencode", &profile.profile_id);

    let response = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode-go/kimi")
                }),
        ),
    )
    .await
    .expect("CreateSession with OpenCode Go model must not block or fail on CLI");
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = response
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.provider(), "opencode");
    assert_eq!(agent.model(), Some("opencode-go/kimi"));

    wait_for_background_refresh_to_end(&projection, &key).await;
}

/// Row 715 (r2 P1): Switching providers with `model: "default"` on a cold catalog clears stale
/// cross-provider `providers.model` / `providers.effort` in `config.toml`, and config-seeded
/// defaults (`agent_defaults: None`) use `Source::Inherited` so any stale persisted model falls
/// back to the account default instead of failing Room creation.
#[tokio::test]
async fn switching_providers_with_default_model_on_cold_catalog_clears_stale_provider_defaults() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-715-switch-provider-cold");
    let _codex_bin = EnvVarGuard::set("CHARIOX_CODEX_BIN", worktree.path().join("no-such-codex"));
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let registry = app.lock().await.provider_account_profile_registry();
    let claude_profile = registry.create_managed(owner, "claude", "Claude").unwrap();
    let codex_profile = registry.create_managed(owner, "codex", "Codex").unwrap();
    registry
        .set_default(owner, "claude", &claude_profile.profile_id)
        .unwrap();
    registry
        .set_default(owner, "codex", &codex_profile.profile_id)
        .unwrap();
    seed_account_catalog(&app, owner, "claude-p", &claude_profile.profile_id).await;

    // Step 1: Create a Room on warm Claude with explicit model and effort so config.toml persists both.
    let _ = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(claude_profile.profile_id.clone()),
                    effort: Some("high".to_string()),
                    ..crate::session::SessionAgentDefaults::new("claude-p")
                        .with_model("claude-sonnet-5-5")
                }),
        ),
    )
    .await
    .expect("warm Claude Room must succeed");

    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(config.providers.default.as_deref(), Some("claude-p"));
    assert_eq!(config.providers.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(config.providers.effort.as_deref(), Some("high"));

    // Step 2: Switch to cold Codex with `model: Some("default")` and `effort: None`.
    let projection = app.lock().await.provider_catalog_projection_store();
    let codex_key = account_catalog_key(owner, "codex", &codex_profile.profile_id);
    let discovering = projection.lock_load(&codex_key).await;

    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(codex_profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("codex").with_model("default")
                }),
        ),
    )
    .await
    .expect("switching to cold Codex with model=\"default\" must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.provider(), "codex");
    assert_eq!(agent.model(), None);

    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(config.providers.default.as_deref(), Some("codex"));
    assert_eq!(
        config.providers.model, None,
        "switching providers with cold model=\"default\" must unset stale cross-provider providers.model"
    );
    assert_eq!(
        config.providers.effort, None,
        "switching providers without explicit effort must unset stale cross-provider providers.effort"
    );

    // Step 3: Subsequent CreateSession with `agent_defaults: None` while Codex is still cold
    // must not inherit Claude's stale model.
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(cold_default_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("default Room on cold Codex must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(cold_default_agent.provider(), "codex");
    assert_eq!(cold_default_agent.model(), None);

    // Step 4: Under Landing 18's plain-shell-session independence, a plain `CreateSession`
    // (`agent_defaults: None`) never consults provider catalogs or triggers background discovery
    // even when `providers.default` is configured (leaving model unset until first prompt/workflow
    // invoke), while an explicit provider selection on warm Codex resolves Codex's default model.
    drop(discovering);
    wait_for_background_refresh_to_end(&projection, &codex_key).await;
    seed_account_catalog(&app, owner, "codex", &codex_profile.profile_id).await;
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(plain_default_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("plain CreateSession must remain provider-catalog independent")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(plain_default_agent.provider(), "codex");
    assert_eq!(
        plain_default_agent.model(),
        None,
        "plain CreateSession must not eagerly read the held catalog"
    );

    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(explicit_warm_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(codex_profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("codex")
                }),
        ),
    )
    .await
    .expect("explicit Codex CreateSession on warm catalog must resolve account default")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(explicit_warm_agent.provider(), "codex");
    assert_eq!(explicit_warm_agent.model(), Some("gpt-6.1-sol"));

    // Step 5: Passing `model: Some("default")` on the same provider with a truly cold account
    // catalog clears any previously persisted `providers.model`.
    let _ = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::SetUserConfigValue(
            crate::local::SetUserConfigValueRequest {
                path: "providers.model".to_string(),
                value: "gpt-6-luna".to_string(),
            },
        ),
    )
    .await
    .unwrap();
    let codex_cold_profile = registry
        .create_managed(owner, "codex", "Codex Cold")
        .unwrap();
    let codex_cold_key = account_catalog_key(owner, "codex", &codex_cold_profile.profile_id);
    let discovering_again = projection.lock_load(&codex_cold_key).await;
    let _ = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(codex_cold_profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("codex").with_model("default")
                }),
        ),
    )
    .await
    .expect("same-provider cold model=\"default\" must succeed");
    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(
        config.providers.model, None,
        "explicit model=\"default\" resolving to None on cold catalog must unset providers.model"
    );
    drop(discovering_again);
    wait_for_background_refresh_to_end(&projection, &codex_cold_key).await;
}

#[tokio::test]
async fn plain_create_session_never_reads_empty_catalog_or_starts_background_discovery() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-715-plain-session-independent");
    let marker_path = worktree.path().join("codex-probe-ran");
    let fake_codex = worktree.path().join("fake-codex");
    std::fs::write(
        &fake_codex,
        format!("#!/bin/sh\necho ran > {}\nexit 1\n", marker_path.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _codex_bin = EnvVarGuard::set("CHARIOX_CODEX_BIN", &fake_codex);

    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let registry = app.lock().await.provider_account_profile_registry();
    let codex_profile = registry.create_managed(owner, "codex", "Codex").unwrap();
    registry
        .set_default(owner, "codex", &codex_profile.profile_id)
        .unwrap();
    let _ = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::SetUserConfigValue(
            crate::local::SetUserConfigValueRequest {
                path: "providers.default".to_string(),
                value: "codex".to_string(),
            },
        ),
    )
    .await
    .unwrap();

    // 1. Cold catalog + plain CreateSession (`agent_defaults: None`) must succeed without
    // spawning background provider discovery.
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(cold_plain_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("plain CreateSession on cold catalog must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(cold_plain_agent.provider(), "codex");
    assert_eq!(cold_plain_agent.model(), None);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !marker_path.exists(),
        "plain CreateSession must not trigger background provider CLI discovery"
    );

    // 2. Empty/unoffered held catalog + plain CreateSession must still succeed without
    // returning NoModelOffered.
    let projection = app.lock().await.provider_catalog_projection_store();
    let codex_key = account_catalog_key(owner, "codex", &codex_profile.profile_id);
    projection.update_scoped(
        &codex_key,
        OpenCodeProviderCatalog {
            all: Vec::new(),
            default: BTreeMap::new(),
            connected: Vec::new(),
        },
    );
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(empty_catalog_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("plain CreateSession with empty held catalog must not fail with NoModelOffered")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(empty_catalog_agent.provider(), "codex");
    assert_eq!(empty_catalog_agent.model(), None);
}

/// Row 2399: Creating a Room with an explicit model not in the account's catalog must discover
/// the cold catalog and refuse immediately rather than silently accepting the model.
#[tokio::test]
async fn row_2399_cold_create_session_refuses_explicit_unknown_model_after_discovering_catalog() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let worktree = crate::test_support::TestWorktree::new("row-2399-cold-create-session");
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Cold2399")
        .unwrap();

    // Catalog is cold (nothing seeded in projection): CreateSession with an explicit unknown
    // model must discover the catalog and refuse immediately, leaving no session or saved default.
    let refused = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("claude-p").with_model("haiku-5-5")
                }),
        ),
    )
    .await
    .expect_err("cold CreateSession with an explicit unknown model must be refused");
    assert!(
        refused.to_string().contains("unknown model \"haiku-5-5\""),
        "{refused}"
    );
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest),
    )
    .await
    .unwrap() else {
        panic!("expected SessionsListed");
    };
    assert!(
        sessions.is_empty(),
        "refused CreateSession must not create a Room"
    );
    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(config.providers.model, None);

    // A fresh cold account with a valid explicit model discovers the catalog and succeeds.
    let valid_profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "claude", "Cold2399Valid")
        .unwrap();
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(agent), ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(valid_profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("claude-p")
                        .with_model("claude-haiku-5-5")
                }),
        ),
    )
    .await
    .expect("cold CreateSession with a valid explicit model must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.model(), Some("claude-haiku-5-5"));
}

/// Row 2399: LaunchProviderRun must refuse an explicit model not in the account's catalog before
/// accepting the launch or starting a provider run.
#[tokio::test]
async fn row_2399_launch_provider_run_refuses_unknown_model_before_accepting_launch() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2399-launch-provider-run");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "opencode", "Opencode2399")
        .unwrap();

    let crate::local::LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                }),
        ),
    )
    .await
    .expect("valid opencode session must succeed")
    else {
        panic!("expected SessionCreated");
    };
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "opencode", &profile.profile_id);
    wait_for_background_refresh_to_end(&projection, &key).await;
    // Seed after CreateSession so providers.* persistence does not invalidate the cached catalog.
    seed_account_catalog(&app, owner, "opencode", &profile.profile_id).await;

    let refused = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::LaunchProviderRun(
            crate::local::LaunchProviderRunRequest {
                session_id: session.id().to_string(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "opencode".to_string(),
                provider: "opencode".to_string(),
                account_profile: profile.profile_id.clone(),
                model: "opencode/not-in-account-free".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_checkpoint_binding: None,
            },
        ),
    )
    .await
    .expect_err("LaunchProviderRun with an unknown model must be refused before accepting");
    assert!(
        refused
            .to_string()
            .contains("unknown model \"opencode/not-in-account-free\""),
        "{refused}"
    );
    assert!(
        app.lock()
            .await
            .providers()
            .get_latest_run_for_agent(session.id(), agent.id())
            .is_none(),
        "refused LaunchProviderRun must not create a provider run"
    );
}

/// Row 2399: An unstarted agent storing a model absent from its account's catalog must be refused
/// when validated for start or prompt resolution.
#[tokio::test]
async fn row_2399_unstarted_agent_with_unknown_model_is_refused_before_prompt() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2399-unstarted-agent");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "opencode", "Opencode2399Unstarted")
        .unwrap();

    // Room created while CLI was unavailable stores the requested model.
    let crate::local::LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/not-in-account-free")
                }),
        ),
    )
    .await
    .expect("CreateSession falls back when catalog CLI is unavailable")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.model(), Some("opencode/not-in-account-free"));

    // Once the account catalog is readable and does not offer that model, both start validation
    // and prompt selection refuse it immediately.
    seed_account_catalog(&app, owner, "opencode", &profile.profile_id).await;
    let runtime = owned_runtime_state(&app).await;
    let start_err = runtime
        .validate_unstarted_agent_model(&agent)
        .await
        .expect_err("unstarted agent with unoffered model must be refused");
    assert!(
        start_err
            .to_string()
            .contains("unknown model \"opencode/not-in-account-free\""),
        "{start_err}"
    );
    let prompt_err = runtime
        .resolve_prompt_agent_selection(session.id(), agent.id())
        .await
        .expect_err("resolve_prompt_agent_selection must refuse unstarted unoffered model");
    assert!(
        prompt_err
            .to_string()
            .contains("unknown model \"opencode/not-in-account-free\""),
        "{prompt_err}"
    );
}

/// Row 2399 (r2 P2): Reopening/reattaching an existing native provider run whose model was later
/// removed from the account's catalog preserves the unchanged `(provider, account, model)` and
/// reuses the run, while a genuinely new unknown model is still refused.
#[tokio::test]
async fn row_2399_launch_provider_run_reuses_existing_run_when_model_is_removed_from_catalog() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2399-reuse-removed-model");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile = app
        .lock()
        .await
        .provider_account_profile_registry()
        .create_managed(owner, "opencode", "Opencode2399Reuse")
        .unwrap();

    let crate::local::LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile.profile_id.clone()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode-go/kimi")
                }),
        ),
    )
    .await
    .expect("CreateSession should succeed")
    else {
        panic!("expected SessionCreated");
    };

    // Simulate an existing running native TUI provider run on opencode-go/kimi.
    let reopen_request = crate::local::LaunchProviderRunRequest {
        session_id: session.id().to_string(),
        agent_id: Some(agent.id().to_string()),
        adapter_key: "opencode".to_string(),
        provider: "opencode".to_string(),
        account_profile: profile.profile_id.clone(),
        model: "opencode-go/kimi".to_string(),
        variant: None,
        structured_endpoint: None,
        provider_session_id: None,
        native_tui: true,
        native_checkpoint_binding: None,
    };
    let runtime = owned_runtime_state(&app).await;
    let existing_req = runtime
        .prepare_provider_launch_request_with_vault(
            runtime
                .owned
                .launch_provider_request_from_local_request(reopen_request.clone()),
            "launch provider run",
        )
        .await
        .unwrap();
    let mut existing_run = crate::provider::RuntimeProviderRun::new(
        "run-row2399-existing-native",
        &existing_req,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "row2399-native".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: existing_req.working_directory.clone(),
            structured_endpoint: None,
        },
    );
    existing_run.mark_running();
    assert!(existing_req.matches_existing_run_selection(&existing_run));
    app.lock()
        .await
        .providers_mut()
        .insert_run_for_test(existing_run.clone());

    // Refresh the account catalog so opencode-go/kimi is no longer listed (only opencode-go/glm).
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "opencode", &profile.profile_id);
    wait_for_background_refresh_to_end(&projection, &key).await;
    projection.update_scoped(
        &key,
        OpenCodeProviderCatalog {
            all: vec![provider("opencode-go", &[("glm", &[])])],
            default: BTreeMap::from([("opencode-go".to_string(), "glm".to_string())]),
            connected: vec!["opencode-go".to_string()],
        },
    );

    // Reopening the native run with the unchanged (provider, account, model) must reuse it.
    let reused = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::LaunchProviderRun(reopen_request),
    )
    .await
    .expect("reopening an existing native run with unchanged withdrawn model must reuse it");
    let crate::local::LocalDaemonResponse::ProviderRunLaunched { provider_run } = reused else {
        panic!("expected ProviderRunLaunched reusing the existing run, got {reused:?}");
    };
    assert_eq!(provider_run.id(), "run-row2399-existing-native");

    // Switching to a genuinely new unknown model must still be refused.
    let refused = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::LaunchProviderRun(
            crate::local::LaunchProviderRunRequest {
                session_id: session.id().to_string(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "opencode".to_string(),
                provider: "opencode".to_string(),
                account_profile: profile.profile_id.clone(),
                model: "opencode/not-in-account-free".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: true,
                native_checkpoint_binding: None,
            },
        ),
    )
    .await
    .expect_err("a genuinely new unknown model must still be refused");
    assert!(
        refused
            .to_string()
            .contains("unknown model \"opencode/not-in-account-free\""),
        "{refused}"
    );
}
