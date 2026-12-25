use crate::error::DaemonError;
use crate::local::provider_requests::{
    load_provider_catalog_for, provider_command_catalogs_response, CatalogLoad,
    PROVIDER_CATALOG_CACHE_TTL, PROVIDER_CATALOG_PICKER_FRESH_TTL,
};
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, FailureKept, ProviderCatalogProjectionStore,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub(crate) async fn execute_provider_catalog_request(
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

pub(crate) async fn execute_get_provider_catalog_request(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let catalog = match read_catalog_with_mode(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        CatalogReadMode::PickerRefresh(PROVIDER_CATALOG_PICKER_FRESH_TTL),
        true,
        false,
    )
    .await?
    {
        CatalogRead::Loaded(catalog) | CatalogRead::LoadedStale(catalog) => catalog,
        CatalogRead::Revalidating => {
            unreachable!("only a caller holding a catalog may be answered while revalidating")
        }
    };
    let catalog = super::client_catalog_revisions::usable_providers_only(catalog);
    // Opening the model choice lets machine login discovery run if due.
    account_profiles.request_discovery(false);
    Ok(LocalDaemonResponse::ProviderCatalog { catalog })
}

/// Freshness policy for a catalog read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CatalogReadMode {
    /// Passive snapshot (unlock / returning page): serve any non-provisional held
    /// catalog whose revision still matches, regardless of age, with zero provider starts.
    Passive,
    /// Model picker open: if the held list is older than `fresh_ttl` (5 minutes),
    /// return the old list at once and run one coalesced refresh per account.
    PickerRefresh(Duration),
    /// Silent/internal read using the 24-hour TTL.
    Silent,
}

impl CatalogReadMode {
    fn fresh_ttl(self) -> Duration {
        match self {
            Self::PickerRefresh(ttl) => ttl,
            Self::Passive | Self::Silent => PROVIDER_CATALOG_CACHE_TTL,
        }
    }

    fn background_load(self) -> CatalogLoad {
        match self {
            Self::PickerRefresh(ttl) => CatalogLoad::RefreshIfOlderThan(ttl),
            Self::Passive | Self::Silent => CatalogLoad::Requested,
        }
    }
}

/// What a catalog read can honestly answer. `Revalidating` means the scope has no
/// kernel copy yet, the caller already holds one, and discovery runs in the
/// background; a change event follows when it ends.
pub(super) enum CatalogRead {
    Loaded(crate::provider::OpenCodeProviderCatalog),
    LoadedStale(crate::provider::OpenCodeProviderCatalog),
    Revalidating,
}

// Both ordinary full reads and rare revision checks use the same scoped loader.
// A revision check reconciles stale provider metadata before comparing hashes;
// the client keeps its stored catalog visible while that work runs.
pub(super) async fn load_catalog(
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

pub(super) async fn load_catalog_with_freshness(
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
pub(super) enum HeldCatalog {
    /// The list held for the scope, or a stale one where allowed.
    Held(crate::provider::OpenCodeProviderCatalog),
    /// No list yet; discovery runs in the background.
    Loading,
    /// The last completed discovery failed with this error; another one runs in the background.
    Failed(String),
}

/// Result of checking the in-memory catalog without starting background discovery.
pub(super) struct HeldCatalogPeek {
    /// Fresh catalog, or stale catalog when `allow_stale` is true.
    pub catalog: Option<crate::provider::OpenCodeProviderCatalog>,
    /// True when the scope is cold or stale and should be refreshed in the background.
    pub needs_refresh: bool,
}

/// Checks whether a fresh (or allowed stale) catalog is already held in memory without starting
/// background discovery yet.
pub(super) fn peek_held_catalog(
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
    let stale = provider_catalog_projection
        .cached_scoped_for_revision(&cache_key, &catalog_revision)
        .filter(|_| allow_stale);
    HeldCatalogPeek {
        catalog: stale,
        needs_refresh: true,
    }
}

/// The catalog for a caller that must not wait for model discovery: the one held for `request`,
/// or a stale one where `allow_stale`. Otherwise discovery starts in the background and the
/// answer says whether the last one failed.
pub(super) fn held_catalog(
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
    let stale = provider_catalog_projection
        .cached_scoped_for_revision(&cache_key, &catalog_revision)
        .filter(|_| allow_stale);
    let failure = provider_catalog_projection.load_failure(&cache_key);
    refresh_provider_catalog_in_background(
        provider_catalog_projection.clone(),
        config_projection.snapshot(),
        account_profiles.clone(),
        owner_user_id.to_string(),
        request,
        cache_key,
        PROVIDER_CATALOG_CACHE_TTL,
        CatalogLoad::Requested,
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
pub(super) async fn read_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
    caller_holds_catalog: bool,
) -> Result<CatalogRead, DaemonError> {
    read_catalog_with_mode(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        CatalogReadMode::Silent,
        allow_stale,
        caller_holds_catalog,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn read_catalog_with_mode(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    mode: CatalogReadMode,
    allow_stale: bool,
    caller_holds_catalog: bool,
) -> Result<CatalogRead, DaemonError> {
    // Preserve the admitted caller for explicit replica references. Defaults
    // and home aliases are resolved per provider below the catalog loader.
    let owner_user_id = owner_user_id.to_string();
    let cache_key = provider_catalog_cache_key(&owner_user_id, &request);
    let catalog_revision = provider_catalog_revision(account_profiles, &request);
    let fresh_ttl = mode.fresh_ttl();
    let hit = match mode {
        CatalogReadMode::Passive => {
            provider_catalog_projection.cached_valid_for_revision(&cache_key, &catalog_revision)
        }
        CatalogReadMode::PickerRefresh(_) | CatalogReadMode::Silent => provider_catalog_projection
            .get_scoped_for_revision(&cache_key, fresh_ttl, &catalog_revision),
    };
    if let Some(catalog) = hit {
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
    let stale = provider_catalog_projection
        .cached_scoped_for_revision(&cache_key, &catalog_revision)
        .filter(|_| allow_stale);
    if stale.is_some() || (allow_stale && caller_holds_catalog) {
        refresh_provider_catalog_in_background(
            provider_catalog_projection.clone(),
            config_projection.snapshot(),
            account_profiles.clone(),
            owner_user_id.clone(),
            request,
            cache_key,
            fresh_ttl,
            mode.background_load(),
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
    let after_wait_hit = match mode {
        CatalogReadMode::Passive => {
            provider_catalog_projection.cached_valid_for_revision(&cache_key, &catalog_revision)
        }
        CatalogReadMode::PickerRefresh(_) | CatalogReadMode::Silent => provider_catalog_projection
            .get_scoped_for_revision(&cache_key, fresh_ttl, &catalog_revision),
    };
    if let Some(catalog) = after_wait_hit {
        return Ok(CatalogRead::Loaded(catalog));
    }
    let generation = provider_catalog_projection.invalidation_generation();
    let config = config_projection.snapshot();
    let registry = account_profiles.clone();
    let load_started = Instant::now();
    let load_owner = owner_user_id.clone();
    let load_mode = mode.background_load();
    let catalog = crate::shutdown::spawn_blocking("provider catalog load", move || {
        load_provider_catalog_for(config, registry, load_owner, request, load_mode)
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
pub(super) async fn warm_catalog(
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

#[allow(clippy::too_many_arguments)]
fn refresh_provider_catalog_in_background(
    provider_catalog_projection: ProviderCatalogProjectionStore,
    config: crate::config::DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: crate::local::GetProviderCatalogRequest,
    cache_key: String,
    fresh_ttl: Duration,
    load: CatalogLoad,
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
                .get_scoped_for_revision(&cache_key, fresh_ttl, &catalog_revision)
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
                load_provider_catalog_for(config, registry, owner_user_id, request, load)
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

pub(crate) fn execute_get_provider_command_catalogs_request(
) -> Result<LocalDaemonResponse, DaemonError> {
    provider_command_catalogs_response()
}

/// The revision a held catalog must match: the provider CLIs and the accounts it was discovered
/// for. Adding, copying, linking or removing an account, or one signing in or out, moves it, so no
/// read is answered from a list discovered before; a renamed account keeps it.
pub(crate) fn provider_catalog_revision(
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    request: &crate::local::GetProviderCatalogRequest,
) -> String {
    format!(
        "{}:{}",
        crate::provider::provider_catalog_executables_revision(request.provider.as_deref()),
        account_profiles.catalog_revision()
    )
}

fn canonical_catalog_cache_request(
    request: &crate::local::GetProviderCatalogRequest,
) -> crate::local::GetProviderCatalogRequest {
    let provider = request
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            crate::provider::canonical_provider_family(value)
                .unwrap_or(value)
                .to_string()
        });
    let mut account_profiles = BTreeMap::new();
    for (family, profile_id) in &request.account_profiles {
        let canonical = crate::provider::canonical_provider_family(family)
            .unwrap_or(family.as_str())
            .to_string();
        if account_profiles
            .insert(canonical, profile_id.clone())
            .is_some()
        {
            return request.clone();
        }
    }
    if let Some(focus) = provider.as_deref() {
        account_profiles.retain(|family, _| family == focus);
    }
    crate::local::GetProviderCatalogRequest {
        provider,
        account_profiles,
        execution_location: request.execution_location.clone(),
    }
}

pub(crate) fn provider_catalog_cache_key(
    owner_user_id: &str,
    request: &crate::local::GetProviderCatalogRequest,
) -> String {
    let normalized = canonical_catalog_cache_request(request);
    format!(
        "{}:{}",
        owner_user_id,
        serde_json::to_string(&normalized).expect("provider catalog request serializes")
    )
}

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

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn row2336_unlock_starts_no_provider_and_concurrent_picker_opens_share_one_start() {
        use std::os::unix::fs::PermissionsExt;

        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row2336-catalog-refresh");
        let bin = root.path().join("opencode");
        let log = root.path().join("starts.log");
        let model_file = root.path().join("model.txt");
        let state_root = root.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        std::fs::write(&model_file, "model-v1").unwrap();

        let write_standin = |tag: &str| {
            let script = format!(
                r#"#!/usr/bin/env python3
import http.server, json, os, sys, time
# {tag}
LOG = {log:?}
MODEL_FILE = {model_file:?}
args = sys.argv[1:]
if "--version" in args:
    with open(LOG, "a") as f: f.write("version\n")
    print("opencode v2.6.7")
    sys.exit(0)
if "serve" in args:
    with open(LOG, "a") as f: f.write("serve\n")
    time.sleep(0.25)
    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a): pass
        def do_GET(self):
            model = open(MODEL_FILE).read().strip()
            if self.path == "/api/info":
                body = {{"version": "2.6.7", "pid": os.getpid()}}
            elif self.path == "/api/provider":
                body = {{"data": [{{"id": "opencode", "name": "OpenCode"}}]}}
            elif self.path == "/api/model":
                body = {{"data": [{{"id": model, "modelID": model, "providerID": "opencode", "name": model, "status": "active", "enabled": True, "variants": []}}]}}
            elif self.path == "/api/model/default":
                body = {{"data": {{"id": model, "modelID": model, "providerID": "opencode", "name": model, "status": "active", "enabled": True, "variants": []}}}}
            else:
                self.send_response(404); self.end_headers(); return
            raw = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
    srv = http.server.HTTPServer(("127.0.0.1", 0), H)
    port = srv.server_address[1]
    print(f"server listening on http://127.0.0.1:{{port}}", flush=True)
    srv.serve_forever()
sys.exit(0)
"#,
                tag = tag,
                log = log.display().to_string(),
                model_file = model_file.display().to_string(),
            );
            std::fs::write(&bin, script).unwrap();
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        };
        write_standin("rev-1");

        struct RestoreEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl RestoreEnv {
            fn set(vars: &[(&'static str, String)]) -> Self {
                let mut saved = Vec::with_capacity(vars.len());
                for (key, value) in vars {
                    saved.push((*key, std::env::var_os(key)));
                    std::env::set_var(key, value);
                }
                Self(saved)
            }
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (key, previous) in self.0.drain(..) {
                    match previous {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let _env = RestoreEnv::set(&[
            ("CHARIOX_OPENCODE_BIN", bin.display().to_string()),
            ("CHARIOX_HOME", state_root.display().to_string()),
            (
                "CHARIOX_CLAUDE_BIN",
                root.path().join("no-claude").display().to_string(),
            ),
            (
                "CHARIOX_CODEX_BIN",
                root.path().join("no-codex").display().to_string(),
            ),
        ]);

        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            state_root.join("profiles.json"),
        )
        .unwrap();
        let owner = format!("row2336-owner-{}", rand::random::<u64>());
        let profile = registry
            .create_managed(&owner, "opencode", "Catalog")
            .unwrap();
        registry
            .set_default(&owner, "opencode", &profile.profile_id)
            .unwrap();
        let profile_id = profile.profile_id.clone();

        struct Cleanup {
            owner: String,
            profile_id: String,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                crate::provider::invalidate_opencode_account_endpoint(
                    &self.owner,
                    &self.profile_id,
                );
            }
        }
        let _cleanup = Cleanup {
            owner: owner.clone(),
            profile_id: profile_id.clone(),
        };

        let daemon_config = crate::config::DaemonConfig::for_tests();
        let cache_root = daemon_config.private_runtime_state_root();
        let config = DaemonConfigProjectionStore::new(daemon_config);
        let projection = ProviderCatalogProjectionStore::default();

        let broad = crate::local::GetProviderCatalogRequest::default();
        let opencode_only = crate::local::GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            ..Default::default()
        };
        let explicit_account = crate::local::GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            account_profiles: BTreeMap::from([("opencode".into(), profile_id.clone())]),
            ..Default::default()
        };

        let models_in = |catalog: &crate::provider::OpenCodeProviderCatalog| -> Vec<String> {
            catalog
                .all
                .iter()
                .flat_map(|p| p.models.keys().cloned())
                .collect()
        };
        let read_starts = || -> (usize, usize) {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            (
                text.lines().filter(|l| *l == "serve").count(),
                text.lines().filter(|l| *l == "version").count(),
            )
        };
        let reset_log = || {
            let _ = std::fs::write(&log, "");
        };

        // Seed all three scopes once with model-v1.
        let mut known_revisions = Vec::new();
        for scope in [&broad, &opencode_only, &explicit_account] {
            let resp = execute_provider_catalog_request(
                &projection,
                &config,
                &registry,
                &owner,
                LocalDaemonRequest::GetClientCatalogSnapshot(
                    crate::local::GetClientCatalogSnapshotRequest {
                        scope: scope.clone(),
                        known: None,
                    },
                ),
            )
            .await
            .unwrap();
            let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = resp else {
                panic!("snapshot expected");
            };
            let cat = snapshot.provider_catalog.expect("initial catalog");
            assert!(
                models_in(&cat).iter().any(|m| m == "model-v1"),
                "seeded catalog must contain model-v1: {:?}",
                models_in(&cat)
            );
            known_revisions.push(snapshot.revisions);
        }

        // Case (a): unlock / returning page with an old list starts 0 provider programs.
        crate::provider::invalidate_opencode_account_endpoint(&owner, &profile_id);
        projection.age_all_for_test(std::time::Duration::from_secs(25 * 3600));
        crate::provider::expire_opencode_catalog_cache_for_test(&cache_root, &owner, &profile_id);
        std::fs::write(&model_file, "model-v2").unwrap();
        reset_log();

        let seq_before_unlock = projection.change_sequence();
        let unlock_reads = [&broad, &opencode_only, &explicit_account]
            .into_iter()
            .zip(known_revisions.iter().cloned())
            .map(|(scope, known)| {
                execute_provider_catalog_request(
                    &projection,
                    &config,
                    &registry,
                    &owner,
                    LocalDaemonRequest::GetClientCatalogSnapshot(
                        crate::local::GetClientCatalogSnapshotRequest {
                            scope: scope.clone(),
                            known: Some(known),
                        },
                    ),
                )
            });
        for res in futures_util::future::join_all(unlock_reads).await {
            assert!(res.is_ok(), "unlock snapshot must succeed: {res:?}");
        }
        let unlock_started_refresh = projection.any_refresh_in_flight();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("case (a): any background refresh started by unlock must finish");
        let (unlock_serves, unlock_versions) = read_starts();
        assert!(
            !unlock_started_refresh
                && unlock_serves == 0
                && projection.change_sequence() == seq_before_unlock,
            "case (a): unlock with an old list must start 0 provider servers and 0 background refreshes (refresh_started={unlock_started_refresh}, serves={unlock_serves}, versions={unlock_versions})"
        );

        // Case (b): opening the model picker from several windows/scopes at once starts
        // exactly 1 provider server per account, shows the old list at once, and replaces it.
        reset_log();
        let seq_before = projection.change_sequence();
        let picker_scopes = [
            broad.clone(),
            broad.clone(),
            opencode_only.clone(),
            explicit_account.clone(),
        ];
        let picker_started = Instant::now();
        let picker_reads = picker_scopes.iter().map(|scope| {
            execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                &owner,
                scope.clone(),
            )
        });
        let picker_results = futures_util::future::join_all(picker_reads).await;
        assert!(
            picker_started.elapsed() < std::time::Duration::from_millis(200),
            "case (b): old list must show at once while refresh runs"
        );
        for res in picker_results {
            let LocalDaemonResponse::ProviderCatalog { catalog } = res.unwrap() else {
                panic!("catalog expected");
            };
            assert!(
                models_in(&catalog).iter().any(|m| m == "model-v1"),
                "case (b): immediate answer must be old model-v1: {:?}",
                models_in(&catalog)
            );
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_change_after(seq_before),
        )
        .await
        .expect("case (b): refreshed catalog change notification");
        // Let all coalesced background refreshes finish writing their scopes.
        let wait_done = Instant::now() + std::time::Duration::from_secs(5);
        while Instant::now() < wait_done {
            let all_fresh = [&broad, &opencode_only, &explicit_account].iter().all(|s| {
                let k = provider_catalog_cache_key(&owner, s);
                let rev = provider_catalog_revision(&registry, s);
                projection
                    .get_scoped_for_revision(&k, PROVIDER_CATALOG_CACHE_TTL, &rev)
                    .is_some_and(|c| models_in(&c).iter().any(|m| m == "model-v2"))
            });
            if all_fresh {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let (picker_serves, _) = read_starts();
        assert_eq!(
            picker_serves, 1,
            "case (b): concurrent model picker opens across windows/scopes must start exactly 1 opencode server per account (got {picker_serves})"
        );
        for scope in [&broad, &opencode_only, &explicit_account] {
            let resp = execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                &owner,
                scope.clone(),
            )
            .await
            .unwrap();
            let LocalDaemonResponse::ProviderCatalog { catalog } = resp else {
                panic!("catalog expected");
            };
            assert!(
                models_in(&catalog).iter().any(|m| m == "model-v2"),
                "case (b): refreshed catalog must replace old list with model-v2: {:?}",
                models_in(&catalog)
            );
        }
        // Reopening the model picker within 5 minutes starts 0 provider servers.
        let (serves_after_fresh_reopen, _) = read_starts();
        assert_eq!(
            serves_after_fresh_reopen, 1,
            "case (b): reopening picker within 5 minutes must start 0 extra servers"
        );

        // Case (b2): at 10 minutes old (within 24h silent TTL, past 5m picker TTL),
        // unlock still starts 0 servers, while opening the model picker really renews once.
        crate::provider::invalidate_opencode_account_endpoint(&owner, &profile_id);
        projection.age_all_for_test(std::time::Duration::from_secs(600));
        crate::provider::age_opencode_catalog_cache_for_test(
            &cache_root,
            &owner,
            &profile_id,
            std::time::Duration::from_secs(600),
        );
        std::fs::write(&model_file, "model-v2b").unwrap();
        reset_log();
        let seq_10m_unlock = projection.change_sequence();
        let _ = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: opencode_only.clone(),
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let unlock_10m_refresh = projection.any_refresh_in_flight();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("case (b2): any background refresh started by 10m unlock must finish");
        assert!(
            !unlock_10m_refresh
                && read_starts().0 == 0
                && projection.change_sequence() == seq_10m_unlock,
            "case (b2): unlock at 10 minutes old must still start 0 servers and 0 refreshes"
        );

        let seq_10m = projection.change_sequence();
        let resp_10m = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog: immediate } = resp_10m else {
            panic!("catalog expected");
        };
        assert!(
            models_in(&immediate).iter().any(|m| m == "model-v2"),
            "case (b2): 10m picker open must show old model-v2 at once"
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_change_after(seq_10m),
        )
        .await
        .expect("case (b2): 10m picker open must renew and notify");
        let (serves_10m, _) = read_starts();
        assert_eq!(
            serves_10m, 1,
            "case (b2): 10m picker open must start exactly 1 server"
        );
        let resp_10m_after = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog: renewed } = resp_10m_after else {
            panic!("catalog expected");
        };
        assert!(
            models_in(&renewed).iter().any(|m| m == "model-v2b"),
            "case (b2): renewed list must replace old list with model-v2b"
        );

        // Case (c): after sign-in/sign-out and after a new provider binary version,
        // the next look at the list is right.
        crate::provider::invalidate_opencode_account_endpoint(&owner, &profile_id);
        std::fs::write(&model_file, "model-v3").unwrap();
        registry
            .update_observation(
                &owner,
                "opencode",
                &profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        projection.invalidate();
        let resp = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: opencode_only.clone(),
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = resp else {
            panic!("snapshot expected");
        };
        assert!(
            models_in(&snapshot.provider_catalog.expect("catalog"))
                .iter()
                .any(|m| m == "model-v3"),
            "case (c): sign-in must return updated model-v3"
        );

        crate::provider::invalidate_opencode_account_endpoint(&owner, &profile_id);
        std::fs::write(&model_file, "model-v4").unwrap();
        write_standin("rev-2-longer-binary-content");
        let resp = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: opencode_only.clone(),
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = resp else {
            panic!("snapshot expected");
        };
        assert!(
            models_in(&snapshot.provider_catalog.expect("catalog"))
                .iter()
                .any(|m| m == "model-v4"),
            "case (c): new provider program version must return updated model-v4"
        );
    }

    #[tokio::test]
    async fn get_provider_catalog_trims_unconnected_models_dev_providers() {
        let dir = crate::test_support::TestTempDir::new("row2336-trim-picker-catalog");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            dir.path().join("profiles.json"),
        )
        .unwrap();
        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let owner = "owner-trim";
        let request = crate::local::GetProviderCatalogRequest::default();
        let cache_key = provider_catalog_cache_key(owner, &request);
        let revision = provider_catalog_revision(&registry, &request);
        let catalog = crate::provider::OpenCodeProviderCatalog {
            all: vec![
                crate::provider::OpenCodeProviderInfo {
                    id: "opencode".to_string(),
                    name: "OpenCode".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::new(),
                },
                crate::provider::OpenCodeProviderInfo {
                    id: "unconnected-models-dev-vendor".to_string(),
                    name: "Unconnected Vendor".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::new(),
                },
            ],
            default: BTreeMap::from([
                ("opencode".to_string(), "big-pickle".to_string()),
                (
                    "unconnected-models-dev-vendor".to_string(),
                    "big-model".to_string(),
                ),
            ]),
            connected: vec!["opencode".to_string()],
        };
        projection.update_scoped_for_revision_if_generation(
            &cache_key,
            catalog,
            projection.invalidation_generation(),
            Some(revision),
        );

        let response =
            execute_get_provider_catalog_request(&projection, &config, &registry, owner, request)
                .await
                .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog } = response else {
            panic!("ProviderCatalog expected");
        };
        let ids: Vec<&str> = catalog.all.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["opencode"]);
        assert!(!catalog
            .default
            .contains_key("unconnected-models-dev-vendor"));
    }
}
