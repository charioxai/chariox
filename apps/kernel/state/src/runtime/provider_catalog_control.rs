// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::provider_requests::{
    load_provider_catalog, load_provider_catalog_for, provider_command_catalogs_response,
    CatalogLoad, PROVIDER_CATALOG_CACHE_TTL,
};
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, FailureKept, ProviderCatalogProjectionStore,
};
use std::time::Instant;

pub async fn execute_provider_catalog_request(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::GetProviderCatalog(request) => {
            execute_get_provider_catalog_request(
                provider_catalog_projection,
                config_projection,
                account_profiles,
                owner_user_id,
                request,
            )
            .await
        }
        LocalDaemonRequest::GetClientCatalogSnapshot(request) => {
            super::client_catalog_revisions::catalog_snapshot(
                provider_catalog_projection,
                config_projection,
                account_profiles,
                owner_user_id,
                request,
            )
            .await
        }
        LocalDaemonRequest::GetClientCatalogRevisions(request) => {
            super::client_catalog_revisions::catalog_revisions(
                provider_catalog_projection,
                config_projection,
                account_profiles,
                owner_user_id,
                request,
            )
            .await
        }
        LocalDaemonRequest::GetProviderCommandCatalogs(_) => {
            execute_get_provider_command_catalogs_request()
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "provider catalog request",
            message: "unsupported provider catalog request".to_string(),
        }),
    }
}

pub async fn execute_get_provider_catalog_request(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let catalog = load_catalog(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        true,
    )
    .await?;
    Ok(LocalDaemonResponse::ProviderCatalog { catalog })
}

/// What a catalog read can honestly answer. `Revalidating` means the scope has no
/// kernel copy yet, the caller already holds one, and discovery runs in the
/// background; a change event follows when it ends.
pub enum CatalogRead {
    Loaded(crate::provider::OpenCodeProviderCatalog),
    LoadedStale(crate::provider::OpenCodeProviderCatalog),
    Revalidating,
}

// Both ordinary full reads and rare revision checks use the same scoped loader.
// A revision check reconciles stale provider metadata before comparing hashes;
// the client keeps its stored catalog visible while that work runs.
pub async fn load_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
) -> Result<crate::provider::OpenCodeProviderCatalog, DaemonError> {
    load_catalog_with_freshness(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        allow_stale,
    )
    .await
    .map(|(catalog, _)| catalog)
}

pub async fn load_catalog_with_freshness(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
) -> Result<(crate::provider::OpenCodeProviderCatalog, bool), DaemonError> {
    match read_catalog(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        allow_stale,
        false,
    )
    .await?
    {
        CatalogRead::Loaded(catalog) => Ok((catalog, false)),
        CatalogRead::LoadedStale(catalog) => Ok((catalog, true)),
        CatalogRead::Revalidating => {
            unreachable!("only a caller holding a catalog may be answered while revalidating")
        }
    }
}

/// What a caller that must not wait for model discovery can use now.
pub enum HeldCatalog {
    /// The list held for the scope, or a stale one where allowed.
    Held(crate::provider::OpenCodeProviderCatalog),
    /// No list yet; discovery runs in the background.
    Loading,
    /// The last completed discovery failed with this error; another one runs in the background.
    Failed(String),
}

/// Result of checking the in-memory catalog without starting background discovery.
pub struct HeldCatalogPeek {
    /// Fresh catalog, or stale catalog when `allow_stale` is true.
    pub catalog: Option<crate::provider::OpenCodeProviderCatalog>,
    /// True when the scope is cold or stale and should be refreshed in the background.
    pub needs_refresh: bool,
}

fn catalog_has_usable_connected_provider(
    catalog: &crate::provider::OpenCodeProviderCatalog,
) -> bool {
    catalog.connected.iter().any(|connected_id| {
        if connected_id == "dev-stub" {
            return false;
        }
        catalog
            .all
            .iter()
            .find(|provider| &provider.id == connected_id)
            .is_none_or(|provider| !provider.models.is_empty())
    })
}

fn cached_usable_stale_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    cache_key: &str,
    catalog_revision: &str,
    allow_stale: bool,
) -> Option<crate::provider::OpenCodeProviderCatalog> {
    if !allow_stale {
        return None;
    }
    // A provisional warmup catalog with no usable connected providers (`CatalogLoad::Warmup`
    // skips starting OpenCode's server before a client connects, and a `dev-stub` or 0-model
    // connected entry offers no model) must not be handed to a cold client as `LoadedStale`, or
    // the UI shows "No model" / "No accounts" before OpenCode's free models finish loading.
    provider_catalog_projection
        .cached_scoped_for_revision(cache_key, catalog_revision)
        .filter(catalog_has_usable_connected_provider)
}

/// Checks whether a fresh (or allowed stale) catalog is already held in memory without starting
/// background discovery yet.
pub fn peek_held_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: &crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
) -> HeldCatalogPeek {
    let cache_key = provider_catalog_cache_key(owner_user_id, request);
    let catalog_revision = provider_catalog_revision(account_profiles, request);
    if let Some(catalog) = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        PROVIDER_CATALOG_CACHE_TTL,
        &catalog_revision,
    ) {
        return HeldCatalogPeek {
            catalog: Some(catalog),
            needs_refresh: false,
        };
    }
    let stale = cached_usable_stale_catalog(
        provider_catalog_projection,
        &cache_key,
        &catalog_revision,
        allow_stale,
    );
    HeldCatalogPeek {
        catalog: stale,
        needs_refresh: true,
    }
}

/// The catalog for a caller that must not wait for model discovery: the one held for `request`,
/// or a stale one where `allow_stale`. Otherwise discovery starts in the background and the
/// answer says whether the last one failed.
pub fn held_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
) -> HeldCatalog {
    let cache_key = provider_catalog_cache_key(owner_user_id, &request);
    let catalog_revision = provider_catalog_revision(account_profiles, &request);
    if let Some(catalog) = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        PROVIDER_CATALOG_CACHE_TTL,
        &catalog_revision,
    ) {
        return HeldCatalog::Held(catalog);
    }
    let stale = cached_usable_stale_catalog(
        provider_catalog_projection,
        &cache_key,
        &catalog_revision,
        allow_stale,
    );
    let failure = provider_catalog_projection.load_failure(&cache_key);
    refresh_provider_catalog_in_background(
        provider_catalog_projection.clone(),
        config_projection.snapshot(),
        account_profiles.clone(),
        owner_user_id.to_string(),
        request,
        cache_key,
        FailureKept::ForAgentDiscovery,
    );
    match (stale, failure) {
        (Some(catalog), _) => HeldCatalog::Held(catalog),
        (None, Some(error)) => HeldCatalog::Failed(error),
        (None, None) => HeldCatalog::Loading,
    }
}

// Model discovery can take many seconds and must never hold back the account,
// command and revision sections of a snapshot the client could already render.
pub async fn read_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
    caller_holds_catalog: bool,
) -> Result<CatalogRead, DaemonError> {
    // Preserve the admitted caller for explicit replica references. Defaults
    // and home aliases are resolved per provider below the catalog loader.
    let owner_user_id = owner_user_id.to_string();
    let cache_key = provider_catalog_cache_key(&owner_user_id, &request);
    let catalog_revision = provider_catalog_revision(account_profiles, &request);
    if let Some(catalog) = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        PROVIDER_CATALOG_CACHE_TTL,
        &catalog_revision,
    ) {
        crate::logging::info_with_fields(
            "daemon.startup",
            "provider catalog cache hit",
            serde_json::json!({
                "provider_count": catalog.all.len(),
                "connected_provider_count": catalog.connected.len(),
            }),
        );
        return Ok(CatalogRead::Loaded(catalog));
    }
    let stale = cached_usable_stale_catalog(
        provider_catalog_projection,
        &cache_key,
        &catalog_revision,
        allow_stale,
    );
    if stale.is_some() || (allow_stale && caller_holds_catalog) {
        refresh_provider_catalog_in_background(
            provider_catalog_projection.clone(),
            config_projection.snapshot(),
            account_profiles.clone(),
            owner_user_id.clone(),
            request,
            cache_key,
            FailureKept::No,
        );
        return Ok(match stale {
            Some(catalog) => {
                crate::logging::info_with_fields(
                    "daemon.startup",
                    "serving stale provider catalog while refresh runs",
                    serde_json::json!({
                        "provider_count": catalog.all.len(),
                        "connected_provider_count": catalog.connected.len(),
                    }),
                );
                CatalogRead::LoadedStale(catalog)
            }
            None => CatalogRead::Revalidating,
        });
    }

    let _load_guard = provider_catalog_projection.lock_load(&cache_key).await;
    let catalog_revision = provider_catalog_revision(account_profiles, &request);
    // Another caller may have filled this scope while we waited.
    if let Some(catalog) = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        PROVIDER_CATALOG_CACHE_TTL,
        &catalog_revision,
    ) {
        return Ok(CatalogRead::Loaded(catalog));
    }
    let generation = provider_catalog_projection.invalidation_generation();
    let config = config_projection.snapshot();
    let registry = account_profiles.clone();
    let load_started = Instant::now();
    let load_owner = owner_user_id.clone();
    let catalog = crate::shutdown::spawn_blocking("provider catalog load", move || {
        load_provider_catalog(config, registry, load_owner, request)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "load provider catalog",
        message: error.to_string(),
    })
    .and_then(|loaded| loaded);
    // A waited read answers its own failure to its caller; only background discovery, which
    // runs for the scopes agents use, keeps a failure for a later deferred change.
    let catalog = catalog?;
    provider_catalog_projection.clear_load_failure(&cache_key);
    crate::logging::info_with_fields(
        "daemon.startup",
        "provider catalog loaded",
        serde_json::json!({
            "load_ms": load_started.elapsed().as_millis(),
            "owner_user_id": owner_user_id,
            "provider_count": catalog.all.len(),
            "connected_provider_count": catalog.connected.len(),
        }),
    );
    if !provider_catalog_projection.update_scoped_for_revision_if_generation(
        &cache_key,
        catalog.clone(),
        generation,
        Some(catalog_revision.clone()),
    ) {
        // An account change during discovery must not fail the read.
        provider_catalog_projection.update_scoped_stale_for_revision_if_absent(
            &cache_key,
            catalog.clone(),
            generation,
            Some(catalog_revision),
        );
    }
    Ok(CatalogRead::Loaded(catalog))
}

/// The kernel loads the default catalog before any client asks. It never starts
/// a provider server for a provider nobody asked about (OpenCode's free models
/// need one even signed out), so the copy is provisional: clients are answered
/// from it at once and the first client read revalidates it.
pub async fn warm_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
) -> Result<(), DaemonError> {
    let cache_key = provider_catalog_cache_key(owner_user_id, &request);
    let _load_guard = provider_catalog_projection.lock_load(&cache_key).await;
    let catalog_revision = provider_catalog_revision(account_profiles, &request);
    if provider_catalog_projection
        .warmed_at(&cache_key, &catalog_revision)
        .is_some()
    {
        return Ok(());
    }
    let generation = provider_catalog_projection.invalidation_generation();
    let config = config_projection.snapshot();
    let registry = account_profiles.clone();
    let load_owner = owner_user_id.to_string();
    let catalog = tokio::task::spawn_blocking(move || {
        load_provider_catalog_for(config, registry, load_owner, request, CatalogLoad::Warmup)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "warm provider catalog",
        message: error.to_string(),
    })??;
    provider_catalog_projection.update_scoped_provisional_for_revision_if_generation(
        &cache_key,
        catalog,
        generation,
        Some(catalog_revision),
    );
    Ok(())
}

fn refresh_provider_catalog_in_background(
    provider_catalog_projection: ProviderCatalogProjectionStore,
    config: crate::config::DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: crate::local::GetProviderCatalogRequest,
    cache_key: String,
    failure_kept: FailureKept,
) {
    let Some(generation) = provider_catalog_projection.begin_refresh(&cache_key, failure_kept)
    else {
        return;
    };
    if crate::shutdown::in_progress() {
        provider_catalog_projection.finish_refresh(&cache_key, generation, None);
        return;
    }
    tokio::spawn(async move {
        let _load_guard = provider_catalog_projection.lock_load(&cache_key).await;
        let catalog_revision = provider_catalog_revision(&registry, &request);
        if crate::shutdown::in_progress()
            || provider_catalog_projection
                .get_scoped_for_revision(&cache_key, PROVIDER_CATALOG_CACHE_TTL, &catalog_revision)
                .is_some()
        {
            provider_catalog_projection.finish_refresh(&cache_key, generation, None);
            return;
        }
        let load_started = Instant::now();
        let result =
            crate::shutdown::spawn_blocking("provider catalog background refresh", move || {
                // Background discovery must end when the kernel stops rather than stalling shutdown.
                let _stops = crate::shutdown::stop_cancels_this_thread();
                if crate::shutdown::cancelled() {
                    return Err(DaemonError::LocalTransport {
                        operation: "provider catalog background refresh",
                        message: "cancelled because kernel shutdown started".to_string(),
                    });
                }
                load_provider_catalog(config, registry, owner_user_id, request)
            })
            .await;
        let failure = match &result {
            Ok(Ok(_)) => {
                provider_catalog_projection.clear_load_failure(&cache_key);
                None
            }
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };
        match result {
            Ok(Ok(catalog)) => {
                crate::logging::info_with_fields(
                    "daemon.startup",
                    "provider catalog refreshed in background",
                    serde_json::json!({
                        "load_ms": load_started.elapsed().as_millis(),
                        "provider_count": catalog.all.len(),
                        "connected_provider_count": catalog.connected.len(),
                    }),
                );
                if !provider_catalog_projection.update_scoped_for_revision_if_generation(
                    &cache_key,
                    catalog.clone(),
                    generation,
                    Some(catalog_revision.clone()),
                ) {
                    provider_catalog_projection.update_scoped_stale_for_revision_if_absent(
                        &cache_key,
                        catalog,
                        generation,
                        Some(catalog_revision),
                    );
                    crate::logging::info(
                        "daemon.startup",
                        "provider catalog refresh overtaken by an invalidation; kept only as stale metadata",
                    );
                }
            }
            Ok(Err(error)) => crate::logging::warn_with_fields(
                "daemon.startup",
                "provider catalog background refresh failed",
                serde_json::json!({
                    "load_ms": load_started.elapsed().as_millis(),
                    "error": error.to_string(),
                }),
            ),
            Err(error) => crate::logging::warn_with_fields(
                "daemon.startup",
                "provider catalog background refresh task failed",
                serde_json::json!({
                    "load_ms": load_started.elapsed().as_millis(),
                    "error": error.to_string(),
                }),
            ),
        }
        provider_catalog_projection.finish_refresh(&cache_key, generation, failure);
    });
}

pub fn execute_get_provider_command_catalogs_request() -> Result<LocalDaemonResponse, DaemonError> {
    provider_command_catalogs_response()
}

/// The revision a held catalog must match: the provider CLIs and the accounts it was discovered
/// for. Adding, copying, linking or removing an account, or one signing in or out, moves it, so no
/// read is answered from a list discovered before; a renamed account keeps it.
pub fn provider_catalog_revision(
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    request: &crate::local::GetProviderCatalogRequest,
) -> String {
    format!(
        "{}:{}",
        crate::provider::provider_catalog_executables_revision(request.provider.as_deref()),
        account_profiles.catalog_revision()
    )
}

pub use chariox_kernel_base::boundary_helpers::provider_catalog_cache_key;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // Review P2 on #1864: a client's catalog read for a scope whose account profile does not
    // exist fails in the background; that failure is not kept for the scope.
    #[tokio::test]
    async fn a_clients_read_of_an_unknown_scope_keeps_no_failure() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("catalog-unknown-scope");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let owner = "catalog-unknown-scope-owner";
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some("claude".into()),
            account_profiles: BTreeMap::from([("claude".into(), "no-such-profile".into())]),
            ..Default::default()
        };
        let key = provider_catalog_cache_key(owner, &request);
        let read = read_catalog(&projection, &config, &registry, owner, request, true, true)
            .await
            .unwrap();
        assert!(matches!(read, CatalogRead::Revalidating));
        // The background discovery is over once its scope can be refreshed again.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let generation = loop {
            if let Some(generation) = projection.begin_refresh(&key, FailureKept::No) {
                break generation;
            }
            assert!(std::time::Instant::now() < deadline, "the discovery ends");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        projection.finish_refresh(&key, generation, None);
        assert_eq!(projection.load_failure(&key), None);
    }

    // Review P2 on #1864 (5ecb1c2aaf6): an agent's discovery that joins a refresh a client's read
    // already started is told how it failed on its next look, instead of loading again.
    #[tokio::test]
    async fn an_agent_joining_a_clients_discovery_is_told_its_failure() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("catalog-joined-failure");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let owner = "catalog-joined-failure-owner";
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some("claude".into()),
            account_profiles: BTreeMap::from([("claude".into(), "no-such-profile".into())]),
            ..Default::default()
        };
        let key = provider_catalog_cache_key(owner, &request);
        // The client's discovery has begun but waits on the scope's load until the agent joined.
        let load = projection.lock_load(&key).await;
        let read = read_catalog(
            &projection,
            &config,
            &registry,
            owner,
            request.clone(),
            true,
            true,
        )
        .await
        .unwrap();
        assert!(matches!(read, CatalogRead::Revalidating));
        assert!(matches!(
            held_catalog(
                &projection,
                &config,
                &registry,
                owner,
                request.clone(),
                true
            ),
            HeldCatalog::Loading
        ));
        drop(load);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let generation = loop {
            if let Some(generation) = projection.begin_refresh(&key, FailureKept::No) {
                break generation;
            }
            assert!(std::time::Instant::now() < deadline, "the discovery ends");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        projection.finish_refresh(&key, generation, None);
        assert!(matches!(
            held_catalog(&projection, &config, &registry, owner, request, true),
            HeldCatalog::Failed(_)
        ));
    }

    // MP-08 / MP-10 / MP-11: concurrent fresh clients share one native catalog load.
    #[tokio::test]
    async fn amfix_r18_catalog_coalesces_concurrent_initial_reads() {
        crate::test_support::isolated_env_test!();
        let capture = crate::logging::capture::start();
        let root =
            std::env::temp_dir().join(format!("amfix-catalog-flight-{}", rand::random::<u64>()));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let owner = format!("amfix-single-flight-{}", rand::random::<u64>());
        let profile = registry
            .create_managed(&owner, "claude", "Catalog")
            .unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.provider_catalog_read_delay_ms = 100;
        let config = DaemonConfigProjectionStore::new(config);
        let projection = ProviderCatalogProjectionStore::default();
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some("claude".into()),
            account_profiles: BTreeMap::from([("claude".into(), profile.profile_id)]),
            ..Default::default()
        };
        let reads = (0..6).map(|_| {
            execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                &owner,
                request.clone(),
            )
        });
        for result in futures_util::future::join_all(reads).await {
            assert!(result.is_ok(), "{result:?}");
        }
        let loads = capture
            .records()
            .into_iter()
            .filter(|line| line.contains("provider catalog loaded") && line.contains(&owner))
            .count();
        assert_eq!(
            loads, 1,
            "six clients must not launch six native catalog loads"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // MP-08 / MP-10 / MP-11: a delayed native-source scope cannot hold another account's static catalog.
    #[tokio::test]
    async fn amfix_r19_catalog_unrelated_owner_progresses_during_slow_load() {
        crate::test_support::isolated_env_test!();
        let root = std::env::temp_dir().join(format!(
            "amfix-catalog-independent-{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let mut slow_config = crate::config::DaemonConfig::for_tests();
        slow_config.provider_catalog_read_delay_ms = 1_000;
        let slow_config = DaemonConfigProjectionStore::new(slow_config);
        let fast_config =
            DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        // No linked profiles: exercise the offline catalog, without starting a
        // native model probe whose startup time is unrelated to lock independence.
        let request = crate::local::GetProviderCatalogRequest::default();
        let slow = execute_get_provider_catalog_request(
            &projection,
            &slow_config,
            &registry,
            "owner-a",
            request.clone(),
        );
        tokio::pin!(slow);
        tokio::select! {
            biased;
            result = &mut slow => panic!("slow load must remain pending: {result:?}"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(30)) => {},
        }
        let (other, first) = tokio::join!(
            tokio::time::timeout(
                std::time::Duration::from_millis(250),
                execute_get_provider_catalog_request(
                    &projection,
                    &fast_config,
                    &registry,
                    "owner-b",
                    request
                )
            ),
            slow,
        );
        assert!(first.is_ok(), "{first:?}");
        assert!(
            other.is_ok(),
            "an unrelated cold Claude catalog waited for another owner's slow native load"
        );
        assert!(other.unwrap().is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn amfix_r18_catalog_keeps_replica_and_home_cache_namespaces_distinct() {
        crate::test_support::isolated_env_test!();
        let root =
            std::env::temp_dir().join(format!("chariox-amfix-catalog-{}", rand::random::<u64>()));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let replica = registry
            .create_managed("cloud-owner", "claude", "Replica")
            .unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "cloud-owner".into(),
            ..Default::default()
        });
        let config = DaemonConfigProjectionStore::new(config);
        let projection = ProviderCatalogProjectionStore::default();
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some("claude".into()),
            account_profiles: BTreeMap::from([("claude".into(), replica.profile_id)]),
            ..Default::default()
        };
        // A home cache with the same explicit reference must never answer for the replica.
        projection.update_scoped(
            &provider_catalog_cache_key("local", &request),
            crate::provider::OpenCodeProviderCatalog {
                all: vec![],
                default: BTreeMap::new(),
                connected: vec!["home-cache".into()],
            },
        );
        let response = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            "cloud-owner",
            request.clone(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog } = response else {
            panic!("catalog expected")
        };
        assert!(!catalog.connected.contains(&"home-cache".to_string()));
        assert!(projection
            .cached_scoped(&provider_catalog_cache_key("cloud-owner", &request))
            .is_some());
        let foreign = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            "foreign-owner",
            request,
        )
        .await;
        assert!(
            foreign.is_err(),
            "a foreign caller cannot resolve the replica or its cache"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // Row 2580: a provisional warmup catalog with `connected: []` must not be served as
    // `LoadedStale` to a cold client (`caller_holds_catalog == false`); a warm client
    // still gets `Revalidating`, and a stale catalog with connected providers still
    // answers `LoadedStale`.
    #[tokio::test]
    async fn row_2580_cold_client_waits_past_empty_provisional_warmup_catalog() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row2580-empty-provisional");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let owner = "row2580-owner";
        let request = crate::local::GetProviderCatalogRequest::default();
        let key = provider_catalog_cache_key(owner, &request);
        let revision = provider_catalog_revision(&registry, &request);
        let generation = projection.invalidation_generation();

        // Seed a provisional warmup entry with no connected providers (as `warm_catalog`
        // produces when no Claude/Codex/Antigravity account is signed in yet).
        projection.update_scoped_provisional_for_revision_if_generation(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![],
                default: BTreeMap::new(),
                connected: vec![],
            },
            generation,
            Some(revision.clone()),
        );

        // A warm client that already holds a catalog keeps its copy via Revalidating.
        let warm_read = read_catalog(
            &projection,
            &config,
            &registry,
            owner,
            request.clone(),
            true,
            true,
        )
        .await
        .unwrap();
        assert!(matches!(warm_read, CatalogRead::Revalidating));

        // Wait for the background refresh started by the warm read to settle, then
        // re-seed an empty provisional entry and verify a cold client (`caller_holds_catalog = false`)
        // performs the real load (`CatalogRead::Loaded`) instead of receiving `LoadedStale`.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let refresh_gen = loop {
            if let Some(g) = projection.begin_refresh(&key, FailureKept::No) {
                break g;
            }
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        projection.finish_refresh(&key, refresh_gen, None);
        projection.invalidate();
        let gen2 = projection.invalidation_generation();
        projection.update_scoped_provisional_for_revision_if_generation(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![],
                default: BTreeMap::new(),
                connected: vec![],
            },
            gen2,
            Some(revision.clone()),
        );

        let cold_read = read_catalog(
            &projection,
            &config,
            &registry,
            owner,
            request.clone(),
            true,
            false,
        )
        .await
        .unwrap();
        assert!(
            matches!(cold_read, CatalogRead::Loaded(_)),
            "cold client must not receive empty provisional warmup as LoadedStale"
        );

        // Conversely, a provisional entry WITH connected providers IS still served as LoadedStale.
        let non_empty_projection = ProviderCatalogProjectionStore::default();
        let gen3 = non_empty_projection.invalidation_generation();
        non_empty_projection.update_scoped_provisional_for_revision_if_generation(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![],
                default: BTreeMap::new(),
                connected: vec!["claude-p".into()],
            },
            gen3,
            Some(revision),
        );
        let non_empty_read = read_catalog(
            &non_empty_projection,
            &config,
            &registry,
            owner,
            request,
            true,
            false,
        )
        .await
        .unwrap();
        assert!(
            matches!(non_empty_read, CatalogRead::LoadedStale(ref cat) if cat.connected == ["claude-p"]),
            "non-empty provisional catalog should still serve LoadedStale immediately"
        );
    }

    #[tokio::test]
    async fn row_3194_cold_client_waits_past_provisional_warmup_catalog_with_no_usable_models() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row3194-devstub-provisional");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let owner = "row3194-owner";
        let request = crate::local::GetProviderCatalogRequest::default();
        let key = provider_catalog_cache_key(owner, &request);
        let revision = provider_catalog_revision(&registry, &request);

        // Case 1: startup warmup with `dev-stub` connected (0 models) must not answer a cold
        // client as `LoadedStale` before OpenCode's free models load.
        let dev_stub_projection = ProviderCatalogProjectionStore::default();
        let gen1 = dev_stub_projection.invalidation_generation();
        dev_stub_projection.update_scoped_provisional_for_revision_if_generation(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![crate::provider::OpenCodeProviderInfo {
                    id: "dev-stub".into(),
                    name: "Dev Stub".into(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::new(),
                }],
                default: BTreeMap::new(),
                connected: vec!["dev-stub".into()],
            },
            gen1,
            Some(revision.clone()),
        );
        let dev_stub_read = read_catalog(
            &dev_stub_projection,
            &config,
            &registry,
            owner,
            request.clone(),
            true,
            false,
        )
        .await
        .unwrap();
        assert!(
            matches!(dev_stub_read, CatalogRead::Loaded(_)),
            "cold client must not receive dev-stub-only provisional warmup as LoadedStale"
        );

        // Case 2: a connected provider entry whose model list is empty also offers no model.
        let empty_models_projection = ProviderCatalogProjectionStore::default();
        let gen2 = empty_models_projection.invalidation_generation();
        empty_models_projection.update_scoped_provisional_for_revision_if_generation(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![crate::provider::OpenCodeProviderInfo {
                    id: "opencode".into(),
                    name: "OpenCode".into(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::new(),
                }],
                default: BTreeMap::new(),
                connected: vec!["opencode".into()],
            },
            gen2,
            Some(revision),
        );
        let empty_models_read = read_catalog(
            &empty_models_projection,
            &config,
            &registry,
            owner,
            request,
            true,
            false,
        )
        .await
        .unwrap();
        assert!(
            matches!(empty_models_read, CatalogRead::Loaded(_)),
            "cold client must not receive a 0-model connected provisional warmup as LoadedStale"
        );
    }
}
