// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(test)]
use super::super::api::ProviderCatalogExecutionLocation;
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::provider::{
    claude_provider_catalog_cached_with_max_age, claude_provider_catalog_stored,
    default_provider_command_catalogs, resolve_claude_executable, resolve_opencode_executable,
    CodexClient, OpenCodeClient, OpenCodeProviderCatalog, OpenCodeProviderInfo, ProviderAuthStatus,
};
use crate::runtime::bounded_process::BoundedCommandExt as _;
use chariox_relay::protocol::RelayMachinePresence;
use std::collections::BTreeMap;
use std::process::Command;
use std::thread;
use std::time::Duration;

use super::super::api::{
    GetProviderAuthStatusRequest, GetProviderCatalogRequest, LocalDaemonResponse,
    LogoutProviderRequest,
};
use super::blocking::block_on_relay_query;

mod opencode_console_sync;
mod opencode_model_cache;
use crate::runtime::bounded_process::capture as probe_capture;
pub use opencode_model_cache::prepare_opencode_model_cache;

// Silent/unasked merged provider catalog renewal waits 24 hours; explicit
// login/logout, profile changes, and binary upgrades invalidate it immediately.
pub const PROVIDER_CATALOG_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
// Opening the model picker renews lists older than 5 minutes (showing the old
// list immediately and running one shared refresh per account).
pub const PROVIDER_CATALOG_PICKER_FRESH_TTL: Duration = Duration::from_secs(300);

pub fn provider_command_catalogs_response() -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::ProviderCommandCatalogs {
        catalogs: default_provider_command_catalogs(),
    })
}

/// Who is asking for the catalog. A kernel's own startup warm-up must never start
/// a provider server for a provider nobody asked about; a passive snapshot read
/// (`StoredOnly`) never starts any provider CLI or server at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogLoad {
    /// A client (or an explicit account request) reads the catalog.
    Requested,
    /// Model picker opened: renew provider caches older than this age.
    RefreshIfOlderThan(Duration),
    /// The kernel warms its own copy before any client asks.
    Warmup,
    /// Passive page start / unlock: hydrate stored caches or built-in offline lists
    /// only, with zero provider process spawns.
    StoredOnly,
}

#[cfg(any(test, feature = "test-support"))]
pub fn load_provider_catalog(
    config: DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: GetProviderCatalogRequest,
) -> Result<OpenCodeProviderCatalog, DaemonError> {
    load_provider_catalog_for(
        config,
        registry,
        owner_user_id,
        request,
        CatalogLoad::Requested,
    )
}

fn check_catalog_load_cancelled() -> Result<(), DaemonError> {
    if crate::shutdown::cancelled() {
        return Err(DaemonError::LocalTransport {
            operation: "get_provider_catalog",
            message: "provider catalog load cancelled by kernel shutdown".to_string(),
        });
    }
    Ok(())
}

pub fn load_provider_catalog_for(
    config: DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: GetProviderCatalogRequest,
    load: CatalogLoad,
) -> Result<OpenCodeProviderCatalog, DaemonError> {
    load_provider_catalog_inner(config, registry, owner_user_id, request, load, None)
}

/// Loads the merged catalog strictly from stored memory/disk caches and offline
/// built-in fallbacks, never starting any provider CLI or server. When `held_fallback`
/// carries a same-revision or warmed default catalog, Codex and uncached OpenCode
/// entries reuse those real models instead of fabricating empty placeholders.
pub fn load_provider_catalog_stored(
    config: DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: GetProviderCatalogRequest,
    held_fallback: Option<OpenCodeProviderCatalog>,
) -> Result<OpenCodeProviderCatalog, DaemonError> {
    load_provider_catalog_inner(
        config,
        registry,
        owner_user_id,
        request,
        CatalogLoad::StoredOnly,
        held_fallback.as_ref(),
    )
}

fn held_provider_subset(
    held: &OpenCodeProviderCatalog,
    family: &str,
) -> Option<OpenCodeProviderCatalog> {
    let matches_family =
        |provider_id: &str| match crate::provider::canonical_provider_family(provider_id) {
            Some(canonical) => canonical == family,
            None => family == "opencode",
        };
    let all: Vec<OpenCodeProviderInfo> = held
        .all
        .iter()
        .filter(|provider| matches_family(&provider.id))
        .cloned()
        .collect();
    if all.is_empty() {
        return None;
    }
    let default = held
        .default
        .iter()
        .filter(|(provider_id, _)| matches_family(provider_id))
        .map(|(provider_id, model)| (provider_id.clone(), model.clone()))
        .collect();
    let connected = held
        .connected
        .iter()
        .filter(|provider_id| matches_family(provider_id))
        .cloned()
        .collect();
    Some(OpenCodeProviderCatalog {
        all,
        default,
        connected,
    })
}

fn load_provider_catalog_inner(
    config: DaemonConfig,
    registry: crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: String,
    request: GetProviderCatalogRequest,
    load: CatalogLoad,
    held_fallback: Option<&OpenCodeProviderCatalog>,
) -> Result<OpenCodeProviderCatalog, DaemonError> {
    check_catalog_load_cancelled()?;
    if config.provider_catalog_read_delay_ms > 0 {
        thread::sleep(Duration::from_millis(config.provider_catalog_read_delay_ms));
    }
    check_catalog_load_cancelled()?;

    let max_age = match load {
        CatalogLoad::RefreshIfOlderThan(limit) => Some(limit),
        CatalogLoad::Requested | CatalogLoad::Warmup | CatalogLoad::StoredOnly => None,
    };
    let stored_only = load == CatalogLoad::StoredOnly;
    let selected_profiles =
        resolve_catalog_profiles_for(&config, &registry, &owner_user_id, &request, load)?;
    let claude_catalog = if let Some(profile) = selected_profiles.get("claude") {
        let environment =
            registry.resolve_environment(&profile.owner_user_id, "claude", &profile.profile_id)?;
        let cache_root = config.private_runtime_state_root();
        if stored_only {
            let (catalog, _fresh) = claude_provider_catalog_stored(
                &cache_root,
                &profile.owner_user_id,
                &profile.profile_id,
                &environment,
            );
            catalog
        } else {
            claude_provider_catalog_cached_with_max_age(
                &cache_root,
                &profile.owner_user_id,
                &profile.profile_id,
                &environment,
                max_age,
            )
        }
    } else {
        // Signed-out or unselected Claude keeps its offline provider entries in
        // `all`/`default` for disconnected/slice fallback, but must not claim
        // to be connected just because the `claude` binary is installed on PATH.
        let mut catalog = crate::provider::claude_provider_catalog();
        catalog.connected.clear();
        catalog
    };
    check_catalog_load_cancelled()?;
    let mut catalogs = vec![claude_catalog];
    if crate::provider::dev_stub_enabled() {
        catalogs.push(dev_stub_provider_catalog());
    }
    let mut source_errors = Vec::new();

    if let Some(opencode_profile) = selected_profiles.get("opencode") {
        check_catalog_load_cancelled()?;
        let opencode_environment = registry.resolve_environment(
            &opencode_profile.owner_user_id,
            "opencode",
            &opencode_profile.profile_id,
        )?;
        let cache_root = config.private_runtime_state_root();
        if stored_only {
            if let Some((catalog, _fresh)) = crate::provider::load_stored_opencode_catalog(
                &cache_root,
                &opencode_profile.owner_user_id,
                &opencode_profile.profile_id,
                &opencode_environment,
            ) {
                catalogs.push(catalog);
            } else if let Some(held_opencode) =
                held_fallback.and_then(|held| held_provider_subset(held, "opencode"))
            {
                catalogs.push(held_opencode);
            } else if request
                .provider
                .as_deref()
                .and_then(crate::provider::canonical_provider_family)
                == Some("opencode")
            {
                let connected = if opencode_profile.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
                    || resolve_opencode_executable().is_ok()
                {
                    vec!["opencode".to_string()]
                } else {
                    Vec::new()
                };
                catalogs.push(OpenCodeProviderCatalog {
                    all: vec![OpenCodeProviderInfo {
                        id: "opencode".to_string(),
                        name: "OpenCode".to_string(),
                        models: BTreeMap::new(),
                        remote_machine_aliases: Vec::new(),
                    }],
                    default: BTreeMap::new(),
                    connected,
                });
            }
        } else {
            // Before the cache looks at the sign-in file: a new account's first start writes it, and the
            // list just read would count as outdated.
            let result = crate::provider::hand_over_opencode_sign_ins(&opencode_environment)
                .and_then(|()| {
                    crate::provider::load_or_fetch_opencode_catalog_with_max_age(
                        &cache_root,
                        &opencode_profile.owner_user_id,
                        &opencode_profile.profile_id,
                        &opencode_environment,
                        max_age,
                        || {
                            crate::provider::ensure_opencode_account_endpoint(
                                &opencode_profile.owner_user_id,
                                &opencode_profile.profile_id,
                                opencode_environment.clone(),
                            )
                            .and_then(|endpoint| OpenCodeClient::new("catalog", endpoint.as_str()))
                            .and_then(|client| client.provider_catalog())
                            .map(opencode_backend_catalog)
                        },
                    )
                });
            check_catalog_load_cancelled()?;
            append_catalog_source(
                "opencode",
                &request,
                result,
                &mut catalogs,
                &mut source_errors,
            )?;
        }
    }

    if let Some(codex_profile) = selected_profiles.get("codex") {
        check_catalog_load_cancelled()?;
        if stored_only {
            if let Some(held_codex) =
                held_fallback.and_then(|held| held_provider_subset(held, "codex"))
            {
                catalogs.push(held_codex);
            } else if request
                .provider
                .as_deref()
                .and_then(crate::provider::canonical_provider_family)
                == Some("codex")
            {
                let connected = if codex_profile.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
                {
                    vec!["codex".to_string()]
                } else {
                    Vec::new()
                };
                catalogs.push(OpenCodeProviderCatalog {
                    all: vec![OpenCodeProviderInfo {
                        id: "codex".to_string(),
                        name: "Codex".to_string(),
                        models: BTreeMap::new(),
                        remote_machine_aliases: Vec::new(),
                    }],
                    default: BTreeMap::new(),
                    connected,
                });
            }
        } else {
            let codex_environment = registry.resolve_environment(
                &codex_profile.owner_user_id,
                "codex",
                &codex_profile.profile_id,
            )?;
            let result = crate::provider::ensure_codex_account_endpoint(
                &codex_profile.owner_user_id,
                &codex_profile.profile_id,
                codex_environment,
            )
            .and_then(|endpoint| CodexClient::new("catalog", endpoint.as_str()))
            .and_then(|client| client.provider_catalog());
            check_catalog_load_cancelled()?;
            append_catalog_source("codex", &request, result, &mut catalogs, &mut source_errors)?;
        }
    }

    if let Some(antigravity_profile) = selected_profiles.get("antigravity") {
        check_catalog_load_cancelled()?;
        let antigravity_environment = registry.resolve_environment(
            &antigravity_profile.owner_user_id,
            "antigravity",
            &antigravity_profile.profile_id,
        )?;
        let cache_root = config.private_runtime_state_root();
        let antigravity_catalog = if stored_only {
            let (catalog, _fresh) = crate::provider::antigravity_provider_catalog_stored(
                &cache_root,
                &antigravity_profile.owner_user_id,
                &antigravity_profile.profile_id,
                &antigravity_environment,
            );
            catalog
        } else {
            crate::provider::antigravity_provider_catalog_cached_with_max_age(
                &cache_root,
                &antigravity_profile.owner_user_id,
                &antigravity_profile.profile_id,
                &antigravity_environment,
                max_age,
            )
        };
        check_catalog_load_cancelled()?;
        catalogs.push(antigravity_catalog);
    }

    check_catalog_load_cancelled()?;
    let remote_machines = if config.relay_url.is_some() && config.relay_token.is_some() {
        match block_on_relay_query(crate::transport::relay_discovery::list_live_machines(
            &config,
        )) {
            Ok(machines) => machines,
            Err(error) => {
                source_errors.push(format!("relay live machines: {error}"));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let approved_remote_machines =
        approved_live_remote_machines(&remote_machines, &config.host_machine_id);
    if !source_errors.is_empty() {
        crate::logging::warn_with_fields(
            "daemon.local",
            "Some provider catalog sources were unavailable",
            serde_json::json!({
                "source_errors": &source_errors,
            }),
        );
    }

    let mut catalog = merge_provider_catalogs(catalogs)
        .or_else(|| {
            remote_only_provider_catalog(&approved_remote_machines, &config.host_machine_id)
        })
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "get_provider_catalog",
            message: if source_errors.is_empty() {
                "no provider catalog sources were reachable".to_string()
            } else {
                format!(
                    "no provider catalog sources were reachable: {}",
                    source_errors.join("; ")
                )
            },
        })?;
    annotate_remote_machine_providers(
        &mut catalog,
        &approved_remote_machines,
        &config.host_machine_id,
    );
    crate::logging::info_with_fields(
        "daemon.local",
        "Retrieved merged provider catalog",
        serde_json::json!({
            "provider_count": catalog.all.len(),
            "model_count": catalog.all.iter().map(|provider| provider.models.len()).sum::<usize>(),
            "remote_provider_count": catalog.all.iter().filter(|provider| !provider.remote_machine_aliases.is_empty()).count(),
            "connected": &catalog.connected,
        }),
    );
    Ok(catalog)
}

fn append_catalog_source(
    provider: &str,
    request: &GetProviderCatalogRequest,
    result: Result<OpenCodeProviderCatalog, DaemonError>,
    catalogs: &mut Vec<OpenCodeProviderCatalog>,
    source_errors: &mut Vec<String>,
) -> Result<(), DaemonError> {
    match result {
        Ok(catalog) => catalogs.push(catalog),
        Err(error)
            if request
                .provider
                .as_deref()
                .and_then(crate::provider::canonical_provider_family)
                == Some(provider) =>
        {
            if matches!(
                error,
                DaemonError::LocalTransport {
                    operation: crate::provider::OPENCODE_CATALOG_START,
                    ..
                }
            ) {
                return Err(error);
            }
            return Err(DaemonError::LocalTransport {
                operation: "get_provider_catalog",
                message: format!("{provider} catalog is unavailable: {error}. Check the provider account and retry."),
            });
        }
        Err(error) => source_errors.push(format!("{provider} catalog: {error}")),
    }
    Ok(())
}

#[cfg(test)]
fn resolve_catalog_profiles(
    config: &DaemonConfig,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: &GetProviderCatalogRequest,
) -> Result<BTreeMap<String, crate::account_profile::ProviderAccountProfile>, DaemonError> {
    resolve_catalog_profiles_for(
        config,
        registry,
        owner_user_id,
        request,
        CatalogLoad::Requested,
    )
}

fn resolve_catalog_profiles_for(
    config: &DaemonConfig,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: &GetProviderCatalogRequest,
    load: CatalogLoad,
) -> Result<BTreeMap<String, crate::account_profile::ProviderAccountProfile>, DaemonError> {
    let focus_provider = request
        .provider
        .as_deref()
        .and_then(crate::provider::canonical_provider_family);
    if let Some(provider) = request.provider.as_deref() {
        crate::provider::canonical_provider_family(provider).ok_or_else(|| {
            DaemonError::LocalTransport {
                operation: "get_provider_catalog",
                message: format!("unsupported provider `{provider}` in catalog request"),
            }
        })?;
    }
    let mut overrides = BTreeMap::new();
    for (provider, profile_id) in &request.account_profiles {
        let provider = crate::provider::canonical_provider_family(provider).ok_or_else(|| {
            DaemonError::LocalTransport {
                operation: "get_provider_catalog",
                message: format!("unsupported provider `{provider}` in account profile selection"),
            }
        })?;
        if overrides
            .insert(provider.to_string(), profile_id.clone())
            .is_some()
        {
            return Err(DaemonError::LocalTransport {
                operation: "get_provider_catalog",
                message: format!(
                    "provider `{provider}` has more than one account profile selection"
                ),
            });
        }
    }

    let mut selected = BTreeMap::new();
    for provider in crate::provider::PROVIDER_IDS {
        if focus_provider.is_some_and(|focus| focus != provider) {
            continue;
        }
        let profile = if let Some(profile_id) = overrides.get(provider) {
            let owner = crate::account_profile::provider_account_authority_owner_for_profile(
                config,
                registry,
                owner_user_id,
                provider,
                profile_id,
            )?;
            Some(registry.get(&owner, provider, profile_id)?)
        } else {
            let owner = crate::account_profile::provider_account_authority_owner_user_id(
                config,
                owner_user_id,
            );
            registry
                .list(&owner, Some(provider))?
                .into_iter()
                .find(|profile| profile.is_default)
        };
        let Some(profile) = profile else {
            if focus_provider == Some(provider) {
                return Err(DaemonError::LocalTransport {
                    operation: "get_provider_catalog",
                    message: format!(
                        "provider `{provider}` does not have a registered default account profile"
                    ),
                });
            }
            // MP-08 / MP-10 / MP-11: a new collaborator has only their own linked profiles.
            // Unconfigured providers cannot hide the configured providers or borrow owner accounts.
            continue;
        };
        // Native defaults exist before a login does. Broad reads (including startup
        // warm-up) must not keep a provider server alive for an empty placeholder.
        // An explicit provider/account request still starts it on demand.
        // OpenCode is the exception once installed: its free models need no
        // account, so a signed-out default profile still has models to offer.
        // Offering them takes its server, so only a client read does that; the
        // startup warm-up leaves it out and its copy is revalidated by the
        // first client read (see `ProviderCatalogProjectionStore`).
        if ((profile.origin == crate::account_profile::ProviderAccountProfileOrigin::Default
            && profile.auth_state
                != crate::account_profile::ProviderAccountAuthState::Authenticated)
            || profile.auth_state
                == crate::account_profile::ProviderAccountAuthState::NotConfigured)
            && focus_provider != Some(provider)
            && !overrides.contains_key(provider)
            && !(provider == "opencode"
                && load != CatalogLoad::Warmup
                && resolve_opencode_executable().is_ok())
        {
            continue;
        }
        selected.insert(provider.to_string(), profile);
    }
    Ok(selected)
}

pub fn provider_auth_status_response(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: GetProviderAuthStatusRequest,
    config: &DaemonConfig,
) -> Result<LocalDaemonResponse, DaemonError> {
    let status = observe_provider_auth_status(
        registry,
        owner_user_id,
        &request.provider,
        &request.account_profile,
        config,
    )?;
    Ok(LocalDaemonResponse::ProviderAuthStatus { status })
}

pub fn observe_provider_auth_status(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
) -> Result<ProviderAuthStatus, DaemonError> {
    let profile = registry.get(owner_user_id, provider, account_profile)?;
    let environment = registry.resolve_environment(owner_user_id, provider, &profile.profile_id)?;
    match crate::provider::canonical_provider_family(provider) {
        Some("codex") => {
            let retained_login = codex_has_retained_login(&environment);
            let endpoint = crate::provider::ensure_codex_account_endpoint(
                owner_user_id,
                &profile.profile_id,
                environment,
            )?;
            let client = CodexClient::new("provider-auth", &endpoint)?;
            let status = explain_missing_codex_login(
                client.auth_status(&profile.profile_id)?,
                &profile,
                retained_login,
            );
            update_profile_auth_observation(registry, owner_user_id, &status)?;
            Ok(status)
        }
        Some("claude") => {
            let status = claude_profile_auth_status(
                registry,
                owner_user_id,
                provider,
                &profile,
                &environment,
                config,
            )?;
            update_profile_auth_observation(registry, owner_user_id, &status)?;
            Ok(status)
        }
        Some("opencode") => {
            let observed_at_ms = crate::session::unix_epoch_ms();
            let observed = observe_opencode_profile(
                owner_user_id,
                &profile.profile_id,
                &environment,
                observed_at_ms,
                true,
            )?;
            update_profile_auth_observation(registry, owner_user_id, &observed.status)?;
            registry.update_services(
                owner_user_id,
                "opencode",
                &profile.profile_id,
                observed.services,
            )?;
            Ok(observed.status)
        }
        Some("antigravity") => {
            let status = crate::provider::antigravity_auth_status(
                owner_user_id,
                &profile.profile_id,
                &environment,
            )?;
            // Populate the non-secret companion project ID via official `agy usage --json`
            // if missing so duplicate-account detection works on standalone status checks too.
            if status.auth_state == "authenticated"
                && !antigravity_has_cached_project_id(&environment)
            {
                let _ = crate::provider::read_antigravity_account_usage(
                    &profile.profile_id,
                    &environment,
                );
            }
            update_profile_auth_observation(registry, owner_user_id, &status)?;
            Ok(status)
        }
        _ => Err(unsupported_auth_provider(
            "get_provider_auth_status",
            provider,
        )),
    }
}

fn antigravity_has_cached_project_id(environment: &BTreeMap<String, String>) -> bool {
    let Some(gemini_dir) = environment
        .get("ANTIGRAVITY_GEMINI_DIR")
        .map(String::as_str)
        .filter(|dir| !dir.is_empty())
    else {
        return false;
    };
    let path = std::path::Path::new(gemini_dir)
        .join("antigravity-acp")
        .join("cache")
        .join("default_project_id.txt");
    std::fs::read_to_string(path)
        .ok()
        .is_some_and(|contents| !contents.trim().is_empty())
}

/// Automatic refreshes cannot fetch setup-token usage and must not turn an
/// already enrolled account into Error because an optional probe failed.
pub fn refresh_provider_account_profile_with_config(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
    if let Some(profile) =
        saved_claude_token_observation(registry, owner_user_id, provider, account_profile)?
    {
        return Ok(profile);
    }
    refresh_provider_account_profile_observation(
        registry,
        owner_user_id,
        provider,
        account_profile,
        config,
        false,
        true,
    )
}

pub fn refresh_provider_account_profile_after_login(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
    sync_opencode_companion: bool,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
    if let Some(profile) =
        saved_claude_token_observation(registry, owner_user_id, provider, account_profile)?
    {
        return Ok(profile);
    }
    refresh_provider_account_profile_observation(
        registry,
        owner_user_id,
        provider,
        account_profile,
        config,
        false,
        sync_opencode_companion,
    )
}

pub fn refresh_opencode_account_for_usage(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    account_profile: &str,
    _config: &DaemonConfig,
) -> Result<crate::account_profile::ProviderAccountUsageSnapshot, DaemonError> {
    let profile = registry.get(owner_user_id, "opencode", account_profile)?;
    let environment =
        registry.resolve_environment(owner_user_id, "opencode", &profile.profile_id)?;
    let observed_at_ms = crate::session::unix_epoch_ms();
    let observed = observe_opencode_profile(
        owner_user_id,
        &profile.profile_id,
        &environment,
        observed_at_ms,
        true,
    )?;
    // Preserve the saved usage snapshot until ProviderUsageRefresher validates
    // the fresh reading: companion enrollment and auth metadata still update,
    // while a transient Go probe failure cannot erase previously saved Go meters.
    let updated = registry.update_observation(
        owner_user_id,
        &observed.status.provider,
        &observed.status.account_profile,
        auth_state_from_status(&observed.status.auth_state),
        observed.status.identity_summary,
        observed.status.plan,
        observed.status.detected_version,
        None,
    )?;
    let _ = registry.update_services(
        owner_user_id,
        "opencode",
        &updated.profile_id,
        observed.services,
    )?;
    if matches!(observed.go_usage, OpenCodeGoUsage::Unavailable) {
        return Ok(
            crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
                &profile.profile_id,
                "opencode",
            ),
        );
    }
    Ok(opencode_usage_snapshot(
        &profile.profile_id,
        &environment,
        observed.go_usage,
        observed_at_ms,
    ))
}

fn saved_claude_token_observation(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
) -> Result<Option<crate::account_profile::ProviderAccountProfile>, DaemonError> {
    let profile = registry.get(owner_user_id, provider, account_profile)?;
    let source_profile_id =
        registry.credential_source_profile_id(owner_user_id, provider, &profile.profile_id)?;
    if crate::provider::canonical_provider_family(provider) == Some("claude")
        && crate::provider::provider_account_credential_registered(
            owner_user_id,
            provider,
            &source_profile_id,
        )?
    {
        return Ok(Some(profile));
    }
    Ok(None)
}

/// MP-08 / MP-11: publication startup observes native auth without an optional
/// usage probe. Enrolled tokens share the automatic refresh's saved-state gate.
pub fn refresh_provider_account_auth_with_config(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
) -> Result<(), DaemonError> {
    if saved_claude_token_observation(registry, owner_user_id, provider, account_profile)?.is_some()
    {
        return Ok(());
    }
    observe_provider_auth_status(registry, owner_user_id, provider, account_profile, config)
        .map(|_| ())
}

pub fn refresh_provider_account_profile_explicitly(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
    refresh_provider_account_profile_observation(
        registry,
        owner_user_id,
        provider,
        account_profile,
        config,
        true,
        true,
    )
}

fn refresh_provider_account_profile_observation(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    config: &DaemonConfig,
    reload_codex_endpoint: bool,
    sync_opencode_companion: bool,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
    let profile = registry.get(owner_user_id, provider, account_profile)?;
    let environment = registry.resolve_environment(owner_user_id, provider, &profile.profile_id)?;
    let provider_family = crate::provider::canonical_provider_family(provider);
    let mut opencode_services = None;
    let mut preserve_existing_usage = false;
    let (status, usage) = match provider_family {
        Some("codex") => {
            // The official app-server caches its login at startup. An explicit
            // account refresh must observe a native login imported since the
            // catalog last started this profile's utility server.
            // MP-08 / MP-10 / MP-11: automatic login observations must retain
            // the native server that owns the pending device challenge.
            if reload_codex_endpoint {
                crate::provider::invalidate_codex_account_endpoint(
                    owner_user_id,
                    &profile.profile_id,
                );
            }
            let retained_login = codex_has_retained_login(&environment);
            let endpoint = crate::provider::ensure_codex_account_endpoint(
                owner_user_id,
                &profile.profile_id,
                environment,
            )?;
            let client = CodexClient::new("provider-account-refresh", endpoint)?;
            let status = explain_missing_codex_login(
                client.auth_status(&profile.profile_id)?,
                &profile,
                retained_login,
            );
            let usage = if status.auth_state == "authenticated" {
                client.usage_snapshot(&profile.profile_id)?
            } else {
                crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
                    &profile.profile_id,
                    "codex",
                )
            };
            (status, usage)
        }
        Some("claude") => {
            if reload_codex_endpoint {
                crate::provider::invalidate_claude_account_catalog(
                    owner_user_id,
                    &profile.profile_id,
                );
            }
            let status = claude_profile_auth_status(
                registry,
                owner_user_id,
                provider,
                &profile,
                &environment,
                config,
            )?;
            // The kernel's usage refresher owns Claude's plan windows; a status
            // check never reads them.
            let usage = profile
                .usage
                .clone()
                .reconciled_freshness(crate::session::unix_epoch_ms());
            (status, usage)
        }
        Some("opencode") => {
            if reload_codex_endpoint {
                crate::provider::invalidate_opencode_account_endpoint(
                    owner_user_id,
                    &profile.profile_id,
                );
            }
            let observed_at_ms = crate::session::unix_epoch_ms();
            let observed = observe_opencode_profile(
                owner_user_id,
                &profile.profile_id,
                &environment,
                observed_at_ms,
                sync_opencode_companion,
            )?;
            opencode_services = Some(observed.services);
            preserve_existing_usage = matches!(observed.go_usage, OpenCodeGoUsage::Unavailable)
                && profile
                    .usage
                    .meters
                    .iter()
                    .any(|meter| meter.source == "opencode.go_usage");
            let usage = opencode_usage_snapshot(
                &profile.profile_id,
                &environment,
                observed.go_usage,
                observed_at_ms,
            );
            (observed.status, usage)
        }
        Some("antigravity") => {
            if reload_codex_endpoint {
                crate::provider::invalidate_antigravity_account_catalog(
                    owner_user_id,
                    &profile.profile_id,
                );
            }
            let status = crate::provider::antigravity_auth_status(
                owner_user_id,
                &profile.profile_id,
                &environment,
            )?;
            let usage = if status.auth_state == "authenticated" {
                crate::provider::read_antigravity_account_usage(&profile.profile_id, &environment)
                    .unwrap_or_else(|error| {
                        tracing::debug!(
                            profile_id = %profile.profile_id,
                            %error,
                            "Antigravity account usage read unavailable during profile refresh"
                        );
                        crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
                            &profile.profile_id,
                            "antigravity",
                        )
                    })
            } else {
                crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
                    &profile.profile_id,
                    "antigravity",
                )
            };
            (status, usage)
        }
        _ => {
            return Err(unsupported_auth_provider(
                "refresh provider account",
                provider,
            ));
        }
    };
    let updated = registry.update_observation(
        owner_user_id,
        &status.provider,
        &status.account_profile,
        auth_state_from_status(&status.auth_state),
        status.identity_summary,
        status.plan,
        status.detected_version,
        (!preserve_existing_usage).then_some(usage),
    )?;
    if let Some(services) = opencode_services {
        registry.update_services(owner_user_id, "opencode", &updated.profile_id, services)
    } else {
        Ok(updated)
    }
}

// MP-08 / MP-11: verify the exact currently selected token on explicit status
// and refresh requests. Native-login timestamps and handles are not token proof.
fn claude_profile_auth_status(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile: &crate::account_profile::ProviderAccountProfile,
    profile_environment: &BTreeMap<String, String>,
    config: &DaemonConfig,
) -> Result<ProviderAuthStatus, DaemonError> {
    let source_profile_id =
        registry.credential_source_profile_id(owner_user_id, provider, &profile.profile_id)?;
    if !crate::provider::provider_account_credential_registered(
        owner_user_id,
        provider,
        &source_profile_id,
    )? {
        return claude_auth_status(provider, &profile.profile_id, profile_environment);
    }
    // Explicit logout fences the retained enrollment until the user signs in.
    if profile.auth_state == crate::account_profile::ProviderAccountAuthState::NotConfigured {
        return Ok(ProviderAuthStatus {
            provider: provider.to_string(),
            account_profile: profile.profile_id.clone(),
            auth_state: "not_logged_in".into(),
            identity_summary: None,
            plan: None,
            detected_version: profile.detected_provider_version.clone(),
            login_hint: Some("Log in through Provider Accounts".into()),
        });
    }
    // Local availability says nothing about the enrolled token. In particular,
    // an idle locked Vault must not erase the previous authentication proof.
    let secrets = crate::provider::resolve_provider_account_credentials(
        config,
        owner_user_id,
        provider,
        &source_profile_id,
    )?;
    let executable = resolve_claude_executable()?;
    let mut environment = profile_environment.clone();
    for (name, value) in secrets.iter() {
        environment.insert(name.to_string(), value.to_string());
    }
    let checked = crate::provider::verify_claude_setup_token(&executable, &environment);
    if let Some(value) = environment.get_mut(crate::provider::CLAUDE_OAUTH_TOKEN_ENV) {
        zeroize::Zeroize::zeroize(value);
    }
    let mut rejected = matches!(
        &checked,
        Err(crate::provider::ClaudeCredentialCheckError::Rejected)
    );
    let verified = match checked {
        Err(error @ crate::provider::ClaudeCredentialCheckError::Inconclusive(_)) => {
            return Err(error.into_daemon_error())
        }
        checked => {
            // Local unavailability on reread still says nothing about the token.
            let current = crate::provider::resolve_provider_account_credentials(
                config,
                owner_user_id,
                provider,
                &source_profile_id,
            )?;
            if current.iter().eq(secrets.iter()) {
                checked.map_err(|error| error.into_daemon_error())
            } else {
                rejected = false;
                Err(DaemonError::LocalTransport {
                    operation: "verify Claude setup token",
                    message:
                        "Claude setup token changed during verification; refresh the account again"
                            .into(),
                })
            }
        }
    };
    if let Err(error) = verified {
        // Definitive rejection skips another check; a replacement needs verification.
        // Local and transient failures above preserve the saved observation.
        registry.update_observation(
            owner_user_id,
            provider,
            &profile.profile_id,
            if rejected {
                crate::account_profile::ProviderAccountAuthState::Expired
            } else {
                crate::account_profile::ProviderAccountAuthState::Error
            },
            None,
            None,
            None,
            None,
        )?;
        return Err(error);
    }
    Ok(ProviderAuthStatus {
        provider: provider.to_string(),
        account_profile: profile.profile_id.clone(),
        auth_state: "authenticated".into(),
        identity_summary: None,
        plan: None,
        detected_version: claude_version().ok(),
        login_hint: None,
    })
}

fn claude_auth_status(
    provider: &str,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<ProviderAuthStatus, DaemonError> {
    let executable = resolve_claude_executable()?;
    let mut command = crate::provider::managed_isolated_utility_command(
        executable.display().to_string(),
        vec![
            "auth".to_string(),
            "status".to_string(),
            "--json".to_string(),
        ],
        environment.clone(),
        None,
        "claude:auth-status",
    )?;
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_CUSTOM_HEADERS",
    ] {
        command.env_remove(name);
    }
    let output = bounded_status_output(command, "Claude auth status")?;
    // The managed launcher can fail before Claude executes. Exit 1 alone
    // therefore does not establish that the user's account is logged out.
    // Never include provider stdout/stderr in the diagnostic: it may contain
    // credential material even when the command failed.
    let verification_error = || {
        DaemonError::LocalTransport {
        operation: "get_provider_auth_status",
        message: format!(
            "Claude authentication verification failed ({}): no valid authentication status. Check the provider launcher and configuration before signing in again.",
            output.status
        ),
    }
    };
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| verification_error())?;
    let logged_in = value.get("loggedIn").and_then(serde_json::Value::as_bool);
    match (output.status.code(), logged_in) {
        (Some(0), Some(_)) | (Some(1), Some(false)) => {}
        _ => return Err(verification_error()),
    }
    Ok(claude_auth_status_from_value(
        provider,
        account_profile,
        &value,
        claude_version().ok(),
    ))
}

/// A provider status, version or usage probe answers in seconds. A stalled one
/// must not hold its caller, such as the post-import refresh, forever: past the
/// deadline the owned process and inherited pipe writers are stopped.
const PROVIDER_STATUS_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

fn bounded_status_output(
    command: Command,
    label: &str,
) -> Result<std::process::Output, DaemonError> {
    bounded_output(command, label, PROVIDER_STATUS_PROBE_TIMEOUT)
}

fn bounded_output(
    command: Command,
    label: &str,
    timeout: Duration,
) -> Result<std::process::Output, DaemonError> {
    probe_capture::capture(command, timeout).map_err(|error| DaemonError::LocalTransport {
        operation: "get_provider_auth_status",
        message: match error {
            probe_capture::CaptureError::TimedOut => format!(
                "{label} did not answer within {}s; authentication state is inconclusive",
                timeout.as_secs()
            ),
            probe_capture::CaptureError::OutputLimit => format!(
                "{label} exceeded the {} byte output limit; authentication state is inconclusive",
                probe_capture::OUTPUT_LIMIT
            ),
            probe_capture::CaptureError::Io(error) => format!("failed to capture {label}: {error}"),
        },
    })
}

struct ObservedOpenCodeProfile {
    status: ProviderAuthStatus,
    services: Vec<crate::account_profile::ProviderAccountService>,
    /// What the account's plan reports. Local token counts are read only for a usage request
    /// (`opencode_usage_snapshot`): they start OpenCode once more.
    go_usage: OpenCodeGoUsage,
}

fn observe_opencode_profile(
    owner_user_id: &str,
    profile_id: &str,
    environment: &BTreeMap<String, String>,
    observed_at_ms: u64,
    sync_companion: bool,
) -> Result<ObservedOpenCodeProfile, DaemonError> {
    crate::provider::refresh_opencode_sign_ins(environment)?;
    let go_key = opencode_provider_api_key(environment, "opencode-go");
    let zen_key = opencode_provider_api_key(environment, "opencode");
    let go_probe = match (go_key, zen_key) {
        (Some(go_key), zen_key) => {
            let probe = opencode_go_probe_for_key(&go_key, observed_at_ms);
            if sync_companion
                && zen_key.is_none()
                && matches!(
                    probe.usage,
                    OpenCodeGoUsage::Available(_) | OpenCodeGoUsage::VerifiedWithoutMeters
                )
                && opencode_console_key_accepted_by_zen(&go_key)
            {
                if let Err(error) =
                    crate::provider::add_opencode_key(environment, "opencode", &go_key)
                {
                    crate::logging::warn_with_fields(
                        "provider.account",
                        "OpenCode Console Zen companion enrollment did not finish during refresh",
                        serde_json::json!({
                            "account_profile": profile_id,
                            "error": error.to_string(),
                        }),
                    );
                } else {
                    crate::provider::invalidate_opencode_account_endpoint(
                        owner_user_id,
                        profile_id,
                    );
                }
            }
            probe
        }
        (None, Some(zen_key)) if sync_companion => {
            let probe = opencode_go_probe_for_key(&zen_key, observed_at_ms);
            match &probe.usage {
                OpenCodeGoUsage::Available(_) | OpenCodeGoUsage::VerifiedWithoutMeters => {
                    if let Err(error) =
                        crate::provider::add_opencode_key(environment, "opencode-go", &zen_key)
                    {
                        crate::logging::warn_with_fields(
                            "provider.account",
                            "OpenCode Console Go companion enrollment did not finish during refresh",
                            serde_json::json!({
                                "account_profile": profile_id,
                                "error": error.to_string(),
                            }),
                        );
                        OpenCodeGoProbe {
                            usage: OpenCodeGoUsage::MissingKey,
                            identity: probe.identity,
                        }
                    } else {
                        crate::provider::invalidate_opencode_account_endpoint(
                            owner_user_id,
                            profile_id,
                        );
                        probe
                    }
                }
                OpenCodeGoUsage::Rejected => {
                    if opencode_console_key_accepted_by_zen(&zen_key) {
                        OpenCodeGoProbe {
                            usage: OpenCodeGoUsage::MissingKey,
                            identity: None,
                        }
                    } else {
                        probe
                    }
                }
                OpenCodeGoUsage::NotEntitled
                | OpenCodeGoUsage::Unavailable
                | OpenCodeGoUsage::MissingKey => probe,
            }
        }
        (None, _) => OpenCodeGoProbe {
            usage: OpenCodeGoUsage::MissingKey,
            identity: None,
        },
    };
    let services = observed_opencode_services(environment, &go_probe.usage);
    let status = opencode_auth_status(
        profile_id,
        environment,
        &services,
        go_probe.identity.as_deref(),
    )?;
    Ok(ObservedOpenCodeProfile {
        status,
        services,
        go_usage: go_probe.usage,
    })
}

fn opencode_auth_status(
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    services: &[crate::account_profile::ProviderAccountService],
    go_identity: Option<&str>,
) -> Result<ProviderAuthStatus, DaemonError> {
    let executable = resolve_opencode_executable()?;
    let credential_inspection = inspect_opencode_credentials(environment);
    use crate::account_profile::ProviderAccountAuthState;
    let auth_state = if services
        .iter()
        .any(|service| service.auth_state == ProviderAccountAuthState::Authenticated)
    {
        "authenticated"
    } else if services
        .iter()
        .any(|service| service.auth_state == ProviderAccountAuthState::Unknown)
    {
        "unknown"
    } else if services
        .iter()
        .any(|service| service.auth_state == ProviderAccountAuthState::Error)
    {
        "error"
    } else {
        "not_logged_in"
    };
    let auth_document = crate::provider::opencode_sign_ins(environment);
    let identity_summary =
        opencode_console_sync::opencode_identity_summary(auth_document.as_ref(), None)
            .or_else(|| go_identity.map(str::to_string));
    let plan = opencode_console_sync::opencode_plan_summary(services);
    Ok(ProviderAuthStatus {
        provider: "opencode".to_string(),
        auth_state: auth_state.to_string(),
        account_profile: account_profile.to_string(),
        // A generic phrase is not an account identity. Treating it as one
        // would collapse distinct OpenCode profiles during duplicate checks.
        identity_summary,
        plan,
        login_hint: Some(
            if credential_inspection == OpenCodeCredentialInspection::Malformed {
                "Stored OpenCode credentials are malformed; reauthenticate this account."
                    .to_string()
            } else {
                "Use Provider Accounts to run `opencode auth login` for this account.".to_string()
            },
        ),
        detected_version: crate::provider::installed_opencode_version(&executable),
    })
}

fn opencode_usage_snapshot(
    account_profile: &str,
    environment: &BTreeMap<String, String>,
    go_usage: OpenCodeGoUsage,
    observed_at_ms: u64,
) -> crate::account_profile::ProviderAccountUsageSnapshot {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    let mut meters = Vec::new();
    let local_stats = resolve_opencode_executable().ok().and_then(|executable| {
        let mut command = crate::provider::managed_isolated_utility_command(
            executable.display().to_string(),
            vec![
                "stats".to_string(),
                "--all".to_string(),
                "--json".to_string(),
                "--standalone".to_string(),
            ],
            environment.clone(),
            None,
            "opencode:usage",
        )
        .ok()?;
        remove_account_auth_environment(&mut command, "opencode");
        let output =
            bounded_output(command, "OpenCode usage", PROVIDER_STATUS_PROBE_TIMEOUT).ok()?;
        serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()
    });
    if let Some(used) = local_stats
        .as_ref()
        .and_then(|value| value["tokens"].as_object())
        .map(|tokens| {
            // Reading the cache costs next to nothing and would drown the rest.
            ["input", "output", "reasoning"]
                .iter()
                .filter_map(|kind| tokens.get(*kind)?.as_f64())
                .sum::<f64>()
        })
    {
        meters.push(ProviderAccountUsageMeter {
            meter_id: "local/tokens".to_string(),
            label: "Local token usage".to_string(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::TokenUsage,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: None,
            used: Some(used),
            remaining: None,
            total: None,
            unit: Some("tokens".to_string()),
            window_duration_minutes: None,
            resets_at_ms: None,
            state: ProviderAccountUsageMeterState::Unknown,
            source: "opencode.local_stats".to_string(),
            observed_at_ms,
        });
    }
    if let Some(used) = local_stats
        .as_ref()
        .and_then(|value| value["cost"].as_f64())
    {
        meters.push(ProviderAccountUsageMeter {
            meter_id: "local/cost".to_string(),
            label: "Local recorded cost".to_string(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::LocalCost,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: None,
            used: Some(used),
            remaining: None,
            total: None,
            unit: Some("USD".to_string()),
            window_duration_minutes: None,
            resets_at_ms: None,
            state: ProviderAccountUsageMeterState::Unknown,
            source: "opencode.local_stats".to_string(),
            observed_at_ms,
        });
    }
    if let OpenCodeGoUsage::Available(go_meters) = &go_usage {
        let mut combined = go_meters.clone();
        combined.extend(meters);
        meters = combined;
    }
    let has_provider_usage = matches!(go_usage, OpenCodeGoUsage::Available(_));
    ProviderAccountUsageSnapshot {
        profile_id: account_profile.to_string(),
        provider: "opencode".to_string(),
        availability: if has_provider_usage {
            ProviderAccountUsageAvailability::Available
        } else if meters.is_empty() {
            ProviderAccountUsageAvailability::Unavailable
        } else {
            // OpenCode local stats cannot represent Zen or arbitrary upstream
            // provider balances, so it is intentionally never "available".
            ProviderAccountUsageAvailability::Partial
        },
        meters,
        observed_at_ms: Some(observed_at_ms),
        source: match go_usage {
            OpenCodeGoUsage::Available(_) => "opencode.go_usage".to_string(),
            OpenCodeGoUsage::NotEntitled => "opencode.go_not_entitled".to_string(),
            OpenCodeGoUsage::Rejected => "opencode.go_key_rejected".to_string(),
            _ => "opencode.local_stats".to_string(),
        },
        management_url: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum OpenCodeGoUsage {
    Available(Vec<crate::account_profile::ProviderAccountUsageMeter>),
    VerifiedWithoutMeters,
    Rejected,
    NotEntitled,
    Unavailable,
    MissingKey,
}

#[derive(Debug, Clone, PartialEq)]
struct OpenCodeGoProbe {
    usage: OpenCodeGoUsage,
    identity: Option<String>,
}

fn opencode_go_usage(
    environment: &BTreeMap<String, String>,
    observed_at_ms: u64,
) -> OpenCodeGoUsage {
    let Some(key) = opencode_provider_api_key(environment, "opencode-go") else {
        return OpenCodeGoUsage::MissingKey;
    };
    opencode_go_usage_for_key(&key, observed_at_ms)
}

fn opencode_go_usage_for_key(key: &str, observed_at_ms: u64) -> OpenCodeGoUsage {
    opencode_go_probe_for_key(key, observed_at_ms).usage
}

fn opencode_go_probe_for_key(key: &str, observed_at_ms: u64) -> OpenCodeGoProbe {
    let status_only = |usage: OpenCodeGoUsage| OpenCodeGoProbe {
        usage,
        identity: None,
    };
    #[cfg(any(test, feature = "test-support"))]
    if let Ok(overrides) = std::env::var("CHARIOX_TEST_OPENCODE_KEY_STATUSES") {
        for entry in overrides.split(',') {
            if let Some((entry_key, status)) = entry.split_once('=') {
                if entry_key.trim() == key {
                    match status.trim() {
                        "200" => return status_only(OpenCodeGoUsage::VerifiedWithoutMeters),
                        "401" => return status_only(OpenCodeGoUsage::Rejected),
                        "403" => return status_only(OpenCodeGoUsage::NotEntitled),
                        "500" => return status_only(OpenCodeGoUsage::Unavailable),
                        _ => {}
                    }
                }
            }
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    match std::env::var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS").as_deref() {
        Ok("200") => return status_only(OpenCodeGoUsage::VerifiedWithoutMeters),
        Ok("401") => return status_only(OpenCodeGoUsage::Rejected),
        Ok("403") => return status_only(OpenCodeGoUsage::NotEntitled),
        Ok("500") => return status_only(OpenCodeGoUsage::Unavailable),
        _ => {}
    }
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return status_only(OpenCodeGoUsage::Unavailable);
    }
    let usage_url = "https://opencode.ai/zen/go/v1/usage";
    let response = crate::outbound_dial::agent_builder_for_url(usage_url)
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .get(usage_url)
        .set("Authorization", &format!("Bearer {key}"))
        .set("User-Agent", "chariox-kernel/provider-usage")
        .call();
    match response {
        Ok(response) => match response
            .into_string()
            .ok()
            .and_then(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        {
            Some(value) => OpenCodeGoProbe {
                usage: opencode_go_usage_from_value(&value, observed_at_ms)
                    .map(OpenCodeGoUsage::Available)
                    .unwrap_or(OpenCodeGoUsage::VerifiedWithoutMeters),
                identity: opencode_console_sync::opencode_identity_summary(None, Some(&value)),
            },
            None => status_only(OpenCodeGoUsage::VerifiedWithoutMeters),
        },
        Err(ureq::Error::Status(401, _)) => status_only(OpenCodeGoUsage::Rejected),
        Err(ureq::Error::Status(403, response)) => {
            let body = response
                .into_string()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if body.contains("entitlement") || body.contains("subscription required") {
                status_only(OpenCodeGoUsage::NotEntitled)
            } else {
                status_only(OpenCodeGoUsage::Unavailable)
            }
        }
        Err(_) => status_only(OpenCodeGoUsage::Unavailable),
    }
}

/// Returns true only when OpenCode Go confirms this Console key has an active
/// Go subscription (HTTP 200 on `/zen/go/v1/usage`).
pub fn opencode_console_key_has_go_subscription(key: &str) -> bool {
    matches!(
        opencode_go_usage_for_key(key, crate::session::unix_epoch_ms()),
        OpenCodeGoUsage::Available(_) | OpenCodeGoUsage::VerifiedWithoutMeters
    )
}

/// Returns true only when OpenCode Zen accepts this Console key (HTTP 2xx on
/// `/zen/v1/models` with `Authorization: Bearer <key>`).
pub fn opencode_console_key_accepted_by_zen(key: &str) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    match std::env::var("CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS").as_deref() {
        Ok("200") => return true,
        Ok("401" | "403" | "500") => return false,
        _ => match std::env::var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS").as_deref() {
            Ok("200" | "403") => return true,
            Ok("401" | "500") => return false,
            _ => {}
        },
    }
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return false;
    }
    let models_url = "https://opencode.ai/zen/v1/models";
    crate::outbound_dial::agent_builder_for_url(models_url)
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .get(models_url)
        .set("Authorization", &format!("Bearer {key}"))
        .set("User-Agent", "chariox-kernel/provider-usage")
        .call()
        .is_ok()
}

/// How far a copied OpenCode login could be checked before it was published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenCodeCopyCheck {
    CliMissing,
    NestedConfinement,
    ConfinementUnavailable,
    Rejected,
    Inconclusive,
}

/// Checks a copied OpenCode login in a staging profile. It must hold a usable
/// credential and the official CLI must accept it. OpenCode has no login-check
/// command and the kernel knows one authenticated provider call, the OpenCode Go
/// usage request; that call runs whenever the login holds a Go key. An explicit
/// rejection (`401` or `403` entitlement) still refuses the copy, while an
/// inconclusive usage probe (`Unavailable`) does not block a login the official
/// CLI accepted.
pub fn check_copied_opencode_login(
    environment: &BTreeMap<String, String>,
) -> Result<(), OpenCodeCopyCheck> {
    if inspect_opencode_credentials(environment) != OpenCodeCredentialInspection::Valid {
        return Err(OpenCodeCopyCheck::Rejected);
    }
    match crate::provider::refresh_opencode_sign_ins(environment) {
        Ok(()) => {}
        Err(DaemonError::ProviderExecutableNotFound { .. }) => {
            return Err(OpenCodeCopyCheck::CliMissing)
        }
        Err(error) if crate::provider::state_confinement::is_nested_confinement_error(&error) => {
            return Err(OpenCodeCopyCheck::NestedConfinement)
        }
        Err(error) if crate::provider::state_confinement::is_confinement_error(&error) => {
            return Err(OpenCodeCopyCheck::ConfinementUnavailable)
        }
        Err(_) => return Err(OpenCodeCopyCheck::Inconclusive),
    }
    match opencode_go_usage(environment, crate::session::unix_epoch_ms()) {
        OpenCodeGoUsage::Rejected | OpenCodeGoUsage::NotEntitled => {
            Err(OpenCodeCopyCheck::Rejected)
        }
        OpenCodeGoUsage::Available(_)
        | OpenCodeGoUsage::VerifiedWithoutMeters
        | OpenCodeGoUsage::Unavailable
        | OpenCodeGoUsage::MissingKey => Ok(()),
    }
}

pub fn opencode_provider_api_key(
    environment: &BTreeMap<String, String>,
    provider_id: &str,
) -> Option<zeroize::Zeroizing<String>> {
    let value = crate::provider::opencode_sign_ins(environment)?;
    value
        .get(provider_id)?
        .get("key")?
        .as_str()
        .map(str::trim)
        .filter(|key| valid_opencode_secret(key))
        .map(|key| zeroize::Zeroizing::new(key.to_string()))
}

/// Non-reversible SHA-256 fingerprints of stored OpenCode Go and Zen keys so
/// interactive terminal logins can tell which Console service changed without
/// retaining raw credentials in memory.
pub fn opencode_console_key_fingerprints(
    environment: &BTreeMap<String, String>,
) -> (Option<[u8; 32]>, Option<[u8; 32]>) {
    use sha2::{Digest as _, Sha256};
    let hash = |service_id: &str| -> Option<[u8; 32]> {
        let key = opencode_provider_api_key(environment, service_id)?;
        let digest = Sha256::digest(key.as_bytes());
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Some(out)
    };
    (hash("opencode-go"), hash("opencode"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenCodeCredentialInspection {
    NotObserved,
    Valid,
    Malformed,
}

fn inspect_opencode_credentials(
    environment: &BTreeMap<String, String>,
) -> OpenCodeCredentialInspection {
    let Some(document) = crate::provider::opencode_sign_ins(environment) else {
        return OpenCodeCredentialInspection::NotObserved;
    };
    let Some(entries) = document.as_object() else {
        return OpenCodeCredentialInspection::Malformed;
    };
    let mut observed_malformed = false;
    for credential in entries.values() {
        let credential_type = credential.get("type").and_then(serde_json::Value::as_str);
        let secret_field = match credential_type {
            Some("key") => Some("key"),
            Some("oauth") => Some("access"),
            _ => None,
        };
        let Some(secret_field) = secret_field else {
            continue;
        };
        let secret = credential
            .get(secret_field)
            .and_then(serde_json::Value::as_str);
        if secret.is_some_and(valid_opencode_secret) {
            return OpenCodeCredentialInspection::Valid;
        }
        observed_malformed = true;
    }
    if observed_malformed {
        OpenCodeCredentialInspection::Malformed
    } else {
        OpenCodeCredentialInspection::NotObserved
    }
}

fn observed_opencode_services(
    environment: &BTreeMap<String, String>,
    go: &OpenCodeGoUsage,
) -> Vec<crate::account_profile::ProviderAccountService> {
    use crate::account_profile::ProviderAccountAuthState;
    let mut services = inspect_opencode_services(environment);
    if let Some(go_service) = services
        .iter_mut()
        .find(|service| service.service_id == "opencode-go")
    {
        go_service.auth_state = match go {
            OpenCodeGoUsage::Available(_) | OpenCodeGoUsage::VerifiedWithoutMeters => {
                ProviderAccountAuthState::Authenticated
            }
            OpenCodeGoUsage::Rejected
            | OpenCodeGoUsage::NotEntitled
            | OpenCodeGoUsage::MissingKey => ProviderAccountAuthState::Error,
            OpenCodeGoUsage::Unavailable => ProviderAccountAuthState::Unknown,
        };
    }
    // When Go fails (401 Rejected or 403 NotEntitled), verify whether the
    // sibling Zen (`opencode`) key is still valid:
    // - If Go and Zen share one Console API key, a 401 on Go means Zen is
    //   equally revoked, while a 403 (lapsed Go subscription) leaves Zen intact.
    // - If Go and Zen hold different keys (e.g. a failed Go re-sign-in overwrote
    //   only `opencode-go` with an invalid key while leaving a previously revoked
    //   key in `opencode`), re-verify Zen's own key so a revoked account cannot
    //   flip back to Authenticated.
    if matches!(go, OpenCodeGoUsage::Rejected | OpenCodeGoUsage::NotEntitled) {
        let go_key = opencode_provider_api_key(environment, "opencode-go");
        let zen_key = opencode_provider_api_key(environment, "opencode");
        let zen_revoked = match (go_key.as_deref(), zen_key.as_deref()) {
            (Some(go_key), Some(zen_key)) if go_key == zen_key => {
                matches!(go, OpenCodeGoUsage::Rejected)
            }
            (None, Some(_)) => matches!(go, OpenCodeGoUsage::Rejected),
            (Some(_), Some(zen_key)) => matches!(
                opencode_go_usage_for_key(zen_key, crate::session::unix_epoch_ms()),
                OpenCodeGoUsage::Rejected
            ),
            _ => false,
        };
        if zen_revoked {
            if let Some(zen_service) = services
                .iter_mut()
                .find(|service| service.service_id == "opencode")
            {
                zen_service.auth_state = ProviderAccountAuthState::Error;
            }
        }
    }
    services
}

fn inspect_opencode_services(
    environment: &BTreeMap<String, String>,
) -> Vec<crate::account_profile::ProviderAccountService> {
    use crate::account_profile::{
        ProviderAccountAuthState, ProviderAccountService, ProviderAccountServiceCredentialType,
        ProviderCredentialKind,
    };
    let Some(document) = crate::provider::opencode_sign_ins(environment) else {
        return Vec::new();
    };
    let Some(entries) = document.as_object() else {
        return Vec::new();
    };
    let mut services = entries
        .iter()
        .map(|(service_id, credential)| {
            let credential_type = match credential.get("type").and_then(serde_json::Value::as_str) {
                Some("key") => ProviderAccountServiceCredentialType::ApiKey,
                Some("oauth") => ProviderAccountServiceCredentialType::Oauth,
                _ => ProviderAccountServiceCredentialType::Unknown,
            };
            let secret = match credential_type {
                ProviderAccountServiceCredentialType::ApiKey => credential.get("key"),
                ProviderAccountServiceCredentialType::Oauth => credential.get("access"),
                ProviderAccountServiceCredentialType::Unknown => None,
            }
            .and_then(serde_json::Value::as_str);
            ProviderAccountService {
                service_id: service_id.clone(),
                label: opencode_service_label(service_id),
                auth_state: if secret.is_some_and(valid_opencode_secret) {
                    ProviderAccountAuthState::Authenticated
                } else {
                    ProviderAccountAuthState::Error
                },
                credential_type,
                billing_kind: match service_id.as_str() {
                    "opencode-go" => Some(ProviderCredentialKind::Subscription),
                    "opencode" => Some(ProviderCredentialKind::Prepaid),
                    _ => None,
                },
            }
        })
        .collect::<Vec<_>>();
    services.sort_by(|left, right| left.service_id.cmp(&right.service_id));
    services
}

fn opencode_service_label(service_id: &str) -> String {
    match service_id {
        "opencode-go" => "OpenCode Go".to_string(),
        "opencode" => "OpenCode Zen".to_string(),
        "openai" => "OpenAI".to_string(),
        "anthropic" => "Anthropic".to_string(),
        other => other.to_string(),
    }
}

fn valid_opencode_secret(secret: &str) -> bool {
    let secret = secret.trim();
    !secret.is_empty()
        && !secret
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn opencode_go_usage_from_value(
    value: &serde_json::Value,
    observed_at_ms: u64,
) -> Option<Vec<crate::account_profile::ProviderAccountUsageMeter>> {
    use crate::account_profile::{
        ProviderAccountUsageMeter, ProviderAccountUsageMeterKind, ProviderAccountUsageMeterScope,
    };
    let usage = value.get("usage").unwrap_or(value);
    let windows = [
        ("rolling", "OpenCode Go 5-hour", Some(5 * 60)),
        ("weekly", "OpenCode Go weekly", Some(7 * 24 * 60)),
        ("monthly", "OpenCode Go monthly", None),
    ];
    let meters = windows
        .into_iter()
        .filter_map(|(id, label, duration)| {
            let window = usage.get(id)?;
            let used_percent = window.get("percent")?.as_f64()?;
            Some(ProviderAccountUsageMeter {
                meter_id: format!("go/{id}"),
                label: label.to_string(),
                service_id: Some("opencode-go".to_string()),
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Plan,
                used_percent: Some(used_percent),
                used: None,
                remaining: None,
                total: None,
                unit: None,
                window_duration_minutes: duration,
                resets_at_ms: window.get("resetsAt").and_then(provider_timestamp_ms),
                state: usage_meter_state(used_percent, window.get("status")),
                source: "opencode.go_usage".to_string(),
                observed_at_ms,
            })
        })
        .collect::<Vec<_>>();
    (!meters.is_empty()).then_some(meters)
}

fn provider_timestamp_ms(value: &serde_json::Value) -> Option<u64> {
    if let Some(value) = value.as_u64() {
        return Some(if value < 10_000_000_000 {
            value * 1_000
        } else {
            value
        });
    }
    value
        .as_str()
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .and_then(|value| u64::try_from(value.timestamp_millis()).ok())
}

fn usage_meter_state(
    used_percent: f64,
    status: Option<&serde_json::Value>,
) -> crate::account_profile::ProviderAccountUsageMeterState {
    use crate::account_profile::ProviderAccountUsageMeterState;
    let status = status
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if used_percent >= 100.0 || matches!(status, "exhausted" | "rejected" | "rate-limited") {
        ProviderAccountUsageMeterState::Exhausted
    } else if used_percent >= 80.0 || status == "warning" {
        ProviderAccountUsageMeterState::Warning
    } else {
        ProviderAccountUsageMeterState::Healthy
    }
}

fn remove_account_auth_environment(command: &mut Command, provider: &str) {
    for name in crate::account_profile::provider_auth_env_vars(provider) {
        command.env_remove(name);
    }
}

#[cfg(test)]
fn command_version(executable: &std::path::Path) -> Result<String, DaemonError> {
    crate::provider::cached_provider_version_probe(
        "provider:version",
        executable,
        || {
            let output = bounded_status_output(
                crate::provider::managed_isolated_utility_command(
                    executable.display().to_string(),
                    vec!["--version".to_string()],
                    BTreeMap::new(),
                    None,
                    "provider:version",
                )?,
                "provider version",
            )?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            (!text.is_empty())
                .then_some(text)
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "provider_version",
                    message: "provider returned no version text".to_string(),
                })
        },
        |message| DaemonError::LocalTransport {
            operation: "provider_version",
            message,
        },
    )
}

fn claude_version() -> Result<String, DaemonError> {
    let executable = resolve_claude_executable()?;
    crate::provider::cached_provider_version_probe(
        "claude:version",
        &executable,
        || {
            let output = bounded_status_output(
                crate::provider::managed_isolated_utility_command(
                    executable.display().to_string(),
                    vec!["--version".to_string()],
                    BTreeMap::new(),
                    None,
                    "claude:version",
                )?,
                "Claude version",
            )?;
            if !output.status.success() {
                return Err(DaemonError::LocalTransport {
                    operation: "get_provider_auth_status",
                    message: "Claude version command failed".to_string(),
                });
            }
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        },
        |message| DaemonError::LocalTransport {
            operation: "get_provider_auth_status",
            message,
        },
    )
}

fn claude_auth_status_from_value(
    provider: &str,
    account_profile: &str,
    value: &serde_json::Value,
    detected_version: Option<String>,
) -> ProviderAuthStatus {
    let logged_in = value
        .get("loggedIn")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let identity_summary = if logged_in {
        value
            .get("email")
            .and_then(serde_json::Value::as_str)
            .filter(|email| !email.is_empty())
            .map(str::to_string)
    } else {
        None
    };
    ProviderAuthStatus {
        provider: provider.to_string(),
        auth_state: if logged_in {
            "authenticated".to_string()
        } else {
            "not_logged_in".to_string()
        },
        account_profile: account_profile.to_string(),
        identity_summary,
        plan: value
            .get("subscriptionType")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        login_hint: Some(
            "Choose Log in in Provider Accounts to open the Claude authorization link.".to_string(),
        ),
        detected_version,
    }
}

pub fn logout_provider_response(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    request: LogoutProviderRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let profile = registry.get(owner_user_id, &request.provider, &request.account_profile)?;
    let environment =
        registry.resolve_environment(owner_user_id, &request.provider, &profile.profile_id)?;
    match crate::provider::canonical_provider_family(&request.provider) {
        Some("codex") => {
            crate::provider::logout_codex(&environment)?;
            crate::provider::invalidate_codex_account_endpoint(owner_user_id, &profile.profile_id);
            Ok(LocalDaemonResponse::ProviderLoggedOut {
                provider: "codex".to_string(),
                account_profile: profile.profile_id,
                local_only: false,
            })
        }
        Some("claude") => {
            let executable = resolve_claude_executable()?;
            let mut command = crate::provider::managed_isolated_utility_command(
                executable.display().to_string(),
                vec!["auth".to_string(), "logout".to_string()],
                environment,
                None,
                "claude:logout",
            )?;
            for name in [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_CUSTOM_HEADERS",
            ] {
                command.env_remove(name);
            }
            let status = command
                .bounded_status()
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "logout_provider",
                    message: format!("failed to run Claude logout: {error}"),
                })?;
            if !status.success() {
                return Err(DaemonError::LocalTransport {
                    operation: "logout_provider",
                    message: format!("Claude logout failed: {status}"),
                });
            }
            Ok(LocalDaemonResponse::ProviderLoggedOut {
                provider: "claude".to_string(),
                account_profile: profile.profile_id,
                local_only: false,
            })
        }
        Some("antigravity") => {
            crate::provider::logout_antigravity(owner_user_id, &profile.profile_id, &environment)?;
            Ok(LocalDaemonResponse::ProviderLoggedOut {
                provider: "antigravity".to_string(),
                account_profile: profile.profile_id,
                local_only: false,
            })
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "logout_provider",
            message: format!(
                "provider `{}` does not expose a logout API",
                request.provider
            ),
        }),
    }
}

fn codex_has_retained_login(environment: &BTreeMap<String, String>) -> bool {
    environment
        .get("CODEX_HOME")
        .is_some_and(|home| std::path::Path::new(home).join("auth.json").is_file())
}

fn explain_missing_codex_login(
    mut status: ProviderAuthStatus,
    profile: &crate::account_profile::ProviderAccountProfile,
    retained_login: bool,
) -> ProviderAuthStatus {
    if status.auth_state == "not_logged_in"
        && (retained_login
            || profile.origin == crate::account_profile::ProviderAccountProfileOrigin::Linked)
    {
        status.auth_state = "error".into();
        status.login_hint = Some(crate::account_profile::native_sign_in_advice(profile));
    }
    status
}

fn update_profile_auth_observation(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    status: &ProviderAuthStatus,
) -> Result<(), DaemonError> {
    let auth_state = auth_state_from_status(&status.auth_state);
    registry.update_observation(
        owner_user_id,
        &status.provider,
        &status.account_profile,
        auth_state,
        status.identity_summary.clone(),
        status.plan.clone(),
        status.detected_version.clone(),
        None,
    )?;
    Ok(())
}

fn auth_state_from_status(status: &str) -> crate::account_profile::ProviderAccountAuthState {
    match status {
        "authenticated" => crate::account_profile::ProviderAccountAuthState::Authenticated,
        "not_logged_in" => crate::account_profile::ProviderAccountAuthState::NotConfigured,
        "expired" => crate::account_profile::ProviderAccountAuthState::Expired,
        "error" => crate::account_profile::ProviderAccountAuthState::Error,
        _ => crate::account_profile::ProviderAccountAuthState::Unknown,
    }
}

fn unsupported_auth_provider(operation: &'static str, provider: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: format!("provider `{provider}` does not expose an account API"),
    }
}

fn merge_provider_catalogs(
    catalogs: Vec<OpenCodeProviderCatalog>,
) -> Option<OpenCodeProviderCatalog> {
    let mut iter = catalogs.into_iter();
    let mut merged = iter.next()?;
    for catalog in iter {
        merged.connected.extend(catalog.connected);
        merged.connected.sort();
        merged.connected.dedup();
        for (provider_id, model_id) in catalog.default {
            merged.default.insert(provider_id, model_id);
        }
        for provider in catalog.all {
            if let Some(existing) = merged.all.iter_mut().find(|item| item.id == provider.id) {
                for (model_id, model) in provider.models {
                    existing.models.insert(model_id, model);
                }
            } else {
                merged.all.push(provider);
            }
        }
    }
    merged
        .all
        .sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    Some(merged)
}

fn dev_stub_provider_catalog() -> OpenCodeProviderCatalog {
    OpenCodeProviderCatalog {
        all: vec![OpenCodeProviderInfo {
            id: "dev-stub".to_string(),
            name: "Dev Stub".to_string(),
            remote_machine_aliases: Vec::new(),
            models: Default::default(),
        }],
        default: Default::default(),
        connected: vec!["dev-stub".to_string()],
    }
}

fn opencode_backend_catalog(catalog: OpenCodeProviderCatalog) -> OpenCodeProviderCatalog {
    let source_connected = catalog.connected;
    let source_default = catalog.default;
    let mut all = catalog
        .all
        .into_iter()
        .filter(|provider| !provider.models.is_empty())
        // OpenCode advertises hundreds of providers; clients only use connected ones
        // plus Zen/Go, whose authentication may come from the slice projection.
        .filter(|provider| {
            matches!(provider.id.as_str(), "opencode" | "opencode-go")
                || source_connected.contains(&provider.id)
        })
        .map(|mut provider| {
            provider.remote_machine_aliases.clear();
            provider
        })
        .collect::<Vec<_>>();
    all.sort_by(|left, right| left.id.cmp(&right.id));

    let connected = all
        .iter()
        .filter(|provider| source_connected.iter().any(|id| id == &provider.id))
        .map(|provider| provider.id.clone())
        .collect();
    let default = all
        .iter()
        .filter_map(|provider| {
            let model_id = source_default
                .get(&provider.id)
                .filter(|model_id| provider.models.contains_key(*model_id))
                .cloned()
                .or_else(|| provider.models.keys().next().cloned())?;
            Some((provider.id.clone(), model_id))
        })
        .collect();

    OpenCodeProviderCatalog {
        all,
        default,
        connected,
    }
}

fn remote_only_provider_catalog(
    live_machines: &[RelayMachinePresence],
    local_machine_id: &str,
) -> Option<OpenCodeProviderCatalog> {
    let mut provider_ids = live_machines
        .iter()
        .filter(|machine| machine.machine_id != local_machine_id)
        .flat_map(|machine| machine.available_providers.iter().cloned())
        .collect::<Vec<_>>();
    crate::provider::retain_public_inventory_providers(&mut provider_ids);
    provider_ids.sort();
    provider_ids.dedup();
    if provider_ids.is_empty() {
        return None;
    }

    let all = provider_ids
        .into_iter()
        .map(|provider_id| OpenCodeProviderInfo {
            name: display_name_for_provider(&provider_id),
            id: provider_id,
            remote_machine_aliases: Vec::new(),
            models: Default::default(),
        })
        .collect::<Vec<_>>();

    Some(OpenCodeProviderCatalog {
        connected: all.iter().map(|provider| provider.id.clone()).collect(),
        all,
        default: Default::default(),
    })
}

fn display_name_for_provider(provider_id: &str) -> String {
    crate::provider::provider_descriptor(provider_id)
        .map_or(provider_id, |descriptor| descriptor.display_name)
        .to_string()
}

fn annotate_remote_machine_providers(
    catalog: &mut OpenCodeProviderCatalog,
    live_machines: &[RelayMachinePresence],
    local_machine_id: &str,
) {
    for provider in &mut catalog.all {
        provider.remote_machine_aliases =
            remote_machine_aliases_for_provider(&provider.id, live_machines, local_machine_id);
    }
}

fn remote_machine_aliases_for_provider(
    provider_id: &str,
    live_machines: &[RelayMachinePresence],
    local_machine_id: &str,
) -> Vec<String> {
    let mut aliases = live_machines
        .iter()
        .filter(|machine| machine.machine_id != local_machine_id)
        .filter(|machine| {
            machine
                .available_providers
                .iter()
                .any(|provider| provider == provider_id)
        })
        .map(|machine| {
            machine
                .machine_alias
                .as_deref()
                .map(str::trim)
                .filter(|alias| !alias.is_empty())
                .unwrap_or(machine.machine_id.as_str())
                .to_string()
        })
        .collect::<Vec<_>>();
    aliases.sort();
    aliases.dedup();
    aliases
}

fn approved_live_remote_machines(
    live_machines: &[RelayMachinePresence],
    local_machine_id: &str,
) -> Vec<RelayMachinePresence> {
    let registry = DaemonConfig::machine_registry_entries();
    live_machines
        .iter()
        .filter(|machine| machine.machine_id != local_machine_id)
        .filter_map(|machine| {
            registry
                .iter()
                .find(|entry| entry.machine_id == machine.machine_id && entry.approved)
                .map(|_| machine.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::ProviderAccountUsageMeterState;
    use crate::provider::OpenCodeProviderModel;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    mod claude_vault_status;

    // MP-08 / MP-10 / MP-11: selected-source failure cannot silently select another provider.
    #[test]
    fn amfix_r18_catalog_focused_source_failure_is_definitive() {
        let request = GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            ..Default::default()
        };
        let mut catalogs = vec![crate::provider::claude_provider_catalog()];
        let mut errors = Vec::new();
        let result = append_catalog_source(
            "opencode",
            &request,
            Err(DaemonError::LocalTransport {
                operation: "provider_catalog",
                message: "native request timed out".into(),
            }),
            &mut catalogs,
            &mut errors,
        );
        let error = result
            .expect_err("an unrelated Claude catalog cannot satisfy selected OpenCode")
            .to_string();
        assert!(error.contains("opencode catalog is unavailable"), "{error}");
    }

    #[test]
    fn amfix_r18_catalog_unfocused_read_keeps_available_sources() {
        let mut catalogs = vec![crate::provider::claude_provider_catalog()];
        let mut errors = Vec::new();
        append_catalog_source(
            "opencode",
            &GetProviderCatalogRequest::default(),
            Err(DaemonError::LocalTransport {
                operation: "provider_catalog",
                message: "native request timed out".into(),
            }),
            &mut catalogs,
            &mut errors,
        )
        .unwrap();
        assert_eq!(catalogs.len(), 1);
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn drill_provider_catalog_exposes_dev_stub_without_restricting_fixture_models() {
        let catalog = dev_stub_provider_catalog();

        assert_eq!(catalog.connected, vec!["dev-stub"]);
        assert_eq!(catalog.all.len(), 1);
        assert_eq!(catalog.all[0].id, "dev-stub");
        assert!(catalog.all[0].models.is_empty());
    }

    // MP-08 / MP-10 / MP-11: fresh caller isolation without unrelated-provider prerequisites.
    #[test]
    fn amfix_r18_catalog_profile_resolution_keeps_exact_replica_ids_and_home_aliases() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("amfix-catalog-authority");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "cloud-owner".into(),
            ..Default::default()
        });
        let home = registry.create_managed("local", "codex", "Home").unwrap();
        registry
            .set_default("local", "codex", &home.profile_id)
            .unwrap();
        let replica = registry
            .create_managed("cloud-owner", "codex", "Replica")
            .unwrap();
        registry
            .materialize_replica(
                "cloud-owner",
                &crate::account_profile::ProviderAccountMaterialization {
                    profile: crate::account_profile::ProviderAccountReplicaMetadata {
                        provider_account_id: None,
                        owner_user_id: "cloud-owner".into(),
                        provider: "codex".into(),
                        profile_id: home.profile_id.clone(),
                        label: "Duplicate replica".into(),
                        origin:
                            crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                        is_default: false,
                    },
                    files: vec![],
                    generated_at_ms: 1,
                },
            )
            .unwrap();
        let request = |reference: &str| GetProviderCatalogRequest {
            provider: Some("codex".into()),
            account_profiles: BTreeMap::from([("codex".into(), reference.into())]),
            ..Default::default()
        };
        for (reference, expected_owner) in [
            (&*replica.profile_id, "cloud-owner"),
            (&*home.profile_id, "cloud-owner"),
            ("Home", "local"),
        ] {
            let selected =
                resolve_catalog_profiles(&config, &registry, "cloud-owner", &request(reference))
                    .unwrap();
            assert_eq!(
                selected["codex"].owner_user_id, expected_owner,
                "{reference}"
            );
        }
        let defaults = resolve_catalog_profiles(
            &config,
            &registry,
            "cloud-owner",
            &GetProviderCatalogRequest::default(),
        )
        .unwrap();
        assert_eq!(defaults["codex"].profile_id, home.profile_id);
        assert_eq!(defaults["codex"].owner_user_id, "local");
        let local =
            resolve_catalog_profiles(&config, &registry, "local", &request(&home.profile_id))
                .unwrap();
        assert_eq!(local["codex"].owner_user_id, "local");
        assert!(resolve_catalog_profiles(
            &config,
            &registry,
            "foreign-owner",
            &request(&replica.profile_id)
        )
        .is_err());
    }

    #[test]
    fn catalog_profile_resolution_allows_an_independent_single_provider_owner() {
        let root = std::env::temp_dir().join(format!(
            "chariox-catalog-independent-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let primary = registry
            .create_managed("primary", "codex", "Primary")
            .unwrap();
        registry
            .set_default("primary", "codex", &primary.profile_id)
            .unwrap();
        let second = registry
            .create_managed("second", "codex", "Second")
            .unwrap();
        registry
            .set_default("second", "codex", &second.profile_id)
            .unwrap();
        let request = GetProviderCatalogRequest::default();
        let selected =
            resolve_catalog_profiles(&DaemonConfig::for_tests(), &registry, "second", &request)
                .unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected["codex"].profile_id, second.profile_id);
        assert!(
            resolve_catalog_profiles(&DaemonConfig::for_tests(), &registry, "empty", &request)
                .unwrap()
                .is_empty()
        );
        let foreign = GetProviderCatalogRequest {
            provider: Some("codex".into()),
            account_profiles: BTreeMap::from([("codex".into(), primary.profile_id)]),
            ..Default::default()
        };
        assert!(resolve_catalog_profiles(
            &DaemonConfig::for_tests(),
            &registry,
            "second",
            &foreign
        )
        .is_err());
        let missing = GetProviderCatalogRequest {
            provider: Some("opencode".into()),
            ..Default::default()
        };
        assert!(resolve_catalog_profiles(
            &DaemonConfig::for_tests(),
            &registry,
            "second",
            &missing
        )
        .is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// Row 814: resolving a single provider's catalog (such as when validating an agent profile
    /// switch) must not select or start unrelated provider backends.
    #[test]
    fn a_focused_provider_catalog_request_resolves_only_the_requested_provider() {
        let root = crate::test_support::TestTempDir::new("catalog-focused-only");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.path().join("profiles.json"),
        )
        .unwrap();
        let claude = registry
            .create_managed("local", "claude", "Claude")
            .unwrap();
        registry
            .set_default("local", "claude", &claude.profile_id)
            .unwrap();
        let codex = registry.create_managed("local", "codex", "Codex").unwrap();
        registry
            .set_default("local", "codex", &codex.profile_id)
            .unwrap();
        let opencode = registry
            .create_managed("local", "opencode", "OpenCode")
            .unwrap();
        registry
            .set_default("local", "opencode", &opencode.profile_id)
            .unwrap();

        let request = GetProviderCatalogRequest {
            provider: Some("claude".into()),
            account_profiles: BTreeMap::from([("claude".into(), claude.profile_id.clone())]),
            ..Default::default()
        };
        let selected =
            resolve_catalog_profiles(&DaemonConfig::for_tests(), &registry, "local", &request)
                .expect("focused claude request resolves");
        assert_eq!(selected.keys().cloned().collect::<Vec<_>>(), vec!["claude"]);
    }

    #[test]
    fn broad_catalog_offers_installed_signed_out_opencode_only() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-catalog-account-free-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&root).expect("fixture root should create");
        let previous = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .expect("fixture registry should open");
        registry
            .migrate_effective_defaults("local", &root.join("home"))
            .expect("fixture profiles should create");
        let request = GetProviderCatalogRequest::default();

        let executable = root.join("opencode");
        fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("fixture should write");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("fixture should be executable");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
        let installed =
            resolve_catalog_profiles(&DaemonConfig::for_tests(), &registry, "local", &request);
        let warming = resolve_catalog_profiles_for(
            &DaemonConfig::for_tests(),
            &registry,
            "local",
            &request,
            CatalogLoad::Warmup,
        );
        std::env::set_var("CHARIOX_OPENCODE_BIN", root.join("missing"));
        let missing =
            resolve_catalog_profiles(&DaemonConfig::for_tests(), &registry, "local", &request);
        match previous {
            Some(value) => std::env::set_var("CHARIOX_OPENCODE_BIN", value),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
        let _ = fs::remove_dir_all(&root);

        // Signed-out Claude and Codex stay out of the broad read; only the
        // account-free OpenCode profile is kept, and only while it is installed.
        let installed = installed.expect("installed catalog profiles should resolve");
        assert_eq!(installed.keys().collect::<Vec<_>>(), vec!["opencode"]);
        assert!(missing
            .expect("missing OpenCode should not fail the broad read")
            .is_empty());
        // The kernel's own startup warm-up never takes the account-free
        // exception: nobody asked for OpenCode yet, so no server starts for it.
        assert!(warming.expect("warm-up should not fail").is_empty());
    }

    #[test]
    fn catalog_profile_resolution_selects_an_account_the_target_has_not_received_yet() {
        let root = std::env::temp_dir().join(format!(
            "chariox-catalog-profile-selection-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .expect("registry should open");
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("defaults should migrate");
        let work = registry
            .create_managed("owner-a", "codex", "Work")
            .expect("work profile should be created");
        for execution_location in [
            ProviderCatalogExecutionLocation::Slice {
                slice_ref: "slice-a".to_string(),
            },
            ProviderCatalogExecutionLocation::Worker {
                kernel_ref: "worker-a".to_string(),
            },
        ] {
            let request = GetProviderCatalogRequest {
                provider: Some("codex".to_string()),
                account_profiles: BTreeMap::from([("codex".to_string(), work.profile_id.clone())]),
                execution_location,
            };
            // The profile change transfers the selected account to the worker,
            // so choosing it must not require an earlier transfer.
            let selected = resolve_catalog_profiles(
                &DaemonConfig::for_tests(),
                &registry,
                "owner-a",
                &request,
            )
            .expect("an account not yet installed at the target stays selectable");
            assert_eq!(selected["codex"].profile_id, work.profile_id);
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn provider_auth_status_reports_claude_launcher_failure_without_login_advice() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-auth-failure-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&root).expect("fixture root should create");
        struct Cleanup(std::path::PathBuf, Option<std::ffi::OsString>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                match self.1.take() {
                    Some(value) => std::env::set_var("CHARIOX_CLAUDE_BIN", value),
                    None => std::env::remove_var("CHARIOX_CLAUDE_BIN"),
                }
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone(), std::env::var_os("CHARIOX_CLAUDE_BIN"));
        let executable = root.join("claude");
        fs::write(
            &executable,
            "#!/bin/sh\nprintf 'private-fixture-marker launcher failed\\n' >&2\nexit 1\n",
        )
        .expect("synthetic launcher should write");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("synthetic launcher should be executable");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &executable);
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .expect("fixture registry should open");
        registry
            .migrate_effective_defaults("local", &root.join("home"))
            .expect("fixture profiles should create");

        let result = provider_auth_status_response(
            &registry,
            "local",
            GetProviderAuthStatusRequest {
                provider: "claude-headless".to_string(),
                account_profile: "default".to_string(),
            },
            &DaemonConfig::for_tests(),
        );
        let error = result.expect_err("launcher failure must not become a logged-out status");
        let message = error.to_string();
        assert!(message.contains("verification"), "{message}");
        assert!(!message.contains("private-fixture-marker"));
        assert!(!message.contains("Run `claude auth login`"));

        for (stdout, code) in [
            ("private-fixture-marker", 0),
            (r#"{"error":"private-fixture-marker"}"#, 0),
            (r#"{"loggedIn":"private-fixture-marker"}"#, 0),
            (r#"{"loggedIn":true}"#, 1),
            (r#"{"loggedIn":false}"#, 2),
        ] {
            fs::write(
                &executable,
                format!("#!/bin/sh\nprintf '%s\\n' '{stdout}'\nexit {code}\n"),
            )
            .expect("invalid status fixture should write");
            let result = provider_auth_status_response(
                &registry,
                "local",
                GetProviderAuthStatusRequest {
                    provider: "claude-headless".to_string(),
                    account_profile: "default".to_string(),
                },
                &DaemonConfig::for_tests(),
            );
            let message = result
                .expect_err("invalid status must not assert the user's authentication state")
                .to_string();
            assert!(message.contains("verification"), "{message}");
            assert!(!message.contains("private-fixture-marker"));
            assert!(!message.contains("Run `claude auth login`"));
        }

        // Claude documents exit 1 with loggedIn:false for a genuine logout.
        fs::write(
            &executable,
            "#!/bin/sh\nprintf '%s\\n' '{\"loggedIn\":false}'\nexit 1\n",
        )
        .expect("logged-out fixture should write");
        let response = provider_auth_status_response(
            &registry,
            "local",
            GetProviderAuthStatusRequest {
                provider: "claude-headless".to_string(),
                account_profile: "default".to_string(),
            },
            &DaemonConfig::for_tests(),
        )
        .expect("documented logout must remain a valid status");
        let LocalDaemonResponse::ProviderAuthStatus { status } = response else {
            panic!("unexpected response: {response:?}");
        };
        assert_eq!(status.auth_state, "not_logged_in");
        assert!(status.login_hint.is_some());
    }

    // MP-08 / MP-09 / MP-10 / MP-11: a valid file-only logout observation
    // must not erase a previously verified, account-bound Vault login.
    #[test]
    fn locked_vault_status_preserves_authentication_observation_and_logout_fence() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-verified-vault-status-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(
            std::path::PathBuf,
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
        );
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for (name, value) in [
                    ("CHARIOX_HOME", self.1.take()),
                    ("CHARIOX_CLAUDE_BIN", self.2.take()),
                ] {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(
            root.clone(),
            std::env::var_os("CHARIOX_HOME"),
            std::env::var_os("CHARIOX_CLAUDE_BIN"),
        );
        std::env::set_var("CHARIOX_HOME", root.join("state"));
        let executable = root.join("claude");
        fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'Claude test version\n'; else printf '%s\n' '{\"loggedIn\":false}'; fi\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", executable);
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        registry
            .migrate_effective_defaults("local", &root.join("home"))
            .unwrap();
        let profile_id = registry
            .get("local", "claude", "default")
            .unwrap()
            .profile_id;
        let credential_id =
            crate::provider::provider_account_credential_id("local", "claude", &profile_id);
        crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id.clone(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: credential_id },
                allowed_hosts: vec![],
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .unwrap();
        registry
            .update_observation(
                "local",
                "claude",
                "default",
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(crate::provider::provider_account_credential_registered(
            "local",
            "claude-p",
            &profile_id
        )
        .unwrap());
        let status = observe_provider_auth_status(
            &registry,
            "local",
            "claude-p",
            "default",
            &DaemonConfig::for_tests(),
        );
        assert!(status.unwrap_err().to_string().contains("vault is locked"));
        assert_eq!(
            registry
                .get("local", "claude", "default")
                .unwrap()
                .auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        registry
            .require_authenticated(
                "local",
                "claude",
                "default",
                None,
                "test verified token admission",
            )
            .unwrap();
        registry
            .mark_logged_out("local", "claude", "default")
            .unwrap();
        assert_ne!(
            observe_provider_auth_status(
                &registry,
                "local",
                "claude-p",
                "default",
                &DaemonConfig::for_tests()
            )
            .unwrap()
            .auth_state,
            "authenticated"
        );
        assert_eq!(
            registry
                .get("local", "claude", "default")
                .unwrap()
                .auth_state,
            crate::account_profile::ProviderAccountAuthState::NotConfigured
        );
        registry
            .require_authenticated("local", "claude", "default", None, "MP-11 logout fence")
            .expect_err("explicit logout must fence the retained Vault token");
        for state in [
            crate::account_profile::ProviderAccountAuthState::Unknown,
            crate::account_profile::ProviderAccountAuthState::Expired,
        ] {
            registry
                .update_observation("local", "claude", "default", state, None, None, None, None)
                .unwrap();
            registry
                .require_authenticated("local", "claude", "default", None, "MP-11 first-use check")
                .expect("unknown/expired token still reaches the first-use verifier");
        }
        for state in [
            crate::account_profile::ProviderAccountAuthState::Expired,
            crate::account_profile::ProviderAccountAuthState::Error,
        ] {
            registry
                .update_observation("local", "claude", "default", state, None, None, None, None)
                .unwrap();
            assert!(observe_provider_auth_status(
                &registry,
                "local",
                "claude-p",
                "default",
                &DaemonConfig::for_tests()
            )
            .is_err());
            assert_eq!(
                registry
                    .get("local", "claude", "default")
                    .unwrap()
                    .auth_state,
                state
            );
        }
    }

    // MP-08 / MP-09 / MP-10 / MP-11: a valid file-only logout observation
    // must not erase a previously verified, account-bound Vault login.
    #[test]
    fn claude_automatic_refresh_preserves_verified_vault_account_without_reviving_logout() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-verified-vault-status-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(
            std::path::PathBuf,
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
        );
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for (name, value) in [
                    ("CHARIOX_HOME", self.1.take()),
                    ("CHARIOX_CLAUDE_BIN", self.2.take()),
                ] {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(
            root.clone(),
            std::env::var_os("CHARIOX_HOME"),
            std::env::var_os("CHARIOX_CLAUDE_BIN"),
        );
        std::env::set_var("CHARIOX_HOME", root.join("state"));
        let executable = root.join("claude");
        fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'Claude test version\n'; else printf '%s\n' '{\"loggedIn\":false}'; fi\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", executable);
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        registry
            .migrate_effective_defaults("local", &root.join("home"))
            .unwrap();
        let profile_id = registry
            .get("local", "claude", "default")
            .unwrap()
            .profile_id;
        let credential_id =
            crate::provider::provider_account_credential_id("local", "claude", &profile_id);
        crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id.clone(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: credential_id },
                allowed_hosts: vec![],
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .unwrap();
        registry
            .update_observation(
                "local",
                "claude",
                "default",
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(crate::provider::provider_account_credential_registered(
            "local",
            "claude-p",
            &profile_id
        )
        .unwrap());
        let status = refresh_provider_account_profile_with_config(
            &registry,
            "local",
            "claude-p",
            "default",
            &DaemonConfig::for_tests(),
        )
        .unwrap();
        assert_eq!(
            status.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        registry
            .require_authenticated(
                "local",
                "claude",
                "default",
                None,
                "test verified token admission",
            )
            .unwrap();
        registry
            .mark_logged_out("local", "claude", "default")
            .unwrap();
        assert_ne!(
            refresh_provider_account_profile_with_config(
                &registry,
                "local",
                "claude-p",
                "default",
                &DaemonConfig::for_tests()
            )
            .unwrap()
            .auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        registry
            .require_authenticated("local", "claude", "default", None, "MP-11 logout fence")
            .expect_err("explicit logout must fence the retained Vault token");
        for state in [
            crate::account_profile::ProviderAccountAuthState::Unknown,
            crate::account_profile::ProviderAccountAuthState::Expired,
        ] {
            registry
                .update_observation("local", "claude", "default", state, None, None, None, None)
                .unwrap();
            registry
                .require_authenticated("local", "claude", "default", None, "MP-11 first-use check")
                .expect("unknown/expired token still reaches the first-use verifier");
        }
        for state in [
            crate::account_profile::ProviderAccountAuthState::Expired,
            crate::account_profile::ProviderAccountAuthState::Error,
        ] {
            registry
                .update_observation("local", "claude", "default", state, None, None, None, None)
                .unwrap();
            assert_ne!(
                refresh_provider_account_profile_with_config(
                    &registry,
                    "local",
                    "claude-p",
                    "default",
                    &DaemonConfig::for_tests()
                )
                .unwrap()
                .auth_state,
                crate::account_profile::ProviderAccountAuthState::Authenticated
            );
        }
    }

    #[test]
    fn provider_auth_status_accepts_claude_provider_modes() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let path =
            std::env::temp_dir().join(format!("chariox-claude-auth-status-{}", std::process::id()));
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
if [ "$#" -ge 3 ] && [ "$1" = "auth" ] && [ "$2" = "status" ] && [ "$3" = "--json" ]; then
  printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","email":"dev@example.test","orgName":"Example Org","subscriptionType":"pro"}'
  exit 0
fi
if [ "$#" -ge 1 ] && [ "$1" = "--version" ]; then
  printf '%s\n' 'claude 1.2.3'
  exit 0
fi
exit 2
"#,
        )
        .expect("fixture should exist");
        let mut permissions = fs::metadata(&path)
            .expect("fixture metadata should be readable")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("fixture should be executable");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let registry_root = std::env::temp_dir().join(format!(
            "chariox-claude-auth-registry-{}",
            std::process::id()
        ));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            registry_root.join("profiles.json"),
        )
        .expect("profile registry should open");
        let migrated = registry
            .migrate_effective_defaults("local", &registry_root.join("home"))
            .expect("default profiles should migrate");
        let claude_profile_id = migrated
            .iter()
            .find(|profile| profile.provider == "claude")
            .expect("claude profile should migrate")
            .profile_id
            .clone();

        let response = provider_auth_status_response(
            &registry,
            "local",
            GetProviderAuthStatusRequest {
                provider: "claude-headless".to_string(),
                account_profile: "default".to_string(),
            },
            &DaemonConfig::for_tests(),
        )
        .expect("claude mode auth status should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(&registry_root);

        match response {
            LocalDaemonResponse::ProviderAuthStatus { status } => {
                assert_eq!(status.provider, "claude-headless");
                assert_eq!(status.auth_state, "authenticated");
                assert_eq!(status.detected_version.as_deref(), Some("claude 1.2.3"));
                assert_eq!(status.account_profile, claude_profile_id);
                assert!(status
                    .identity_summary
                    .as_deref()
                    .unwrap_or_default()
                    .contains("dev@example.test"));
            }
            response => panic!("unexpected response: {response:?}"),
        }
    }

    #[test]
    fn claude_auth_status_parser_reports_not_logged_in() {
        let status = claude_auth_status_from_value(
            "claude-p",
            "work",
            &json!({ "loggedIn": false }),
            Some("claude 1.2.3".to_string()),
        );

        assert_eq!(status.provider, "claude-p");
        assert_eq!(status.auth_state, "not_logged_in");
        // MP-08/MP-10/MP-11: sign-in guidance stays in the OAuth UI.
        assert!(status
            .login_hint
            .as_deref()
            .unwrap()
            .contains("authorization link"));
        assert!(!status.login_hint.as_deref().unwrap().contains("Run `"));
        assert_eq!(status.account_profile, "work");
        assert_eq!(status.detected_version.as_deref(), Some("claude 1.2.3"));
    }

    #[test]
    fn claude_auth_status_uses_email_as_the_account_identity() {
        let status = claude_auth_status_from_value(
            "claude-headless",
            "work",
            &json!({
                "loggedIn": true,
                "email": "dev@example.test",
                "orgName": "dev@example.test's Organization",
                "subscriptionType": "pro"
            }),
            Some("claude 1.2.3".to_string()),
        );

        assert_eq!(status.identity_summary.as_deref(), Some("dev@example.test"));
        assert_eq!(status.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn annotates_remote_machine_provider_aliases_without_including_local_machine() {
        let mut catalog = OpenCodeProviderCatalog {
            all: vec![
                OpenCodeProviderInfo {
                    id: "codex".to_string(),
                    name: "Codex".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: Default::default(),
                },
                OpenCodeProviderInfo {
                    id: "opencode".to_string(),
                    name: "OpenCode".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: Default::default(),
                },
            ],
            default: Default::default(),
            connected: vec!["codex".to_string(), "opencode".to_string()],
        };
        let live_machines = vec![
            RelayMachinePresence {
                machine_id: "machine-local".to_string(),
                machine_alias: Some("home".to_string()),
                os_machine_name: None,
                machine_name_chosen: false,
                kernel_count: 1,
                available_providers: vec!["codex".to_string()],
                provider_accounts: Vec::new(),
                update_needed_kernels: Vec::new(),
            },
            RelayMachinePresence {
                machine_id: "machine-remote-a".to_string(),
                machine_alias: Some("builder-west".to_string()),
                os_machine_name: None,
                machine_name_chosen: false,
                kernel_count: 1,
                available_providers: vec!["codex".to_string(), "opencode".to_string()],
                provider_accounts: Vec::new(),
                update_needed_kernels: Vec::new(),
            },
            RelayMachinePresence {
                machine_id: "machine-remote-b".to_string(),
                machine_alias: None,
                os_machine_name: None,
                machine_name_chosen: false,
                kernel_count: 1,
                available_providers: vec!["codex".to_string()],
                provider_accounts: Vec::new(),
                update_needed_kernels: Vec::new(),
            },
        ];

        annotate_remote_machine_providers(&mut catalog, &live_machines, "machine-local");

        let codex = catalog
            .all
            .iter()
            .find(|provider| provider.id == "codex")
            .unwrap();
        let opencode = catalog
            .all
            .iter()
            .find(|provider| provider.id == "opencode")
            .unwrap();

        assert_eq!(
            codex.remote_machine_aliases,
            vec!["builder-west".to_string(), "machine-remote-b".to_string()]
        );
        assert_eq!(
            opencode.remote_machine_aliases,
            vec!["builder-west".to_string()]
        );
    }

    #[test]
    fn builds_remote_only_catalog_when_local_provider_sources_are_unavailable() {
        let live_machines = vec![
            RelayMachinePresence {
                machine_id: "machine-local".to_string(),
                machine_alias: Some("home".to_string()),
                os_machine_name: None,
                machine_name_chosen: false,
                kernel_count: 1,
                available_providers: vec!["codex".to_string()],
                provider_accounts: Vec::new(),
                update_needed_kernels: Vec::new(),
            },
            RelayMachinePresence {
                machine_id: "machine-remote".to_string(),
                machine_alias: Some("builder".to_string()),
                os_machine_name: None,
                machine_name_chosen: false,
                kernel_count: 1,
                available_providers: vec![
                    "codex".to_string(),
                    "opencode".to_string(),
                    "dev-stub".to_string(),
                ],
                provider_accounts: Vec::new(),
                update_needed_kernels: Vec::new(),
            },
        ];

        let mut catalog = remote_only_provider_catalog(&live_machines, "machine-local")
            .expect("remote providers should create a catalog");
        annotate_remote_machine_providers(&mut catalog, &live_machines, "machine-local");

        assert_eq!(
            catalog.connected,
            vec!["codex".to_string(), "opencode".to_string()]
        );
        assert!(!catalog.all.iter().any(|provider| provider.id == "dev-stub"));
        assert_eq!(catalog.default.len(), 0);
        let codex = catalog
            .all
            .iter()
            .find(|provider| provider.id == "codex")
            .unwrap();
        let opencode = catalog
            .all
            .iter()
            .find(|provider| provider.id == "opencode")
            .unwrap();
        assert_eq!(codex.name, "Codex");
        assert_eq!(codex.remote_machine_aliases, vec!["builder".to_string()]);
        assert_eq!(opencode.name, "OpenCode");
        assert_eq!(opencode.remote_machine_aliases, vec!["builder".to_string()]);
    }

    #[test]
    fn opencode_backend_catalog_keeps_zen_go_and_configured_upstream_providers() {
        let catalog = opencode_backend_catalog(OpenCodeProviderCatalog {
            all: vec![
                OpenCodeProviderInfo {
                    id: "openai".to_string(),
                    name: "OpenAI".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::from([(
                        "gpt-5.2".to_string(),
                        OpenCodeProviderModel {
                            id: "gpt-5.2".to_string(),
                            name: "GPT-5.2".to_string(),
                            status: "active".to_string(),
                            aliases: Vec::new(),
                            limit: None,
                            variants: Default::default(),
                            service_tiers: Vec::new(),
                            default_service_tier: None,
                        },
                    )]),
                },
                OpenCodeProviderInfo {
                    id: "opencode".to_string(),
                    name: "OpenCode Zen".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::from([(
                        "gpt-5.2".to_string(),
                        OpenCodeProviderModel {
                            id: "gpt-5.2".to_string(),
                            name: "GPT-5.2".to_string(),
                            status: "active".to_string(),
                            aliases: Vec::new(),
                            limit: None,
                            variants: BTreeMap::from([("low".to_string(), json!({}))]),
                            service_tiers: Vec::new(),
                            default_service_tier: None,
                        },
                    )]),
                },
                OpenCodeProviderInfo {
                    id: "opencode-go".to_string(),
                    name: "OpenCode Go".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: BTreeMap::from([(
                        "deepseek-v4-pro".to_string(),
                        OpenCodeProviderModel {
                            id: "deepseek-v4-pro".to_string(),
                            name: "DeepSeek V4 Pro".to_string(),
                            status: "active".to_string(),
                            aliases: Vec::new(),
                            limit: None,
                            variants: BTreeMap::from([("high".to_string(), json!({}))]),
                            service_tiers: Vec::new(),
                            default_service_tier: None,
                        },
                    )]),
                },
            ],
            default: BTreeMap::from([
                ("openai".to_string(), "gpt-5.2".to_string()),
                ("opencode".to_string(), "gpt-5.2".to_string()),
                ("opencode-go".to_string(), "deepseek-v4-pro".to_string()),
            ]),
            connected: vec![
                "openai".to_string(),
                "opencode".to_string(),
                "opencode-go".to_string(),
            ],
        });

        assert_eq!(
            catalog.connected,
            vec![
                "openai".to_string(),
                "opencode".to_string(),
                "opencode-go".to_string(),
            ]
        );
        assert_eq!(catalog.default.get("openai"), Some(&"gpt-5.2".to_string()));
        assert_eq!(
            catalog.default.get("opencode"),
            Some(&"gpt-5.2".to_string())
        );
        assert_eq!(
            catalog.default.get("opencode-go"),
            Some(&"deepseek-v4-pro".to_string())
        );
        assert_eq!(catalog.all.len(), 3);
        assert_eq!(catalog.all[0].id, "openai");
        assert_eq!(catalog.all[0].name, "OpenAI");
        assert!(catalog.all[0].models.contains_key("gpt-5.2"));
        assert_eq!(catalog.all[1].id, "opencode");
        assert_eq!(catalog.all[1].name, "OpenCode Zen");
        assert!(catalog.all[1].models.contains_key("gpt-5.2"));
        assert_eq!(catalog.all[2].id, "opencode-go");
        assert_eq!(catalog.all[2].name, "OpenCode Go");
        assert!(catalog.all[2].models.contains_key("deepseek-v4-pro"));
    }

    #[test]
    fn opencode_backend_catalog_drops_unconnected_upstream_providers() {
        let model = |id: &str| OpenCodeProviderModel {
            id: id.to_string(),
            name: id.to_string(),
            status: "active".to_string(),
            aliases: Vec::new(),
            limit: None,
            variants: Default::default(),
            service_tiers: Vec::new(),
            default_service_tier: None,
        };
        let provider = |id: String| OpenCodeProviderInfo {
            name: id.clone(),
            models: (0..30)
                .map(|n| (format!("model-{n}"), model(&format!("model-{n}"))))
                .collect(),
            id,
            remote_machine_aliases: Vec::new(),
        };
        let mut all = (0..200)
            .map(|n| provider(format!("upstream-{n}")))
            .collect::<Vec<_>>();
        all.push(provider("openai".to_string()));
        all.push(provider("opencode".to_string()));
        all.push(provider("opencode-go".to_string()));
        let catalog = opencode_backend_catalog(OpenCodeProviderCatalog {
            default: all
                .iter()
                .map(|item| (item.id.clone(), "model-0".to_string()))
                .collect(),
            all,
            connected: vec!["openai".to_string()],
        });

        let ids = catalog
            .all
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["openai", "opencode", "opencode-go"]);
        assert_eq!(catalog.connected, vec!["openai".to_string()]);
        assert_eq!(catalog.default.len(), 3);
        let bytes = serde_json::to_vec(&catalog).unwrap().len();
        assert!(bytes < 40_000, "catalog response is {bytes} bytes");
    }

    #[test]
    fn parses_all_opencode_go_subscription_windows() {
        let meters = opencode_go_usage_from_value(
            &json!({
                "usage": {
                    "rolling": {"status": "warning", "percent": 82.0, "resetsAt": "2027-01-15T12:00:00Z"},
                    "weekly": {"status": "active", "percent": 34.0, "resetsAt": 1_800_000_000},
                    "monthly": {"status": "rate-limited", "percent": 100.0}
                }
            }),
            42,
        )
        .expect("Go usage should parse");

        assert_eq!(meters.len(), 3);
        assert_eq!(meters[0].label, "OpenCode Go 5-hour");
        assert_eq!(meters[0].state, ProviderAccountUsageMeterState::Warning);
        assert_eq!(meters[1].label, "OpenCode Go weekly");
        assert_eq!(meters[1].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(meters[2].label, "OpenCode Go monthly");
        assert_eq!(meters[2].state, ProviderAccountUsageMeterState::Exhausted);
    }

    #[test]
    fn opencode_go_usage_is_fail_closed_without_reported_windows() {
        assert!(opencode_go_usage_from_value(&json!({}), 42).is_none());
        assert!(opencode_go_usage_from_value(
            &json!({"usage": {"rolling": {"status": "active"}}}),
            42
        )
        .is_none());
    }

    #[test]
    fn opencode_timestamps_accept_seconds_milliseconds_and_rfc3339() {
        assert_eq!(
            provider_timestamp_ms(&json!(1_800_000_000)),
            Some(1_800_000_000_000)
        );
        assert_eq!(
            provider_timestamp_ms(&json!(1_800_000_000_000u64)),
            Some(1_800_000_000_000)
        );
        assert_eq!(
            provider_timestamp_ms(&json!("2027-01-15T12:00:00Z")),
            Some(1_800_014_400_000)
        );
        assert_eq!(provider_timestamp_ms(&json!("not-a-time")), None);
    }

    #[test]
    fn opencode_credentials_accept_only_valid_observed_provider_keys() {
        eprintln!("case reads_only_valid_opencode_provider_keys");
        {
            let root = std::env::temp_dir().join(format!(
                "chariox-opencode-go-key-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            let data_home = root.join("data");
            fs::create_dir_all(data_home.join("opencode")).expect("auth directory should create");
            fs::write(
                data_home.join("opencode/credentials.json"),
                r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"go-selected-profile-key"}},{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"zen-selected-profile-key"}},{"id":"cred_openai","integrationID":"openai","value":{"type":"oauth","access":"ignored"}}]"#,
            )
            .expect("auth file should write");
            let environment =
                BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);

            assert_eq!(
                opencode_provider_api_key(&environment, "opencode-go")
                    .as_deref()
                    .map(String::as_str),
                Some("go-selected-profile-key")
            );
            assert_eq!(
                opencode_provider_api_key(&environment, "opencode")
                    .as_deref()
                    .map(String::as_str),
                Some("zen-selected-profile-key")
            );
            let _ = fs::remove_dir_all(root);
        }
        eprintln!("case rejects_menu_output_as_an_opencode_api_key");
        {
            let root = std::env::temp_dir().join(format!(
                "chariox-opencode-invalid-key-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            let data_home = root.join("data");
            fs::create_dir_all(data_home.join("opencode")).expect("auth directory should create");
            fs::write(
                data_home.join("opencode/credentials.json"),
                r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"└ enter"}}]"#,
            )
            .expect("auth file should write");
            let environment =
                BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);

            assert_eq!(opencode_provider_api_key(&environment, "opencode-go"), None);
            assert_eq!(
                inspect_opencode_credentials(&environment),
                OpenCodeCredentialInspection::Malformed
            );
            let _ = fs::remove_dir_all(root);
        }
        eprintln!("case rejects_unobserved_and_control_character_opencode_credentials");
        {
            let root = std::env::temp_dir().join(format!(
                "chariox-opencode-unobserved-credentials-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            let data_home = root.join("data");
            let environment =
                BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);

            assert_eq!(
                inspect_opencode_credentials(&environment),
                OpenCodeCredentialInspection::NotObserved
            );

            fs::create_dir_all(data_home.join("opencode")).expect("auth directory should create");
            fs::write(
                data_home.join("opencode/credentials.json"),
                r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"opaque\u0000key"}}]"#,
            )
            .expect("auth file should write");
            assert_eq!(opencode_provider_api_key(&environment, "opencode-go"), None);
            assert_eq!(
                inspect_opencode_credentials(&environment),
                OpenCodeCredentialInspection::Malformed
            );
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn accepts_opencode_oauth_and_short_opaque_api_credentials() {
        let root = std::env::temp_dir().join(format!(
            "chariox-opencode-valid-credentials-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let data_home = root.join("data");
        fs::create_dir_all(data_home.join("opencode")).expect("auth directory should create");
        let environment =
            BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);

        fs::write(
            data_home.join("opencode/credentials.json"),
            r#"[{"id":"cred_openai","integrationID":"openai","value":{"type":"oauth","access":"oauth-token","refresh":"refresh-token"}}]"#,
        )
        .expect("OAuth auth file should write");
        assert_eq!(
            inspect_opencode_credentials(&environment),
            OpenCodeCredentialInspection::Valid
        );

        fs::write(
            data_home.join("opencode/credentials.json"),
            r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"go-key"}},{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"zen-key"}},{"id":"cred_openai","integrationID":"openai","value":{"type":"oauth","access":"oauth-token"}}]"#,
        )
        .expect("mixed service auth file should write");
        let services = inspect_opencode_services(&environment);
        assert_eq!(
            services
                .iter()
                .map(|service| (
                    service.service_id.as_str(),
                    service.label.as_str(),
                    service.credential_type,
                    service.billing_kind,
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "openai",
                    "OpenAI",
                    crate::account_profile::ProviderAccountServiceCredentialType::Oauth,
                    None,
                ),
                (
                    "opencode",
                    "OpenCode Zen",
                    crate::account_profile::ProviderAccountServiceCredentialType::ApiKey,
                    Some(crate::account_profile::ProviderCredentialKind::Prepaid),
                ),
                (
                    "opencode-go",
                    "OpenCode Go",
                    crate::account_profile::ProviderAccountServiceCredentialType::ApiKey,
                    Some(crate::account_profile::ProviderCredentialKind::Subscription),
                ),
            ]
        );

        fs::write(
            data_home.join("opencode/credentials.json"),
            r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"短鍵"}}]"#,
        )
        .expect("API auth file should write");
        assert_eq!(
            opencode_provider_api_key(&environment, "opencode-go")
                .as_deref()
                .map(String::as_str),
            Some("短鍵")
        );
        assert_eq!(
            inspect_opencode_credentials(&environment),
            OpenCodeCredentialInspection::Valid
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn copied_opencode_go_login_allows_inconclusive_usage_check_while_rejecting_explicit_denials() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        struct RestoreEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (name, value) in self.0.drain(..) {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
        let _restore = RestoreEnv(vec![
            (
                "CHARIOX_OPENCODE_BIN",
                std::env::var_os("CHARIOX_OPENCODE_BIN"),
            ),
            (
                "CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS",
                std::env::var_os("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS"),
            ),
        ]);

        let root = crate::test_support::TestTempDir::new("opencode-go-copy-check");
        let data_home = root.path().join("data");
        fs::create_dir_all(data_home.join("opencode")).expect("auth directory should create");
        fs::write(
            data_home.join("opencode/credentials.json"),
            r#"[{"id":"cred_opencode-go","integrationID":"opencode-go","value":{"type":"key","key":"synthetic-go-key"}}]"#,
        )
        .expect("auth file should write");
        let environment =
            BTreeMap::from([("XDG_DATA_HOME".to_string(), data_home.display().to_string())]);
        // The copy arrives anew each time: OpenCode has not taken it yet.
        let arrive_again = || {
            let _ = fs::remove_file(data_home.join("opencode/credentials.known"));
        };

        let ok_cli = crate::test_support::opencode_2::write_program(root.path());
        std::env::set_var("CHARIOX_OPENCODE_BIN", &ok_cli);

        std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "401");
        assert_eq!(
            check_copied_opencode_login(&environment),
            Err(OpenCodeCopyCheck::Rejected)
        );

        std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "403");
        assert_eq!(
            check_copied_opencode_login(&environment),
            Err(OpenCodeCopyCheck::Rejected)
        );

        // An inconclusive usage check (e.g. 5xx, rate limit, timeout, or non-entitlement 403)
        // must not block copying a login the official CLI accepted.
        std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "500");
        assert_eq!(check_copied_opencode_login(&environment), Ok(()));

        std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "200");
        assert_eq!(check_copied_opencode_login(&environment), Ok(()));

        assert_eq!(
            crate::provider::installed_opencode_version(&ok_cli).as_deref(),
            Some("2.6.7")
        );

        // Official CLI failures still fail closed even when usage would succeed.
        let failing_cli = root.path().join("opencode-fail");
        fs::write(&failing_cli, "#!/bin/sh\nexit 2\n").expect("failing CLI should write");
        fs::set_permissions(&failing_cli, fs::Permissions::from_mode(0o700))
            .expect("failing CLI should be executable");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &failing_cli);
        arrive_again();
        assert_eq!(
            check_copied_opencode_login(&environment),
            Err(OpenCodeCopyCheck::Inconclusive)
        );

        std::env::set_var("CHARIOX_OPENCODE_BIN", root.path().join("missing-opencode"));
        assert_eq!(
            check_copied_opencode_login(&environment),
            Err(OpenCodeCopyCheck::CliMissing)
        );
    }
}

#[cfg(all(test, unix))]
mod bounded_output_tests {
    use super::*;

    #[test]
    fn a_stalled_status_probe_is_killed_at_its_deadline() {
        let mut quick = crate::process_spawn::command("sh");
        quick.args(["-c", "printf ok"]);
        let output = bounded_output(quick, "quick probe", Duration::from_secs(10)).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ok");

        // A launcher that exits while a descendant still holds its pipes.
        let mut detached = crate::process_spawn::command("sh");
        detached.args(["-c", "sleep 30 & printf ok"]);
        let started = std::time::Instant::now();
        let output = bounded_output(detached, "detached probe", Duration::from_secs(10)).unwrap();
        assert_eq!(output.stdout, b"ok");
        assert!(started.elapsed() < Duration::from_secs(5));

        let survived = std::env::temp_dir().join(format!(
            "chariox-bounded-probe-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let mut stalled = crate::process_spawn::command("sh");
        stalled.args([
            "-c",
            &format!("(sleep 0.5; touch '{}') & sleep 30", survived.display()),
        ]);
        let started = std::time::Instant::now();
        let error = bounded_output(stalled, "stalled probe", Duration::from_millis(200))
            .expect_err("a stalled probe fails at its deadline");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(error.to_string().contains("stalled probe did not answer"));
        std::thread::sleep(Duration::from_secs(1));
        assert!(
            !survived.exists(),
            "the timed-out probe's descendant is ended"
        );
    }

    #[test]
    fn load_provider_catalog_for_skips_relay_query_when_shutdown_cancelled() {
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let temp = crate::test_support::TestTempDir::new("row-715-catalog-cancel-relay");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake relay listener");
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop_listener = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let accepted_clone = Arc::clone(&accepted);
        let stop_clone = Arc::clone(&stop_listener);
        let server = std::thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted_clone.fetch_add(1, Ordering::SeqCst);
                        drop(stream);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let mut config = DaemonConfig::for_tests().with_session_history_root(temp.path().join("h"));
        config.relay_url = Some(format!("http://{addr}"));
        config.relay_token = Some("test-token".to_string());
        let registry =
            crate::account_profile::ProviderAccountProfileRegistry::open(temp.path().join("acct"))
                .expect("registry");

        let handle = std::thread::spawn(move || {
            let _stops = crate::shutdown::stop_cancels_this_thread();
            crate::shutdown::stop_begins_on_this_thread();
            load_provider_catalog_for(
                config,
                registry,
                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                GetProviderCatalogRequest::default(),
                CatalogLoad::Requested,
            )
        });
        let result = handle.join().expect("catalog thread should not panic");
        stop_listener.store(true, Ordering::Relaxed);
        let _ = server.join();

        let error = result.expect_err("cancelled catalog load must return an error");
        assert!(
            error.to_string().contains("cancelled"),
            "expected cancellation error, got: {error}"
        );
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            0,
            "cancelled catalog load must not start relay queries"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row_1362_provider_version_probes_cache_by_binary_revision_and_invalidate_on_upgrade() {
        use std::os::unix::fs::PermissionsExt;

        let temp = crate::test_support::TestTempDir::new("row-1362-version-cache");
        let calls = temp.path().join("calls");
        let executable = temp.path().join("opencode");
        let write_stub = |version: &str| {
            std::fs::write(
                &executable,
                format!(
                    "#!/bin/sh\nprintf 'hit\\n' >> '{}'\nprintf '%s\\n' '{}'\n",
                    calls.display(),
                    version
                ),
            )
            .unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let hit_count = || {
            std::fs::read_to_string(&calls)
                .map(|text| text.lines().count())
                .unwrap_or(0)
        };

        write_stub("1.2.3");
        assert_eq!(command_version(&executable).unwrap(), "1.2.3");
        assert_eq!(command_version(&executable).unwrap(), "1.2.3");
        assert_eq!(
            hit_count(),
            1,
            "unchanged binary must reuse cached --version probe without forking again"
        );

        // Replacing the binary changes its revision and invalidates the cache immediately.
        write_stub("1.2.40");
        assert_eq!(command_version(&executable).unwrap(), "1.2.40");
        assert_eq!(command_version(&executable).unwrap(), "1.2.40");
        assert_eq!(
            hit_count(),
            2,
            "upgraded binary must re-probe once and cache the new version"
        );
    }

    #[cfg(unix)]
    #[test]
    fn broad_catalog_does_not_mark_signed_out_claude_connected_when_cli_installed() {
        use std::os::unix::fs::PermissionsExt;

        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let temp = crate::test_support::TestTempDir::new("claude-signed-out-catalog");
        let fake_claude = temp.path().join("claude");
        std::fs::write(&fake_claude, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);
        std::env::set_var("CHARIOX_OPENCODE_BIN", temp.path().join("missing-opencode"));
        std::env::set_var("CHARIOX_CODEX_BIN", temp.path().join("missing-codex"));
        std::env::set_var(
            "CHARIOX_ANTIGRAVITY_BIN",
            temp.path().join("missing-antigravity"),
        );

        let config = DaemonConfig::for_tests().with_session_history_root(temp.path().join("state"));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            temp.path().join("profiles.json"),
        )
        .unwrap();
        registry
            .migrate_effective_defaults("local", &temp.path().join("home"))
            .unwrap();

        for load in [CatalogLoad::Requested, CatalogLoad::Warmup] {
            let catalog = load_provider_catalog_for(
                config.clone(),
                registry.clone(),
                "local".to_string(),
                GetProviderCatalogRequest::default(),
                load,
            )
            .unwrap();
            assert!(
                catalog.connected.is_empty(),
                "signed-out Claude must not be marked connected on {load:?}: {:?}",
                catalog.connected
            );
            assert!(
                catalog.all.iter().any(|provider| provider.id == "claude-p"),
                "offline Claude catalog entry stays in `all`"
            );
        }

        // Signing in to the default Claude account makes Claude connected.
        let default_claude = registry
            .list("local", Some("claude"))
            .unwrap()
            .into_iter()
            .find(|profile| profile.is_default)
            .unwrap();
        registry
            .update_observation(
                "local",
                "claude",
                &default_claude.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("alice@example.com".to_string()),
                Some("max".to_string()),
                None,
                None,
            )
            .unwrap();
        let authenticated_catalog = load_provider_catalog_for(
            config.clone(),
            registry.clone(),
            "local".to_string(),
            GetProviderCatalogRequest::default(),
            CatalogLoad::Requested,
        )
        .unwrap();
        assert_eq!(
            authenticated_catalog.connected,
            vec!["claude-headless".to_string(), "claude-p".to_string()]
        );

        // Logging out of the default Claude account disconnects Claude again.
        registry
            .mark_logged_out("local", "claude", &default_claude.profile_id)
            .unwrap();
        let logged_out_default = load_provider_catalog_for(
            config.clone(),
            registry.clone(),
            "local".to_string(),
            GetProviderCatalogRequest::default(),
            CatalogLoad::Requested,
        )
        .unwrap();
        assert!(
            logged_out_default.connected.is_empty(),
            "logged-out default Claude must not stay connected: {:?}",
            logged_out_default.connected
        );

        // A managed Claude account that was logged out also stays disconnected.
        let managed = registry.create_managed("local", "claude", "Work").unwrap();
        registry
            .set_default("local", "claude", &managed.profile_id)
            .unwrap();
        registry
            .update_observation(
                "local",
                "claude",
                &managed.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("work@example.com".to_string()),
                Some("pro".to_string()),
                None,
                None,
            )
            .unwrap();
        let managed_authenticated = load_provider_catalog_for(
            config.clone(),
            registry.clone(),
            "local".to_string(),
            GetProviderCatalogRequest::default(),
            CatalogLoad::Requested,
        )
        .unwrap();
        assert_eq!(
            managed_authenticated.connected,
            vec!["claude-headless".to_string(), "claude-p".to_string()]
        );

        registry
            .mark_logged_out("local", "claude", &managed.profile_id)
            .unwrap();
        let managed_logged_out = load_provider_catalog_for(
            config,
            registry,
            "local".to_string(),
            GetProviderCatalogRequest::default(),
            CatalogLoad::Requested,
        )
        .unwrap();
        assert!(
            managed_logged_out.connected.is_empty(),
            "logged-out managed Claude must not stay connected: {:?}",
            managed_logged_out.connected
        );
    }

    #[cfg(unix)]
    #[test]
    fn focused_other_provider_catalog_does_not_mark_claude_connected() {
        use std::os::unix::fs::PermissionsExt;

        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let temp = crate::test_support::TestTempDir::new("claude-focused-other-catalog");
        let fake_claude = temp.path().join("claude");
        std::fs::write(&fake_claude, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);
        std::env::set_var(
            "CHARIOX_ANTIGRAVITY_BIN",
            temp.path().join("missing-antigravity"),
        );

        let config = DaemonConfig::for_tests().with_session_history_root(temp.path().join("state"));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            temp.path().join("profiles.json"),
        )
        .unwrap();
        registry
            .migrate_effective_defaults("local", &temp.path().join("home"))
            .unwrap();
        let default_claude = registry
            .list("local", Some("claude"))
            .unwrap()
            .into_iter()
            .find(|profile| profile.is_default)
            .unwrap();
        registry
            .update_observation(
                "local",
                "claude",
                &default_claude.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                Some("alice@example.com".to_string()),
                Some("max".to_string()),
                None,
                None,
            )
            .unwrap();

        let catalog = load_provider_catalog_for(
            config,
            registry,
            "local".to_string(),
            GetProviderCatalogRequest {
                provider: Some("antigravity".to_string()),
                ..Default::default()
            },
            CatalogLoad::Requested,
        )
        .unwrap();
        assert!(
            !catalog
                .connected
                .iter()
                .any(|id| id == "claude-p" || id == "claude-headless"),
            "a request focused on another provider must not mark Claude connected: {:?}",
            catalog.connected
        );
    }
}
