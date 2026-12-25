//! MP-08 / MP-10 / MP-11: conditional public catalogs; ordinary kernel authority.
use super::provider_catalog_control::{CatalogRead, CatalogReadMode};
use crate::error::DaemonError;
use crate::local::{
    ClientCatalogRevisions, ClientCatalogSnapshot, GetClientCatalogSnapshotRequest,
    GetProviderCatalogRequest, LocalDaemonResponse,
};
use crate::provider::OpenCodeProviderCatalog;
use crate::runtime::projection::{DaemonConfigProjectionStore, ProviderCatalogProjectionStore};
use serde::Serialize;
use sha2::{Digest, Sha256};

struct SnapshotRead<'a> {
    mode: CatalogReadMode,
    allow_stale: bool,
    known: Option<&'a ClientCatalogRevisions>,
}

pub(super) async fn catalog_revisions(
    providers: &ProviderCatalogProjectionStore,
    config: &DaemonConfigProjectionStore,
    accounts: &crate::account_profile::ProviderAccountProfileRegistry,
    owner: &str,
    request: GetProviderCatalogRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let snapshot = load(
        providers,
        config,
        accounts,
        owner,
        request,
        SnapshotRead {
            mode: CatalogReadMode::Silent,
            allow_stale: false,
            known: None,
        },
    )
    .await?;
    Ok(LocalDaemonResponse::ClientCatalogRevisions {
        revisions: snapshot.revisions,
    })
}

pub(super) async fn catalog_snapshot(
    providers: &ProviderCatalogProjectionStore,
    config: &DaemonConfigProjectionStore,
    accounts: &crate::account_profile::ProviderAccountProfileRegistry,
    owner: &str,
    request: GetClientCatalogSnapshotRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let known = request.known;
    let mut snapshot = load(
        providers,
        config,
        accounts,
        owner,
        request.scope,
        SnapshotRead {
            mode: CatalogReadMode::Passive,
            allow_stale: true,
            known: known.as_ref(),
        },
    )
    .await?;
    // Unlocking, reconnecting, or reloading a page must never wake machine
    // provider discovery (boot discovery and explicit auth changes handle it).
    if let Some(known) = known {
        if known.provider_accounts == snapshot.revisions.provider_accounts {
            snapshot.provider_accounts = None;
        }
        if known.provider_catalog == snapshot.revisions.provider_catalog {
            snapshot.provider_catalog = None;
        }
        if known.provider_commands == snapshot.revisions.provider_commands {
            snapshot.provider_commands = None;
        }
        if known.terminal_commands == snapshot.revisions.terminal_commands {
            snapshot.terminal_commands = None;
        }
    }
    Ok(LocalDaemonResponse::ClientCatalogSnapshot { snapshot })
}

async fn load(
    providers: &ProviderCatalogProjectionStore,
    config: &DaemonConfigProjectionStore,
    accounts: &crate::account_profile::ProviderAccountProfileRegistry,
    owner: &str,
    request: GetProviderCatalogRequest,
    read: SnapshotRead<'_>,
) -> Result<ClientCatalogSnapshot, DaemonError> {
    let owner =
        crate::account_profile::provider_account_authority_owner_user_id(&config.snapshot(), owner);
    let provider = request.provider.clone();
    let catalog = super::provider_catalog_control::read_catalog_with_mode(
        providers,
        config,
        accounts,
        &owner,
        request,
        read.mode,
        read.allow_stale,
        read.known.is_some(),
    )
    .await?;
    // Accounts are read after discovery: a rename during a slow read is never missed.
    let profiles = accounts.list(&owner, provider.as_deref())?;
    let commands =
        super::provider_catalog_control::execute_get_provider_command_catalogs_request()?;
    let LocalDaemonResponse::ProviderCommandCatalogs { catalogs: commands } = commands else {
        unreachable!()
    };
    let terminal = super::terminal_command_catalog::terminal_command_catalog()?;
    // A scope still being discovered keeps the caller's copy; the change event
    // that ends discovery makes it ask again.
    let (catalog_revision, catalog) = match (catalog, read.known) {
        (CatalogRead::Loaded(catalog) | CatalogRead::LoadedStale(catalog), _) => {
            let catalog = usable_providers_only(catalog);
            (revision(&catalog)?, Some(catalog))
        }
        (CatalogRead::Revalidating, Some(known)) => (known.provider_catalog.clone(), None),
        (CatalogRead::Revalidating, None) => {
            unreachable!("only a caller holding a catalog may be answered while revalidating")
        }
    };
    Ok(ClientCatalogSnapshot {
        revisions: ClientCatalogRevisions {
            provider_accounts: revision(&profiles)?,
            provider_catalog: catalog_revision,
            provider_commands: revision(&commands)?,
            terminal_commands: terminal.revision.clone(),
        },
        provider_accounts: Some(profiles),
        provider_catalog: catalog,
        provider_commands: Some(commands),
        terminal_commands: Some(terminal),
    })
}

/// Backends' own providers: a client can still offer them through a slice's
/// account although this host has not connected them.
fn is_backend_provider(id: &str) -> bool {
    id == "opencode-go" || crate::provider::provider_descriptor_for_launch_id(id).is_some()
}

/// Clients offer only providers that are connected, reachable on a remote
/// machine, or a backend's own. OpenCode lists every other models.dev provider
/// too, which made the snapshot megabytes (235 providers and 9,173 models:
/// 3.2 MB per Room list open over the relay).
pub(super) fn usable_providers_only(
    mut catalog: OpenCodeProviderCatalog,
) -> OpenCodeProviderCatalog {
    let usable = |provider: &crate::provider::OpenCodeProviderInfo| {
        catalog.connected.contains(&provider.id)
            || !provider.remote_machine_aliases.is_empty()
            || is_backend_provider(&provider.id)
    };
    let kept: Vec<_> = catalog.all.into_iter().filter(usable).collect();
    catalog
        .default
        .retain(|provider, _| kept.iter().any(|kept| &kept.id == provider));
    catalog.all = kept;
    catalog
}

fn revision(value: &impl Serialize) -> Result<String, DaemonError> {
    serde_json::to_vec(value)
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .map_err(|error| DaemonError::LocalTransport {
            operation: "catalog revision",
            message: error.to_string(),
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mp08_mp10_mp11_catalog_revisions_are_content_hashes() {
        let value = serde_json::json!({"models": {"one": {"name":"one"}}});
        let same = serde_json::json!({"models": {"one": {"name":"one"}}});
        let changed = serde_json::json!({"models": {"one": {"name":"updated"}}});
        assert_eq!(revision(&value).unwrap(), revision(&same).unwrap());
        assert_ne!(revision(&value).unwrap(), revision(&changed).unwrap());
        assert_eq!(revision(&value).unwrap().len(), 64);
    }
}
