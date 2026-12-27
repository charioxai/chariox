use crate::error::DaemonError;
use crate::local::provider_requests::{
    load_provider_catalog_for, load_provider_catalog_stored, provider_command_catalogs_response,
    CatalogLoad, PROVIDER_CATALOG_CACHE_TTL, PROVIDER_CATALOG_PICKER_FRESH_TTL,
};
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, FailureKept, ProviderCatalogProjectionStore,
};
use std::time::{Duration, Instant};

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
    /// Passive snapshot (unlock / cold or returning page): serve any held catalog
    /// whose revision matches. Read disk before discovering free models on a
    /// machine without any usable catalog.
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
            Self::Silent => CatalogLoad::Requested,
            Self::Passive => unreachable!("passive reads hydrate via stored-only path"),
        }
    }
}

/// What a catalog read can honestly answer. `Revalidating` means the scope has no
/// kernel copy yet, the caller already holds one, and discovery runs in the
/// background; a change event follows when it ends.
pub enum CatalogRead {
    Loaded(crate::provider::OpenCodeProviderCatalog),
    LoadedStale(crate::provider::OpenCodeProviderCatalog),
    Revalidating,
}

pub async fn load_catalog_with_freshness(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config_projection: &DaemonConfigProjectionStore,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: crate::local::GetProviderCatalogRequest,
    allow_stale: bool,
) -> Result<(crate::provider::OpenCodeProviderCatalog, bool), DaemonError> {
    match read_catalog_with_mode(
        provider_catalog_projection,
        config_projection,
        account_profiles,
        owner_user_id,
        request,
        CatalogReadMode::PickerRefresh(PROVIDER_CATALOG_PICKER_FRESH_TTL),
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

fn cached_usable_stale_catalog(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    cache_key: &str,
    catalog_revision: &str,
    allow_stale: bool,
) -> Option<crate::provider::OpenCodeProviderCatalog> {
    if !allow_stale {
        return None;
    }
    // A provisional warmup catalog with no connected providers (`CatalogLoad::Warmup`
    // skips starting OpenCode's server before a client connects) must not be handed
    // to a cold client as `LoadedStale`, or the UI shows "No model" and refuses the
    // first prompt before OpenCode's free models finish loading.
    provider_catalog_projection
        .cached_scoped_for_revision(cache_key, catalog_revision)
        .filter(|catalog| !catalog.connected.is_empty())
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
        PROVIDER_CATALOG_PICKER_FRESH_TTL,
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
        PROVIDER_CATALOG_PICKER_FRESH_TTL,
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
        PROVIDER_CATALOG_PICKER_FRESH_TTL,
        CatalogLoad::RefreshIfOlderThan(PROVIDER_CATALOG_PICKER_FRESH_TTL),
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
    if mode == CatalogReadMode::Passive {
        let config_snapshot = config_projection.snapshot();
        if let Some(catalog) =
            provider_catalog_projection.cached_valid_for_revision(&cache_key, &catalog_revision)
        {
            if !page_needs_hydration(
                &catalog,
                provider_catalog_projection,
                &config_snapshot,
                account_profiles,
                &owner_user_id,
                &request,
                &cache_key,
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
        }
        if allow_stale && caller_holds_catalog {
            hydrate_provider_catalog_stored_in_background(
                provider_catalog_projection.clone(),
                config_snapshot,
                account_profiles.clone(),
                owner_user_id.clone(),
                request,
                cache_key,
            );
            return Ok(CatalogRead::Revalidating);
        }
        let _load_guard = provider_catalog_projection.lock_load(&cache_key).await;
        let catalog_revision = provider_catalog_revision(account_profiles, &request);
        let config = config_projection.snapshot();
        if let Some(catalog) =
            provider_catalog_projection.cached_valid_for_revision(&cache_key, &catalog_revision)
        {
            if !page_needs_hydration(
                &catalog,
                provider_catalog_projection,
                &config,
                account_profiles,
                &owner_user_id,
                &request,
                &cache_key,
                &catalog_revision,
            ) {
                return Ok(CatalogRead::Loaded(catalog));
            }
        }
        let generation = provider_catalog_projection.invalidation_generation();
        let held_fallback = held_stored_fallback(
            provider_catalog_projection,
            &config,
            account_profiles,
            &owner_user_id,
            &request,
            &cache_key,
            &catalog_revision,
        );
        let registry = account_profiles.clone();
        let load_started = Instant::now();
        let load_owner = owner_user_id.clone();
        let projection = provider_catalog_projection.clone();
        let key = cache_key.clone();
        let revision = catalog_revision.clone();
        let catalog = crate::shutdown::spawn_blocking("provider catalog stored load", move || {
            load_page_catalog(
                &projection,
                &key,
                &revision,
                config,
                registry,
                load_owner,
                request,
                held_fallback,
            )
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "load provider catalog",
            message: error.to_string(),
        })
        .and_then(|loaded| loaded)?;
        crate::logging::info_with_fields(
            "daemon.startup",
            "provider catalog hydrated from stored state",
            serde_json::json!({
                "load_ms": load_started.elapsed().as_millis(),
                "owner_user_id": owner_user_id,
                "provider_count": catalog.all.len(),
                "connected_provider_count": catalog.connected.len(),
            }),
        );
        // Stored-only hydrations stay provisional so passive reads hit them immediately
        // while the first picker open or agent refresh still checks freshness against disk/live.
        provider_catalog_projection.update_scoped_provisional_for_revision_if_generation(
            &cache_key,
            catalog.clone(),
            generation,
            Some(catalog_revision.clone()),
        );
        let effective = provider_catalog_projection
            .cached_scoped_for_revision(&cache_key, &catalog_revision)
            .unwrap_or(catalog);
        return Ok(CatalogRead::Loaded(effective));
    }

    let hit = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        fresh_ttl,
        &catalog_revision,
    );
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
    let after_wait_hit = provider_catalog_projection.get_scoped_for_revision(
        &cache_key,
        fresh_ttl,
        &catalog_revision,
    );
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
            Some(catalog_revision.clone()),
        );
    }
    let effective = provider_catalog_projection
        .cached_scoped_for_revision(&cache_key, &catalog_revision)
        .unwrap_or(catalog);
    Ok(CatalogRead::Loaded(effective))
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

#[allow(clippy::too_many_arguments)]
fn held_stored_fallback(
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config: &crate::config::DaemonConfig,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: &crate::local::GetProviderCatalogRequest,
    cache_key: &str,
    catalog_revision: &str,
) -> Option<crate::provider::OpenCodeProviderCatalog> {
    let previous =
        provider_catalog_projection.cached_scoped_for_revision(cache_key, catalog_revision);
    let Some(focus_family) = request
        .provider
        .as_deref()
        .and_then(crate::provider::canonical_provider_family)
    else {
        return previous;
    };
    if let Some(ref prev) = previous {
        if catalog_has_models_for_family(prev, focus_family) {
            return previous;
        }
    }
    if request.execution_location != Default::default() {
        return previous;
    }
    let requested_profile = request
        .account_profiles
        .iter()
        .find(|(family, _)| {
            crate::provider::canonical_provider_family(family) == Some(focus_family)
        })
        .map(|(_, profile_id)| profile_id.as_str());
    if let Some(profile_id) = requested_profile {
        let authority_owner =
            crate::account_profile::provider_account_authority_owner_user_id(config, owner_user_id);
        let Some(default_profile_id) = account_profiles
            .list(&authority_owner, Some(focus_family))
            .ok()
            .and_then(|profiles| {
                profiles
                    .into_iter()
                    .find(|profile| profile.is_default)
                    .map(|profile| profile.profile_id)
            })
        else {
            return previous;
        };
        if default_profile_id != profile_id {
            return previous;
        }
    }
    let broad_request = crate::local::GetProviderCatalogRequest::default();
    let broad_key = provider_catalog_cache_key(owner_user_id, &broad_request);
    let broad_revision = provider_catalog_revision(account_profiles, &broad_request);
    if let Some(broad) =
        provider_catalog_projection.cached_scoped_for_revision(&broad_key, &broad_revision)
    {
        if catalog_has_models_for_family(&broad, focus_family) {
            return Some(broad);
        }
    }
    previous
}

fn provider_matches_family(provider_id: &str, family: &str) -> bool {
    match crate::provider::canonical_provider_family(provider_id) {
        Some(canonical) => canonical == family,
        None => family == "opencode",
    }
}

fn catalog_has_models_for_family(
    catalog: &crate::provider::OpenCodeProviderCatalog,
    family: &str,
) -> bool {
    catalog.all.iter().any(|provider| {
        !provider.models.is_empty() && provider_matches_family(&provider.id, family)
    })
}

#[allow(clippy::too_many_arguments)]
fn page_needs_hydration(
    cached: &crate::provider::OpenCodeProviderCatalog,
    provider_catalog_projection: &ProviderCatalogProjectionStore,
    config: &crate::config::DaemonConfig,
    account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: &crate::local::GetProviderCatalogRequest,
    cache_key: &str,
    catalog_revision: &str,
) -> bool {
    if request == &Default::default() {
        // Warm-up deliberately leaves out account-free OpenCode. A disconnected
        // provider in `all` does not mean the person has a model to choose.
        return !cached.has_connected_models()
            && crate::provider::resolve_opencode_executable().is_ok();
    }
    let Some(focus_family) = request
        .provider
        .as_deref()
        .and_then(crate::provider::canonical_provider_family)
    else {
        return false;
    };
    if catalog_has_models_for_family(cached, focus_family) {
        return false;
    }
    let Some(fallback) = held_stored_fallback(
        provider_catalog_projection,
        config,
        account_profiles,
        owner_user_id,
        request,
        cache_key,
        catalog_revision,
    ) else {
        return false;
    };
    catalog_has_models_for_family(&fallback, focus_family)
}

// Called under the same per-scope load lock as picker and agent discovery.
// A scoped placeholder must never start the provider just by being rendered.
#[allow(clippy::too_many_arguments)]
fn load_page_catalog(
    projection: &ProviderCatalogProjectionStore,
    key: &str,
    revision: &str,
    config: crate::config::DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner: String,
    request: crate::local::GetProviderCatalogRequest,
    held: Option<crate::provider::OpenCodeProviderCatalog>,
) -> Result<crate::provider::OpenCodeProviderCatalog, DaemonError> {
    if request != Default::default() || crate::provider::resolve_opencode_executable().is_err() {
        return load_provider_catalog_stored(config, registry, owner, request, held);
    }
    let stored = load_provider_catalog_stored(
        config.clone(),
        registry.clone(),
        owner.clone(),
        request.clone(),
        held,
    )?;
    if stored.has_connected_models() || !projection.claim_initial_discovery(key, revision) {
        return Ok(stored);
    }
    load_provider_catalog_for(config, registry, owner, request, CatalogLoad::Requested)
}

fn hydrate_provider_catalog_stored_in_background(
    provider_catalog_projection: ProviderCatalogProjectionStore,
    config: crate::config::DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: crate::local::GetProviderCatalogRequest,
    cache_key: String,
) {
    let Some(generation) = provider_catalog_projection.begin_stored_hydration(&cache_key) else {
        return;
    };
    if crate::shutdown::in_progress() {
        provider_catalog_projection.finish_stored_hydration(&cache_key, generation);
        return;
    }
    tokio::spawn(async move {
        let _load_guard = provider_catalog_projection.lock_load(&cache_key).await;
        let catalog_revision = provider_catalog_revision(&registry, &request);
        if crate::shutdown::in_progress() {
            provider_catalog_projection.finish_stored_hydration(&cache_key, generation);
            return;
        }
        if let Some(cached) =
            provider_catalog_projection.cached_valid_for_revision(&cache_key, &catalog_revision)
        {
            if !page_needs_hydration(
                &cached,
                &provider_catalog_projection,
                &config,
                &registry,
                &owner_user_id,
                &request,
                &cache_key,
                &catalog_revision,
            ) {
                provider_catalog_projection.finish_stored_hydration(&cache_key, generation);
                return;
            }
        }
        let held_fallback = held_stored_fallback(
            &provider_catalog_projection,
            &config,
            &registry,
            &owner_user_id,
            &request,
            &cache_key,
            &catalog_revision,
        );
        let load_started = Instant::now();
        let projection = provider_catalog_projection.clone();
        let key = cache_key.clone();
        let revision = catalog_revision.clone();
        let result =
            crate::shutdown::spawn_blocking("provider catalog stored hydration", move || {
                let _stops = crate::shutdown::stop_cancels_this_thread();
                if crate::shutdown::cancelled() {
                    return Err(DaemonError::LocalTransport {
                        operation: "provider catalog stored hydration",
                        message: "cancelled because kernel shutdown started".to_string(),
                    });
                }
                load_page_catalog(
                    &projection,
                    &key,
                    &revision,
                    config,
                    registry,
                    owner_user_id,
                    request,
                    held_fallback,
                )
            })
            .await;
        match result {
            Ok(Ok(catalog)) => {
                crate::logging::info_with_fields(
                    "daemon.startup",
                    "provider catalog hydrated from stored state in background",
                    serde_json::json!({
                        "load_ms": load_started.elapsed().as_millis(),
                        "provider_count": catalog.all.len(),
                        "connected_provider_count": catalog.connected.len(),
                    }),
                );
                provider_catalog_projection.update_scoped_provisional_for_revision_if_generation(
                    &cache_key,
                    catalog,
                    generation,
                    Some(catalog_revision),
                );
            }
            Ok(Err(error)) => crate::logging::warn_with_fields(
                "daemon.startup",
                "provider catalog stored hydration failed",
                serde_json::json!({
                    "load_ms": load_started.elapsed().as_millis(),
                    "error": error.to_string(),
                }),
            ),
            Err(error) => crate::logging::warn_with_fields(
                "daemon.startup",
                "provider catalog stored hydration task failed",
                serde_json::json!({
                    "load_ms": load_started.elapsed().as_millis(),
                    "error": error.to_string(),
                }),
            ),
        }
        provider_catalog_projection.finish_stored_hydration(&cache_key, generation);
    });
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

        // Seed all three scopes once with model-v1 via picker open, then record
        // passive snapshot revisions (which hit the seeded list with 0 extra starts).
        let mut known_revisions = Vec::new();
        for scope in [&broad, &opencode_only, &explicit_account] {
            let _ = execute_get_provider_catalog_request(
                &projection,
                &config,
                &registry,
                &owner,
                scope.clone(),
            )
            .await
            .unwrap();
            projection.wait_for_refreshes_to_finish().await;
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
        // a passive page start starts 0 provider servers and shows the stored list;
        // opening the model picker refreshes live once to the new models.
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
        reset_log();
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
        assert!(snapshot.provider_catalog.is_some());
        let (passive_serves_v3, _) = read_starts();
        assert_eq!(
            passive_serves_v3, 0,
            "case (c): passive page start after sign-in must start 0 provider servers"
        );
        let seq_v3 = projection.change_sequence();
        let _ = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_change_after(seq_v3),
        )
        .await
        .expect("case (c): picker open after sign-in must refresh and notify");
        projection.wait_for_refreshes_to_finish().await;
        let resp = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog } = resp else {
            panic!("catalog expected");
        };
        assert!(
            models_in(&catalog).iter().any(|m| m == "model-v3"),
            "case (c): picker open after sign-in must return updated model-v3"
        );

        // Binary upgrade keeps the account's stored disk cache (no sign-out/invalidation):
        // a passive page start shows stored model-v3 with 0 provider starts, and opening
        // the model picker refreshes live to model-v4.
        crate::provider::shutdown_opencode_account_endpoints();
        std::fs::write(&model_file, "model-v4").unwrap();
        write_standin("rev-2-longer-binary-content");
        reset_log();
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
            "case (c): passive page start after binary upgrade must show stored model-v3"
        );
        let (passive_serves_v4, _) = read_starts();
        assert_eq!(
            passive_serves_v4, 0,
            "case (c): passive page start after binary upgrade must start 0 provider servers"
        );
        let seq_v4 = projection.change_sequence();
        let _ = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_change_after(seq_v4),
        )
        .await
        .expect("case (c): picker open after binary upgrade must refresh and notify");
        projection.wait_for_refreshes_to_finish().await;
        let resp = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ProviderCatalog { catalog } = resp else {
            panic!("catalog expected");
        };
        assert!(
            models_in(&catalog).iter().any(|m| m == "model-v4"),
            "case (c): picker open after binary upgrade must return updated model-v4"
        );

        // An agent requesting this list has the same freshness requirement as
        // a person opening it, even when no page is open.
        crate::provider::invalidate_opencode_account_endpoint(&owner, &profile_id);
        projection.age_all_for_test(Duration::from_secs(600));
        crate::provider::age_opencode_catalog_cache_for_test(
            &cache_root,
            &owner,
            &profile_id,
            Duration::from_secs(600),
        );
        std::fs::write(&model_file, "model-v5").unwrap();
        reset_log();
        assert!(
            peek_held_catalog(&projection, &registry, &owner, &opencode_only, true).needs_refresh,
            "agent must refresh a ten-minute-old list"
        );
        let HeldCatalog::Held(held) = held_catalog(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
            true,
        ) else {
            panic!("agent should still see the held list")
        };
        assert!(models_in(&held).iter().any(|m| m == "model-v4"));
        tokio::time::timeout(
            Duration::from_secs(10),
            projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("agent refresh must complete");
        let (updated, stale) = load_catalog_with_freshness(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only,
            false,
        )
        .await
        .unwrap();
        assert!(!stale);
        assert!(models_in(&updated).iter().any(|m| m == "model-v5"));
        assert_eq!(read_starts().0, 1, "agent discovery should refresh once");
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

    // Review P2 on #4265: a passive stored-only background hydration must never occupy
    // `refresh_in_progress` and swallow a concurrent live picker or agent refresh on the same scope.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn row2362_passive_stored_hydration_does_not_swallow_concurrent_picker_or_agent_refresh()
    {
        use std::os::unix::fs::PermissionsExt;

        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row2362-stored-vs-live-refresh");
        let bin = root.path().join("opencode");
        let log = root.path().join("starts.log");
        let model_file = root.path().join("model.txt");
        let state_root = root.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        std::fs::write(&model_file, "model-v1").unwrap();

        let write_standin = |tag: &str| {
            let script = format!(
                r#"#!/usr/bin/env python3
import http.server, json, os, sys
# {tag}
LOG = {log:?}
MODEL_FILE = {model_file:?}
args = sys.argv[1:]
if "--version" in args:
    print("opencode v2.6.7")
    sys.exit(0)
if "serve" in args:
    with open(LOG, "a") as f: f.write("serve\n")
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
        let owner = format!("row2362-race-owner-{}", rand::random::<u64>());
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
        let opencode_only = crate::local::GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            ..Default::default()
        };
        let cache_key = provider_catalog_cache_key(&owner, &opencode_only);

        let models_in = |catalog: &crate::provider::OpenCodeProviderCatalog| -> Vec<String> {
            catalog
                .all
                .iter()
                .flat_map(|provider| provider.models.keys().cloned())
                .collect()
        };
        let serve_starts = || -> usize {
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter(|line| *line == "serve")
                .count()
        };

        // 1. Prime cache with model-v1, age the OpenCode cache past PickerRefresh's 5-minute TTL
        // (still within 24h passive TTL) while keeping the same catalog_revision so PickerRefresh
        // takes the background-refresh path right beside a passive returning-client StoredOnly hydration.
        let _ = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        crate::provider::shutdown_opencode_account_endpoints();
        std::fs::write(&model_file, "model-v2").unwrap();
        crate::provider::age_opencode_catalog_cache_for_test(
            &cache_root,
            &owner,
            &profile_id,
            std::time::Duration::from_secs(600),
        );
        let _ = std::fs::remove_file(&log);
        projection.invalidate();

        // Hold `lock_load` so the passive StoredOnly task is deterministically in flight
        // when the picker open arrives.
        let load_guard = projection.lock_load(&cache_key).await;
        let passive = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: opencode_only.clone(),
                    known: Some(crate::local::ClientCatalogRevisions {
                        provider_accounts: String::new(),
                        provider_catalog: String::new(),
                        provider_commands: String::new(),
                        terminal_commands: String::new(),
                    }),
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = passive else {
            panic!("snapshot expected");
        };
        assert!(snapshot.provider_catalog.is_none());
        assert!(projection.any_refresh_in_flight());

        let _ = execute_get_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            opencode_only.clone(),
        )
        .await
        .unwrap();
        drop(load_guard);
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("both stored hydration and picker refresh must complete");
        assert!(
            serve_starts() >= 1,
            "PickerRefresh must not be swallowed by concurrent passive StoredOnly hydration"
        );
        let refreshed = projection
            .cached_scoped(&cache_key)
            .expect("refreshed catalog must be held");
        assert!(
            models_in(&refreshed)
                .iter()
                .any(|model| model == "model-v2"),
            "concurrent PickerRefresh must update projection to model-v2, got {:?}",
            models_in(&refreshed)
        );

        // 2. Same check for an agent's `held_catalog` arriving while passive StoredOnly
        // hydration is in flight on a cold scope after another upgrade to model-v3.
        crate::provider::shutdown_opencode_account_endpoints();
        std::fs::write(&model_file, "model-v3").unwrap();
        write_standin("rev-3-agent-concurrent-longer");
        let _ = std::fs::remove_file(&log);
        let cold_projection = ProviderCatalogProjectionStore::default();
        let load_guard = cold_projection.lock_load(&cache_key).await;
        let _ = execute_provider_catalog_request(
            &cold_projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: opencode_only.clone(),
                    known: Some(crate::local::ClientCatalogRevisions {
                        provider_accounts: String::new(),
                        provider_catalog: String::new(),
                        provider_commands: String::new(),
                        terminal_commands: String::new(),
                    }),
                },
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            held_catalog(
                &cold_projection,
                &config,
                &registry,
                &owner,
                opencode_only.clone(),
                true,
            ),
            HeldCatalog::Loading
        ));
        drop(load_guard);
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            cold_projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("both stored hydration and agent discovery must complete");
        assert!(
            serve_starts() >= 1,
            "agent held_catalog refresh must not be swallowed by passive StoredOnly hydration"
        );
        let agent_catalog = cold_projection
            .cached_scoped(&cache_key)
            .expect("agent discovery must populate projection");
        assert!(
            models_in(&agent_catalog)
                .iter()
                .any(|model| model == "model-v3"),
            "concurrent held_catalog must update projection to model-v3, got {:?}",
            models_in(&agent_catalog)
        );
    }

    // Review P2 on #4265: passive stored-only snapshots must project warmed default-profile
    // Codex models into scoped reads (without empty placeholders or spawns) and preserve Codex
    // across same-revision `projection.invalidate()` while advancing the cached generation.
    #[tokio::test]
    async fn row2362_passive_stored_read_projects_warmed_codex_and_preserves_it_across_invalidation(
    ) {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row2362-codex-stored-fallback");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let owner = format!("row2362-codex-owner-{}", rand::random::<u64>());
        let codex_profile = registry
            .create_managed(&owner, "codex", "Codex Default")
            .unwrap();
        registry
            .set_default(&owner, "codex", &codex_profile.profile_id)
            .unwrap();
        registry
            .update_observation(
                &owner,
                "codex",
                &codex_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();

        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let broad_request = crate::local::GetProviderCatalogRequest::default();
        let broad_key = provider_catalog_cache_key(&owner, &broad_request);
        let broad_revision = provider_catalog_revision(&registry, &broad_request);

        let codex_info = crate::provider::OpenCodeProviderInfo {
            id: "codex".to_string(),
            name: "Codex".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::from([(
                "gpt-5-codex".to_string(),
                crate::provider::OpenCodeProviderModel {
                    id: "gpt-5-codex".to_string(),
                    name: "GPT-5 Codex".to_string(),
                    status: "active".to_string(),
                    limit: None,
                    variants: BTreeMap::from([
                        ("low".to_string(), serde_json::json!({})),
                        ("high".to_string(), serde_json::json!({})),
                    ]),
                    aliases: Vec::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        };
        let mut warmed_broad = crate::provider::claude_provider_catalog();
        warmed_broad.connected.clear();
        warmed_broad.all.push(codex_info);
        warmed_broad
            .default
            .insert("codex".to_string(), "gpt-5-codex".to_string());
        warmed_broad.connected.push("codex".to_string());

        // Seed the warmed broad default catalog (as kernel boot warm_catalog does).
        assert!(
            projection.update_scoped_provisional_for_revision_if_generation(
                &broad_key,
                warmed_broad.clone(),
                projection.invalidation_generation(),
                Some(broad_revision.clone()),
            )
        );

        // 1. Cold scoped Codex page start (default profile) reuses warmed Codex models with 0 spawns.
        let scoped_codex = crate::local::GetProviderCatalogRequest {
            provider: Some("codex".into()),
            account_profiles: BTreeMap::from([("codex".into(), codex_profile.profile_id.clone())]),
            ..Default::default()
        };
        let scoped_resp = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_codex,
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = scoped_resp else {
            panic!("snapshot expected");
        };
        let scoped_catalog = snapshot
            .provider_catalog
            .expect("scoped codex snapshot must return catalog");
        let codex_entry = scoped_catalog
            .all
            .iter()
            .find(|provider| provider.id == "codex")
            .expect("scoped codex catalog must include codex");
        assert!(
            codex_entry.models.contains_key("gpt-5-codex"),
            "cold scoped Codex page start must inherit warmed models, got {:?}",
            codex_entry.models.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            scoped_catalog.default.get("codex").map(String::as_str),
            Some("gpt-5-codex")
        );

        // 2. Broad snapshot after same-revision `projection.invalidate()` (e.g. account rename)
        // must keep Codex models intact AND advance the cached generation so later passive reads hit.
        projection.invalidate();
        assert!(
            projection
                .cached_valid_for_revision(&broad_key, &broad_revision)
                .is_none(),
            "invalidation must advance generation"
        );
        let after_invalidate = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: broad_request,
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = after_invalidate else {
            panic!("snapshot expected");
        };
        let broad_catalog = snapshot
            .provider_catalog
            .expect("broad snapshot after invalidation must return catalog");
        let broad_codex = broad_catalog
            .all
            .iter()
            .find(|provider| provider.id == "codex")
            .expect("broad snapshot after same-revision invalidation must preserve codex");
        assert!(
            broad_codex.models.contains_key("gpt-5-codex"),
            "broad snapshot after same-revision invalidation must preserve codex models"
        );
        let cached_after = projection
            .cached_valid_for_revision(&broad_key, &broad_revision)
            .expect(
                "broad entry must advance to the current generation instead of staying stranded",
            );
        assert!(
            cached_after
                .all
                .iter()
                .any(|provider| provider.id == "codex"
                    && provider.models.contains_key("gpt-5-codex")),
            "advanced broad entry must still hold codex models"
        );
    }

    // Review P2 on #4265 (a260c4bd701): a cold scoped read before broad warm-up stores an empty
    // placeholder; once broad warm-up populates real models, the next passive read (both cold
    // `known: None` and returning `known: Some(...)`) must enrich the scoped entry from the warmed
    // broad catalog with 0 provider starts, for both Codex and OpenCode (including upstream ids).
    #[tokio::test]
    async fn row2362_scoped_placeholder_enriches_after_broad_warmup_with_zero_spawns() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestTempDir::new("row2362-placeholder-enrich-after-warmup");
        let state_root = root.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();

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
            ("CHARIOX_HOME", state_root.display().to_string()),
            (
                "CHARIOX_CLAUDE_BIN",
                root.path().join("no-claude").display().to_string(),
            ),
            (
                "CHARIOX_CODEX_BIN",
                root.path().join("no-codex").display().to_string(),
            ),
            (
                "CHARIOX_OPENCODE_BIN",
                root.path().join("no-opencode").display().to_string(),
            ),
        ]);

        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            state_root.join("profiles.json"),
        )
        .unwrap();
        let owner = format!("row2362-placeholder-owner-{}", rand::random::<u64>());
        let codex_profile = registry
            .create_managed(&owner, "codex", "Codex Default")
            .unwrap();
        registry
            .set_default(&owner, "codex", &codex_profile.profile_id)
            .unwrap();
        registry
            .update_observation(
                &owner,
                "codex",
                &codex_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let opencode_profile = registry
            .create_managed(&owner, "opencode", "OpenCode Default")
            .unwrap();
        registry
            .set_default(&owner, "opencode", &opencode_profile.profile_id)
            .unwrap();
        registry
            .update_observation(
                &owner,
                "opencode",
                &opencode_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();

        let config = DaemonConfigProjectionStore::new(crate::config::DaemonConfig::for_tests());
        let projection = ProviderCatalogProjectionStore::default();
        let broad_request = crate::local::GetProviderCatalogRequest::default();
        let broad_key = provider_catalog_cache_key(&owner, &broad_request);
        let broad_revision = provider_catalog_revision(&registry, &broad_request);

        let scoped_codex = crate::local::GetProviderCatalogRequest {
            provider: Some("codex".into()),
            account_profiles: BTreeMap::from([("codex".into(), codex_profile.profile_id.clone())]),
            ..Default::default()
        };
        let scoped_codex_key = provider_catalog_cache_key(&owner, &scoped_codex);
        let scoped_codex_revision = provider_catalog_revision(&registry, &scoped_codex);

        let scoped_opencode = crate::local::GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            account_profiles: BTreeMap::from([(
                "opencode".into(),
                opencode_profile.profile_id.clone(),
            )]),
            ..Default::default()
        };
        let scoped_opencode_key = provider_catalog_cache_key(&owner, &scoped_opencode);
        let scoped_opencode_revision = provider_catalog_revision(&registry, &scoped_opencode);

        // 1. Cold scoped reads BEFORE broad warm-up store empty placeholders with 0 spawns.
        let before_codex = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_codex.clone(),
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot {
            snapshot: before_codex_snap,
        } = before_codex
        else {
            panic!("snapshot expected");
        };
        let before_codex_cat = before_codex_snap.provider_catalog.expect("catalog");
        assert!(
            before_codex_cat
                .all
                .iter()
                .find(|provider| provider.id == "codex")
                .expect("placeholder codex entry")
                .models
                .is_empty(),
            "before broad warm-up, cold scoped Codex read must hold an empty placeholder"
        );

        let before_opencode = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_opencode.clone(),
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot {
            snapshot: before_opencode_snap,
        } = before_opencode
        else {
            panic!("snapshot expected");
        };
        let before_opencode_revisions = before_opencode_snap.revisions.clone();
        assert!(
            before_opencode_snap
                .provider_catalog
                .expect("catalog")
                .all
                .iter()
                .find(|provider| provider.id == "opencode")
                .expect("placeholder opencode entry")
                .models
                .is_empty(),
            "before broad warm-up, cold scoped OpenCode read must hold an empty placeholder"
        );

        // 2. Broad warm-up finishes and populates real Codex + OpenCode upstream models.
        let mut warmed_broad = crate::provider::claude_provider_catalog();
        warmed_broad.connected.clear();
        warmed_broad
            .all
            .push(crate::provider::OpenCodeProviderInfo {
                id: "codex".to_string(),
                name: "Codex".to_string(),
                remote_machine_aliases: Vec::new(),
                models: BTreeMap::from([(
                    "gpt-5-codex".to_string(),
                    crate::provider::OpenCodeProviderModel {
                        id: "gpt-5-codex".to_string(),
                        name: "GPT-5 Codex".to_string(),
                        status: "active".to_string(),
                        limit: None,
                        variants: BTreeMap::from([("high".to_string(), serde_json::json!({}))]),
                        aliases: Vec::new(),
                        service_tiers: Vec::new(),
                        default_service_tier: None,
                    },
                )]),
            });
        warmed_broad
            .all
            .push(crate::provider::OpenCodeProviderInfo {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                remote_machine_aliases: Vec::new(),
                models: BTreeMap::from([(
                    "gpt-5".to_string(),
                    crate::provider::OpenCodeProviderModel {
                        id: "gpt-5".to_string(),
                        name: "GPT-5".to_string(),
                        status: "active".to_string(),
                        limit: None,
                        variants: BTreeMap::new(),
                        aliases: Vec::new(),
                        service_tiers: Vec::new(),
                        default_service_tier: None,
                    },
                )]),
            });
        warmed_broad
            .default
            .insert("codex".to_string(), "gpt-5-codex".to_string());
        warmed_broad
            .default
            .insert("openai".to_string(), "gpt-5".to_string());
        warmed_broad.connected.push("codex".to_string());
        warmed_broad.connected.push("openai".to_string());
        assert!(
            projection.update_scoped_provisional_for_revision_if_generation(
                &broad_key,
                warmed_broad,
                projection.invalidation_generation(),
                Some(broad_revision),
            )
        );

        // 3. Second passive read (`known: None`) for Codex enriches from broad warm-up with 0 spawns.
        let after_codex = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_codex,
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot {
            snapshot: after_codex_snap,
        } = after_codex
        else {
            panic!("snapshot expected");
        };
        let after_codex_cat = after_codex_snap
            .provider_catalog
            .expect("enriched codex catalog expected");
        assert!(
            after_codex_cat
                .all
                .iter()
                .find(|provider| provider.id == "codex")
                .is_some_and(|provider| provider.models.contains_key("gpt-5-codex")),
            "second passive read after warm-up must show Codex models with 0 spawns, got {:?}",
            after_codex_cat
        );
        assert!(
            projection
                .cached_valid_for_revision(&scoped_codex_key, &scoped_codex_revision)
                .is_some_and(|cat| cat.all.iter().any(|provider| provider.id == "codex"
                    && provider.models.contains_key("gpt-5-codex"))),
            "scoped Codex cache entry must be upgraded to hold real models"
        );

        // 4. Returning-client passive read (`known: Some(...)`) for OpenCode enriches in the
        // background even when the warmed broad catalog carries an upstream provider id (`openai`)
        // instead of `opencode`, with 0 spawns.
        let returning_opencode = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_opencode.clone(),
                    known: Some(before_opencode_revisions),
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot {
            snapshot: returning_snap,
        } = returning_opencode
        else {
            panic!("snapshot expected");
        };
        assert!(
            returning_snap.provider_catalog.is_none(),
            "returning client keeps its known copy while stored enrichment runs in background"
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            projection.wait_for_refreshes_to_finish(),
        )
        .await
        .expect("background stored enrichment must complete");
        assert!(
            projection
                .cached_valid_for_revision(&scoped_opencode_key, &scoped_opencode_revision)
                .is_some_and(|cat| cat
                    .all
                    .iter()
                    .any(|provider| provider.id == "openai"
                        && provider.models.contains_key("gpt-5"))),
            "scoped OpenCode cache entry must be upgraded past empty placeholder to hold openai/gpt-5"
        );
        let after_opencode = execute_provider_catalog_request(
            &projection,
            &config,
            &registry,
            &owner,
            LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest {
                    scope: scoped_opencode,
                    known: None,
                },
            ),
        )
        .await
        .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot {
            snapshot: after_opencode_snap,
        } = after_opencode
        else {
            panic!("snapshot expected");
        };
        assert!(
            after_opencode_snap
                .provider_catalog
                .expect("catalog")
                .all
                .iter()
                .any(|provider| provider.id == "openai" && provider.models.contains_key("gpt-5")),
            "subsequent passive read must return enriched OpenCode upstream model with 0 spawns"
        );
    }
}
