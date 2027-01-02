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
            crate::runtime::state::ModelSource::Inherited,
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

fn row_2974_opencode_catalog(default_model: &str) -> OpenCodeProviderCatalog {
    OpenCodeProviderCatalog {
        all: vec![provider(
            "opencode",
            &[
                ("big-pickle", &[]),
                ("free-with-low", &["low", "high"]),
                ("free-with-medium-high", &["medium", "high"]),
            ],
        )],
        default: BTreeMap::from([("opencode".to_string(), default_model.to_string())]),
        connected: vec!["opencode".to_string()],
    }
}

async fn seed_row_2974_catalog(
    app: &Arc<Mutex<DaemonApp>>,
    owner: &str,
    profile_id: &str,
    default_model: &str,
) {
    let projection = app.lock().await.provider_catalog_projection_store();
    let key = account_catalog_key(owner, "opencode", profile_id);
    projection.update_scoped(&key, row_2974_opencode_catalog(default_model));
}

async fn seed_row_2974_opencode_account(
    app: &Arc<Mutex<DaemonApp>>,
    owner: &str,
    default_model: &str,
) -> String {
    let registry = app.lock().await.provider_account_profile_registry();
    let profile = registry
        .create_managed(owner, "opencode", "OpenCode")
        .unwrap();
    registry
        .set_default(owner, "opencode", &profile.profile_id)
        .unwrap();
    seed_row_2974_catalog(app, owner, &profile.profile_id, default_model).await;
    profile.profile_id
}

/// Row 2974: a new Room inheriting kernel preset effort (`providers.effort = "low"`) must not
/// carry that effort onto a model that does not support it (`opencode/big-pickle`, no variants),
/// and switching a Room to a variantless model without naming effort must clear stale
/// `providers.effort` in config.toml.
#[tokio::test]
async fn row_2974_new_room_preset_effort_falls_back_to_model_default_on_first_prompt() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-room-preset-effort");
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
    let profile_id = seed_row_2974_opencode_account(&app, owner, "big-pickle").await;

    // Persist kernel presets: provider=opencode, effort=low, no pinned model.
    for (path, value) in [
        ("providers.default", "opencode"),
        ("providers.effort", "low"),
    ] {
        dispatch_local_command(
            &router,
            crate::local::LocalDaemonRequest::SetUserConfigValue(
                crate::local::SetUserConfigValueRequest {
                    path: path.to_string(),
                    value: value.to_string(),
                },
            ),
        )
        .await
        .unwrap();
    }
    // `providers.*` config writes invalidate the catalog cache; re-seed the warm OpenCode catalog.
    seed_row_2974_catalog(&app, owner, &profile_id, "big-pickle").await;

    // Plain new Room takes the kernel presets (effort = "low").
    let crate::local::LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("plain Room creation should succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(agent.provider(), "opencode");

    // First-prompt resolution resolves default model `opencode/big-pickle` (no variants) and must
    // drop the unsupported preset effort without any interaction card or warning notice.
    let runtime = owned_runtime_state(&app).await;
    runtime
        .resolve_prompt_agent_selection(session.id(), agent.id())
        .await
        .expect("first-prompt selection should succeed");
    let resolved = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == agent.id())
        .expect("resolved agent");
    assert_eq!(resolved.model(), Some("opencode/big-pickle"));
    assert_eq!(
        resolved.effort(),
        None,
        "Room preset effort unsupported by opencode/big-pickle must fall back to model default (None)"
    );
    assert!(
        app.lock()
            .await
            .sessions()
            .get_session(session.id())
            .unwrap()
            .active_interactions()
            .is_empty(),
        "must not raise a card"
    );

    // Explicit Room switching to opencode/big-pickle without naming effort must preserve the
    // user's saved `providers.effort` preference rather than wiping it globally.
    let _ = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id.clone()),
                    effort: Some("low".to_string()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/free-with-low")
                }),
        ),
    )
    .await
    .unwrap();
    seed_row_2974_catalog(&app, owner, &profile_id, "big-pickle").await;
    let crate::local::LocalDaemonResponse::SessionCreated {
        agent: Some(pickle_room_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/big-pickle")
                }),
        ),
    )
    .await
    .unwrap()
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(pickle_room_agent.model(), Some("opencode/big-pickle"));
    assert_eq!(pickle_room_agent.effort(), None);
    let crate::local::LocalDaemonResponse::UserConfig { config, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::GetUserConfig(crate::local::GetUserConfigRequest),
    )
    .await
    .unwrap() else {
        panic!("expected UserConfig");
    };
    assert_eq!(
        config.providers.effort.as_deref(),
        Some("low"),
        "creating one Room on a variantless model without effort must not wipe stored providers.effort"
    );
}

/// Row 2974: adding an agent (`SpawnAgent` / `SpawnAgents`) in a Room whose preset effort is
/// `"low"` with a model that does not know `"low"` (`opencode/big-pickle` or
/// `opencode/free-with-medium-high`) and no explicit effort must use that model's default instead
/// of carrying over `"low"`.
#[tokio::test]
async fn row_2974_spawn_agent_in_room_with_preset_effort_uses_model_default() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-spawn-agent-preset-effort");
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
    let profile_id = seed_row_2974_opencode_account(&app, owner, "free-with-low").await;

    let crate::local::LocalDaemonResponse::SessionCreated { session, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id.clone()),
                    effort: Some("low".to_string()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/free-with-low")
                }),
        ),
    )
    .await
    .unwrap() else {
        panic!("expected SessionCreated");
    };
    seed_row_2974_catalog(&app, owner, &profile_id, "free-with-low").await;

    let spawn_with_model = |alias: &str, model: &str| {
        crate::local::LocalDaemonRequest::SpawnAgent(crate::local::SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: Some(profile_id.clone()),
            session_id: session.id().to_string(),
            alias: Some(alias.to_string()),
            provider: Some("opencode".to_string()),
            model: Some(model.to_string()),
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: Some(worktree.path().display().to_string()),
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        })
    };

    // 1. Variantless model (`opencode/big-pickle`): drops inherited `"low"` -> `None`.
    let crate::local::LocalDaemonResponse::AgentSpawned { agent: pickle, .. } =
        dispatch_local_command(&router, spawn_with_model("pickle", "opencode/big-pickle"))
            .await
            .unwrap()
    else {
        panic!("expected AgentSpawned");
    };
    assert_eq!(pickle.model(), Some("opencode/big-pickle"));
    assert_eq!(
        pickle.effort(),
        None,
        "opencode/big-pickle has no variants and must not inherit Room preset effort `low`"
    );

    // 2. Model without `"low"` (`medium`/`high` only): uses its own default (`high`).
    let crate::local::LocalDaemonResponse::AgentSpawned {
        agent: med_high, ..
    } = dispatch_local_command(
        &router,
        spawn_with_model("med-high", "opencode/free-with-medium-high"),
    )
    .await
    .unwrap()
    else {
        panic!("expected AgentSpawned");
    };
    assert_eq!(med_high.model(), Some("opencode/free-with-medium-high"));
    assert_eq!(med_high.effort(), Some("high"));

    // 3. Model that DOES support `"low"`: preserves inherited `"low"`.
    let crate::local::LocalDaemonResponse::AgentSpawned {
        agent: supported, ..
    } = dispatch_local_command(
        &router,
        spawn_with_model("supported", "opencode/free-with-low"),
    )
    .await
    .unwrap()
    else {
        panic!("expected AgentSpawned");
    };
    assert_eq!(supported.model(), Some("opencode/free-with-low"));
    assert_eq!(supported.effort(), Some("low"));

    // 4. Batch `SpawnAgents` also drops unsupported inherited `"low"` for `opencode/big-pickle`.
    let crate::local::LocalDaemonResponse::AgentsSpawned { agents, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::SpawnAgents(crate::local::SpawnAgentsRequest {
            no_subscribe: false,
            session_id: session.id().to_string(),
            agents: vec![crate::local::SpawnAgentsRequestItem {
                alias: Some("batch-pickle".to_string()),
                provider: Some("opencode".to_string()),
                account_profile: Some(profile_id),
                model: Some("opencode/big-pickle".to_string()),
                effort: None,
                service_tier: None,
                instructions: None,
                execution_mode: None,
                permission_level: None,
                worktree_id: Some(worktree.path().display().to_string()),
                kernel_ref: None,
                slice_ref: None,
                worktree_placement: None,
                metaagent: false,
                max_context_tokens: None,
            }],
        }),
    )
    .await
    .unwrap() else {
        panic!("expected AgentsSpawned");
    };
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].model(), Some("opencode/big-pickle"));
    assert_eq!(agents[0].effort(), None);
    assert!(app
        .lock()
        .await
        .sessions()
        .get_session(session.id())
        .unwrap()
        .active_interactions()
        .is_empty());
}

/// Row 2974: a helper started by an agent (`agent spawn` / `chariox.agents.run`) with a model
/// that does not know the parent's effort (`opencode/big-pickle`) and no `--effort` must use
/// the helper model's own default instead of inheriting the parent's `"low"`.
#[tokio::test]
async fn row_2974_helper_started_by_agent_with_preset_effort_uses_model_default() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-helper-preset-effort");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile_id = seed_row_2974_opencode_account(&app, owner, "free-with-low").await;

    let crate::local::LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(parent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id.clone()),
                    effort: Some("low".to_string()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/free-with-low")
                }),
        ),
    )
    .await
    .unwrap()
    else {
        panic!("expected SessionCreated");
    };
    seed_row_2974_catalog(&app, owner, &profile_id, "free-with-low").await;
    assert_eq!(parent.model(), Some("opencode/free-with-low"));
    assert_eq!(parent.effort(), Some("low"));

    // Register a running provider run + auth token for the parent agent so it can invoke the real
    // `agent spawn` runtime tool (the same path `chariox.agents.run` calls).
    let auth_token = "row-2974-parent-auth-token";
    let launch_req = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "opencode",
        "opencode",
        &profile_id,
        "opencode/free-with-low",
    )
    .with_agent_id(parent.id())
    .with_working_directory(worktree.path().to_path_buf());
    let mut parent_run = crate::provider::RuntimeProviderRun::new(
        "run-row2974-parent",
        &launch_req,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "row2974-parent".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: launch_req.working_directory.clone(),
            structured_endpoint: None,
        },
    );
    parent_run.set_runtime_mcp_auth_token(Some(auth_token.to_string()));
    parent_run.mark_running();
    {
        let mut locked = app.lock().await;
        locked.providers_mut().insert_run_for_test(parent_run);
        let attachment = crate::app::KernelSessionService::new(&mut locked)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "row-2974-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("client attach");
        let active = crate::session::PromptQueueItem::new(
            locked.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            parent.id(),
            "start helpers",
            crate::session::PromptStatus::Queued,
        );
        let prompt_id = match locked
            .prompt_owner_submit_prepared_prompt(session.id(), active, false)
            .expect("parent turn should become active")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            other => panic!("expected Started prompt: {other:?}"),
        };
        locked
            .durable_state_store()
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: session.owner_user_id().to_string(),
                room: session.id().to_string(),
                agent: parent.id().to_string(),
                prompt: prompt_id,
                run: Some("run-row2974-parent".to_string()),
                now: crate::session::unix_epoch_ms(),
            })
            .expect("parent lifecycle task");
    }

    // 1. Helper naming `opencode/big-pickle` with no `--effort` must get `effort: None`.
    let spawned_pickle = router
        .dispatch_authenticated_runtime_tool_call(
            auth_token,
            crate::transport::runtime_tools::META_RUN_COMMAND_TOOL,
            serde_json::json!({
                "command": "agent spawn helper-pickle --model opencode/big-pickle"
            }),
        )
        .await
        .expect("helper spawn command should dispatch");
    assert!(spawned_pickle.ok, "{:?}", spawned_pickle.payload);
    let helper_pickle = app
        .lock()
        .await
        .agents()
        .list_agents()
        .into_iter()
        .find(|a| a.alias() == Some("helper-pickle"))
        .expect("helper-pickle created");
    assert_eq!(helper_pickle.model(), Some("opencode/big-pickle"));
    assert_eq!(
        helper_pickle.effort(),
        None,
        "helper on opencode/big-pickle must not inherit unsupported parent effort `low`"
    );

    // 2. Helper naming `opencode/free-with-low` with no `--effort` keeps supported parent `"low"`.
    let spawned_low = router
        .dispatch_authenticated_runtime_tool_call(
            auth_token,
            crate::transport::runtime_tools::META_RUN_COMMAND_TOOL,
            serde_json::json!({
                "command": "agent spawn helper-low --model opencode/free-with-low"
            }),
        )
        .await
        .expect("helper spawn command should dispatch");
    assert!(spawned_low.ok, "{:?}", spawned_low.payload);
    let helper_low = app
        .lock()
        .await
        .agents()
        .list_agents()
        .into_iter()
        .find(|a| a.alias() == Some("helper-low"))
        .expect("helper-low created");
    assert_eq!(helper_low.model(), Some("opencode/free-with-low"));
    assert_eq!(helper_low.effort(), Some("low"));
    assert!(app
        .lock()
        .await
        .sessions()
        .get_session(session.id())
        .unwrap()
        .active_interactions()
        .is_empty());
}

/// Row 2974: an explicitly named `SpawnAgent.effort` (even when absent from the held catalog's
/// variants) must be preserved through first-prompt resolution, while an inherited preset effort
/// still adapts to the model's default effort.
#[tokio::test]
async fn row_2974_explicit_spawn_effort_is_preserved_across_first_prompt_resolution() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-explicit-effort-first-prompt");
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
    let profile_id = seed_row_2974_opencode_account(&app, owner, "free-with-low").await;

    let crate::local::LocalDaemonResponse::SessionCreated { session, .. } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id.clone()),
                    effort: Some("low".to_string()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/free-with-low")
                }),
        ),
    )
    .await
    .unwrap() else {
        panic!("expected SessionCreated");
    };
    seed_row_2974_catalog(&app, owner, &profile_id, "free-with-low").await;

    // Explicitly spawn with effort `"low"` on `opencode/free-with-medium-high` (catalog lists
    // medium/high only): must record `"low"` and keep `"low"` after first-prompt resolution.
    let crate::local::LocalDaemonResponse::AgentSpawned {
        agent: explicit_agent,
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::SpawnAgent(crate::local::SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: Some(profile_id.clone()),
            session_id: session.id().to_string(),
            alias: Some("explicit-low".to_string()),
            provider: Some("opencode".to_string()),
            model: Some("opencode/free-with-medium-high".to_string()),
            effort: Some("low".to_string()),
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: Some(worktree.path().display().to_string()),
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }),
    )
    .await
    .expect("explicit SpawnAgent with effort low must succeed")
    else {
        panic!("expected AgentSpawned");
    };
    assert_eq!(explicit_agent.effort(), Some("low"));
    assert!(!explicit_agent.effort_inherited());

    let runtime = owned_runtime_state(&app).await;
    runtime
        .resolve_prompt_agent_selection(session.id(), explicit_agent.id())
        .await
        .expect("first-prompt resolution must succeed for explicit effort");
    let after = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == explicit_agent.id())
        .expect("explicit agent still exists");
    assert_eq!(
        after.effort(),
        Some("low"),
        "explicit SpawnAgent.effort must not be overwritten on first prompt"
    );
}

/// Row 2974: a plain new Room seeded with BOTH a preset model (`opencode/big-pickle`) and an
/// unsupported preset effort (`"low"`) must mark `effort_inherited = true` via
/// `agent_request_from_session_defaults` and adapt to the model default (`None`) on the first
/// prompt; an explicitly named effort on Room creation must keep `effort_inherited = false` and
/// stay preserved.
#[tokio::test]
async fn row_2974_plain_room_with_preset_model_and_unsupported_preset_effort_adapts_while_named_effort_stays(
) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-preset-model-and-effort");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.user_config.providers.default = Some("opencode".to_string());
    config.user_config.providers.model = Some("opencode/big-pickle".to_string());
    config.user_config.providers.effort = Some("low".to_string());
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile_id = seed_row_2974_opencode_account(&app, owner, "big-pickle").await;

    // 1. Plain new Room (no explicit agent_defaults): inherits preset model + preset effort.
    let crate::local::LocalDaemonResponse::SessionCreated {
        session: plain_session,
        agent: Some(plain_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
    )
    .await
    .expect("plain CreateSession with preset model+effort must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(plain_agent.model(), Some("opencode/big-pickle"));
    assert_eq!(plain_agent.effort(), Some("low"));
    assert!(
        plain_agent.effort_inherited(),
        "plain Room seeded from config.providers.effort must mark effort_inherited = true"
    );

    // Seed catalog and run first-prompt resolution: unsupported inherited effort must drop to None.
    seed_row_2974_catalog(&app, owner, &profile_id, "big-pickle").await;
    let runtime = owned_runtime_state(&app).await;
    runtime
        .resolve_prompt_agent_selection(plain_session.id(), plain_agent.id())
        .await
        .expect("first-prompt selection should adapt inherited preset effort");
    let resolved_plain = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == plain_agent.id())
        .expect("resolved plain agent");
    assert_eq!(resolved_plain.model(), Some("opencode/big-pickle"));
    assert_eq!(
        resolved_plain.effort(),
        None,
        "preset model + unsupported preset effort in plain Room must adapt to model default"
    );
    assert!(!resolved_plain.effort_inherited());

    // 2. Room with explicitly named effort on the same variantless model keeps effort_inherited = false.
    let crate::local::LocalDaemonResponse::SessionCreated {
        session: named_session,
        agent: Some(named_agent),
        ..
    } = dispatch_local_command(
        &router,
        crate::local::LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    account_profile: Some(profile_id.clone()),
                    effort: Some("low".to_string()),
                    ..crate::session::SessionAgentDefaults::new("opencode")
                        .with_model("opencode/big-pickle")
                }),
        ),
    )
    .await
    .expect("explicit CreateSession with named effort must succeed")
    else {
        panic!("expected SessionCreated");
    };
    assert_eq!(named_agent.effort(), Some("low"));
    assert!(!named_agent.effort_inherited());
    seed_row_2974_catalog(&app, owner, &profile_id, "big-pickle").await;
    runtime
        .resolve_prompt_agent_selection(named_session.id(), named_agent.id())
        .await
        .expect("first-prompt selection must keep explicitly named effort");
    let resolved_named = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == named_agent.id())
        .expect("resolved named agent");
    assert_eq!(
        resolved_named.effort(),
        Some("low"),
        "explicitly named effort at Room creation must be preserved across first prompt"
    );
}

/// Row 2974: `effort_inherited` survives a kernel restart before the first prompt so a plain Room
/// still adapts its unsupported preset effort after restart while a named effort stays preserved.
#[tokio::test]
async fn row_2974_preset_model_and_unsupported_preset_effort_survives_restart_before_first_prompt()
{
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-restart-before-first-prompt");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.user_config.providers.default = Some("opencode".to_string());
    config.user_config.providers.model = Some("opencode/big-pickle".to_string());
    config.user_config.providers.effort = Some("low".to_string());

    let (owner, profile_id, plain_sid, plain_aid, named_sid, named_aid) = {
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_string();
        let profile_id = seed_row_2974_opencode_account(&app, &owner, "big-pickle").await;

        let crate::local::LocalDaemonResponse::SessionCreated {
            session: plain_session,
            agent: Some(plain_agent),
            ..
        } = dispatch_local_command(
            &router,
            crate::local::LocalDaemonRequest::CreateSession(worktree.session_request()),
        )
        .await
        .expect("plain CreateSession must succeed")
        else {
            panic!("expected SessionCreated");
        };
        assert!(plain_agent.effort_inherited());

        let crate::local::LocalDaemonResponse::SessionCreated {
            session: named_session,
            agent: Some(named_agent),
            ..
        } = dispatch_local_command(
            &router,
            crate::local::LocalDaemonRequest::CreateSession(
                worktree.session_request().with_agent_defaults(
                    crate::session::SessionAgentDefaults {
                        account_profile: Some(profile_id.clone()),
                        effort: Some("low".to_string()),
                        ..crate::session::SessionAgentDefaults::new("opencode")
                            .with_model("opencode/big-pickle")
                    },
                ),
            ),
        )
        .await
        .expect("named CreateSession must succeed")
        else {
            panic!("expected SessionCreated");
        };
        assert!(!named_agent.effort_inherited());

        (
            owner,
            profile_id,
            plain_session.id().to_string(),
            plain_agent.id().to_string(),
            named_session.id().to_string(),
            named_agent.id().to_string(),
        )
    };

    // Restart kernel cleanly before any prompt is sent.
    let restarted = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let app = Arc::new(Mutex::new(restarted));
    seed_row_2974_catalog(&app, &owner, &profile_id, "big-pickle").await;
    let runtime = owned_runtime_state(&app).await;

    let restored_plain = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == plain_aid)
        .expect("plain agent restored");
    assert!(
        restored_plain.effort_inherited(),
        "effort_inherited must survive kernel restart before first prompt"
    );
    let restored_named = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == named_aid)
        .expect("named agent restored");
    assert!(!restored_named.effort_inherited());

    runtime
        .resolve_prompt_agent_selection(&plain_sid, &plain_aid)
        .await
        .expect("restarted plain agent must adapt inherited effort");
    runtime
        .resolve_prompt_agent_selection(&named_sid, &named_aid)
        .await
        .expect("restarted named agent must keep explicit effort");

    let after_plain = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == plain_aid)
        .expect("after plain agent");
    let after_named = runtime
        .list_agents()
        .into_iter()
        .find(|a| a.id() == named_aid)
        .expect("after named agent");
    assert_eq!(after_plain.effort(), None);
    assert_eq!(after_named.effort(), Some("low"));
}

/// Row 2974: remote leased spawn (`SpawnLeasedAgent` -> `create_relay_leased_agent`) adapts an
/// inherited unsupported effort (`effort_inherited = Some(true)`) to the worker model's default
/// while preserving an explicit effort (`effort_inherited = None`).
#[tokio::test]
async fn row_2974_remote_leased_spawn_adapts_inherited_effort_and_preserves_explicit_effort() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("row-2974-remote-leased-effort");
    let _opencode_bin = EnvVarGuard::set(
        "CHARIOX_OPENCODE_BIN",
        worktree.path().join("no-such-opencode"),
    );
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.accept_remote_leases = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profile_id = seed_row_2974_opencode_account(&app, owner, "big-pickle").await;
    seed_row_2974_catalog(&app, owner, &profile_id, "big-pickle").await;

    let runtime = owned_runtime_state(&app).await;
    let lease = runtime
        .create_relay_execution_lease(
            "home-kernel-2974",
            "home-session-2974",
            "remote-agent-2974",
            false,
            owner,
        )
        .await
        .expect("create execution lease");
    let lease_id = lease.id;
    // 1. Inherited unsupported effort on remote leased spawn adapts to model default (None).
    let leased_inherited = runtime
        .create_relay_leased_agent(
            &lease_id,
            "opencode",
            &profile_id,
            Some("opencode/big-pickle".to_string()),
            Some("low".to_string()),
            Some(true),
            None,
            None,
            None,
            None,
            None,
            Some(worktree.path().display().to_string()),
            None,
        )
        .await
        .expect("leased spawn with inherited unsupported effort must succeed");
    assert_eq!(
        leased_inherited.model.as_deref(),
        Some("opencode/big-pickle")
    );
    assert_eq!(
        leased_inherited.effort, None,
        "remote leased spawn with effort_inherited = Some(true) must adapt unsupported effort"
    );

    // 2. Explicit effort on remote leased spawn (`effort_inherited = None`) is preserved.
    let leased_explicit = runtime
        .create_relay_leased_agent(
            &lease_id,
            "opencode",
            &profile_id,
            Some("opencode/big-pickle".to_string()),
            Some("low".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(worktree.path().display().to_string()),
            None,
        )
        .await
        .expect("leased spawn with explicit effort must succeed");
    assert_eq!(
        leased_explicit.model.as_deref(),
        Some("opencode/big-pickle")
    );
    assert_eq!(
        leased_explicit.effort.as_deref(),
        Some("low"),
        "remote leased spawn with explicit effort must preserve it"
    );
}
