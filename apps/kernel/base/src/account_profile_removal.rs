//! A local account removal outlives the request, including a restart with the Vault locked.
use super::*;
use crate::config::{DaemonConfig, UserCredentialSourceConfig};
use crate::managed_context::target_vault;
use crate::provider::{
    provider_account_credential_id, remove_provider_account_credential,
    remove_unreadable_provider_account_credential,
};

const REMOVE: &str = "remove provider account";

/// Stored instead of the active registration until local cleanup is complete.
/// No provider value or path from a request is stored or replayed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAccountRemoval {
    owner: String,
    provider: String,
    profile_id: String,
    folder: Option<(u64, u64)>,
    descriptor: Option<(u64, u64)>,
    #[cfg(any(target_os = "macos", all(test, unix)))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_scope: Option<String>,
}

fn changed() -> DaemonError {
    registry_error(
        REMOVE,
        "The account changed. Its replacement was left alone. Check Accounts and try again.",
    )
}

impl RegistryDocument {
    pub(super) fn removing(&self, owner: &str, provider: &str, id: &str) -> bool {
        self.pending_account_removals
            .iter()
            .any(|r| r.owner == owner && r.provider == provider && r.profile_id == id)
    }

    pub(super) fn check_removal(
        &self,
        owner: &str,
        provider: &str,
        id: &str,
    ) -> Result<(), DaemonError> {
        if self.removing(owner, provider, id) {
            return Err(registry_error(
                REMOVE,
                "This account is being removed. Unlock the Vault and try again.",
            ));
        }
        Ok(())
    }
}

// A native Claude login can be present without a Vault descriptor or any files.
// Never include the unscoped service, even for an imported account.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn owned_claude_scope(
    document: &RegistryDocument,
    index: Option<usize>,
    root: &Path,
) -> Result<String, DaemonError> {
    let ProviderAccountLocator::Claude {
        claude_config_dir, ..
    } = ProviderAccountLocator::managed("claude", root)?
    else {
        return Err(changed());
    };
    let service = scoped_claude_keychain_service(&claude_config_dir);
    // The provider only uses eight hex digits. Protect even a different registered
    // path that happens to map to the same Keychain item.
    for (i, other) in document.profiles.iter().enumerate() {
        if Some(i) == index {
            continue;
        }
        if let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = &other.locator
        {
            if scoped_claude_keychain_service(claude_config_dir) == service {
                return Err(changed());
            }
        }
    }
    Ok(service)
}

fn descriptor_identity(
    owner: &str,
    provider: &str,
    id: &str,
) -> Result<Option<(u64, u64)>, DaemonError> {
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    let key = provider_account_credential_id(owner, provider, id);
    // Of an entry that cannot be read only the file speaks: its name belongs to this account alone.
    // Its token is a question of its own, answered where it is deleted.
    if registry.unreadable(&key)?.is_none() {
        let Some(entry) = registry.get(&key)? else {
            return Ok(None);
        };
        let foreign = entry.id != key
            || !matches!(&entry.source, UserCredentialSourceConfig::Vault {key: slot} if slot == &key)
            || !entry.metadata.as_ref().is_some_and(|m| {
                m.created_by_kind.as_deref() == Some("provider_account_profile")
                    && m.created_by_id.as_deref() == Some(id)
                    && m.provider.as_deref() == Some(provider)
            });
        if foreign || registry.other_handle_using_vault_key(&key, &key)?.is_some() {
            return Err(registry_error(
                REMOVE,
                "Another sign-in may use this Vault entry. It was left alone.",
            ));
        }
    }
    let file = fs::symlink_metadata(registry.path_for(&key)?).map_err(registry_io(REMOVE))?;
    if !file.is_file() {
        return Err(changed());
    }
    file_identity(&file).map(Some)
}

#[cfg(unix)]
fn file_identity(file: &fs::Metadata) -> Result<(u64, u64), DaemonError> {
    use std::os::unix::fs::MetadataExt;
    Ok((file.dev(), file.ino()))
}

#[cfg(not(unix))]
fn file_identity(file: &fs::Metadata) -> Result<(u64, u64), DaemonError> {
    let created = file
        .created()
        .map_err(registry_io(REMOVE))?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| changed())?;
    Ok((created.as_secs(), u64::from(created.subsec_nanos())))
}

impl ProviderAccountProfileRegistry {
    fn owned_folder(
        &self,
        document: &RegistryDocument,
        index: Option<usize>,
        root: &Path,
    ) -> Result<Option<(u64, u64)>, DaemonError> {
        if !path_entry_exists(root)? {
            return Ok(None);
        }
        let metadata = fs::symlink_metadata(root).map_err(registry_io(REMOVE))?;
        if !metadata.is_dir() {
            return Err(changed());
        }
        let canonical = fs::canonicalize(root).map_err(registry_io(REMOVE))?;
        for (i, other) in document.profiles.iter().enumerate() {
            if Some(i) == index {
                continue;
            }
            for path in other.locator.roots() {
                let physical = match fs::canonicalize(path) {
                    Ok(path) => path,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => path.to_owned(),
                    Err(error) => return Err(registry_io(REMOVE)(error)),
                };
                if path.starts_with(root)
                    || root.starts_with(path)
                    || physical.starts_with(&canonical)
                    || canonical.starts_with(physical)
                {
                    return Err(registry_error(
                        REMOVE,
                        "Another account uses this folder. It was left alone.",
                    ));
                }
            }
        }
        file_identity(&metadata).map(Some)
    }

    fn local_removal(
        &self,
        config: &DaemonConfig,
        document: &RegistryDocument,
        index: usize,
    ) -> Result<LocalAccountRemoval, DaemonError> {
        let stored = &document.profiles[index];
        let profile = &stored.public;
        let owner = &profile.owner_user_id;
        let provider = &profile.provider;
        let id = validate_profile_id(&profile.profile_id)?;
        // A transfer can keep the source's "linked" origin, but the receiving
        // machine's locator must still be its own private managed directory.
        let owns_login = stored.local_credential_source.is_none();
        let managed = owns_login
            && (profile.origin == ProviderAccountProfileOrigin::CharioxCreated
                || stored.managed_context_replica.is_some()
                || stored.materialized_replica);
        ensure_no_credential_dependents(document, index, managed)?;
        let folder = if managed {
            let root = self.managed_profile_root(owner, provider, id);
            if stored.locator != ProviderAccountLocator::managed(provider, &root)? {
                return Err(changed());
            }
            let folder = self.owned_folder(document, Some(index), &root)?;
            if folder.is_some()
                && stored.replica_root_identity.is_some()
                && folder != stored.replica_root_identity
            {
                return Err(changed());
            }
            #[cfg(unix)]
            if let Some(identity) = folder {
                let parent = managed_fs::ManagedProviderParent::open(
                    &self.path,
                    &safe_path_component(owner),
                    provider,
                )?;
                if parent.identity(id)? != identity {
                    return Err(changed());
                }
            }
            folder
        } else {
            None
        };
        let descriptor = if owns_login {
            descriptor_identity(owner, provider, id)?
        } else {
            None
        };
        if descriptor.is_some() && !target_vault::target_vault_is_open(config)? {
            return Err(registry_error(
                REMOVE,
                "Unlock the Vault before removing this account.",
            ));
        }
        Ok(LocalAccountRemoval {
            owner: owner.clone(),
            provider: provider.clone(),
            profile_id: id.to_string(),
            folder,
            descriptor,
            #[cfg(any(target_os = "macos", all(test, unix)))]
            claude_scope: if managed && provider == "claude" {
                Some(owned_claude_scope(
                    document,
                    Some(index),
                    &self.managed_profile_root(owner, provider, id),
                )?)
            } else {
                None
            },
        })
    }

    pub fn prepare_local_removal(
        &self,
        config: &DaemonConfig,
        owner: &str,
        provider: &str,
        id: &str,
    ) -> Result<LocalAccountRemoval, DaemonError> {
        let document = self.read_document()?;
        let index = resolved_profile_index(&document, owner, provider, id)?;
        self.local_removal(config, &document, index)
    }

    pub(super) fn stage_local_removal(
        &self,
        config: &DaemonConfig,
        document: &mut RegistryDocument,
        index: usize,
        expected: &LocalAccountRemoval,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let pending = self.local_removal(config, document, index)?;
        if pending != *expected {
            return Err(changed());
        }
        let mut next = document.clone();
        let removed = take_registration(&mut next, &pending.owner, &pending.provider, index);
        next.pending_account_removals.push(pending);
        self.persist_locked(&next)?;
        *document = next;
        Ok(project_usage_freshness(removed.public))
    }

    pub fn remove_local_account<T>(
        &self,
        config: &DaemonConfig,
        expected: &LocalAccountRemoval,
        before_remove: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<(ProviderAccountProfile, T), DaemonError> {
        let _slot =
            self.reserve_login(&expected.owner, &expected.provider, &expected.profile_id)?;
        let current = self.prepare_local_removal(
            config,
            &expected.owner,
            &expected.provider,
            &expected.profile_id,
        )?;
        if current != *expected {
            return Err(changed());
        }
        // Checking live uses can itself read profiles. Keep the per-login reservation,
        // but do not take the registry write lock until that check is over.
        let checked = before_remove()?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(
            &document,
            &expected.owner,
            &expected.provider,
            &expected.profile_id,
        )?;
        let removed = self.stage_local_removal(config, &mut document, index, expected)?;
        self.finish_local_removal(config, &mut document, expected)?;
        Ok((removed, checked))
    }

    fn finish_local_removal(
        &self,
        config: &DaemonConfig,
        document: &mut RegistryDocument,
        pending: &LocalAccountRemoval,
    ) -> Result<(), DaemonError> {
        let owner = &pending.owner;
        let provider = normalize_provider(&pending.provider)?;
        let id = validate_profile_id(&pending.profile_id)?;
        if document.profiles.iter().any(|p| {
            p.public.owner_user_id == *owner
                && p.public.provider == provider
                && p.public.profile_id == id
        }) {
            return Err(changed());
        }
        let root = self.managed_profile_root(owner, provider, id);
        let folder = if pending.folder.is_some() {
            self.owned_folder(document, None, &root)?
        } else {
            None
        };
        if folder.is_some() && folder != pending.folder {
            return Err(changed());
        }
        // The helper deletes the value first. If the descriptor is gone too, replay must
        // never look up and delete some new value under the old deterministic name.
        let mut damaged = None;
        if pending.descriptor.is_some() {
            if let Some(current) = descriptor_identity(owner, provider, id)? {
                if Some(current) != pending.descriptor {
                    return Err(changed());
                }
                // What follows can still fail. Until all of it is done a damaged sign-in can come back.
                damaged =
                    remove_unreadable_provider_account_credential(config, owner, provider, id)?;
                if damaged.is_none() {
                    remove_provider_account_credential(config, owner, provider, id)?;
                }
            }
        }
        #[cfg(any(target_os = "macos", all(test, unix)))]
        if let Some(scope) = &pending.claude_scope {
            if provider != "claude"
                || (pending.folder.is_none() && path_entry_exists(&root)?)
                || &owned_claude_scope(document, None, &root)? != scope
            {
                return Err(changed());
            }
            // Keep the reservation and folder on error. Retry this local operation
            // on replay without contacting the provider or revoking other copies.
            copy_notice::delete_claude_keychain_login(scope)?;
        }
        if let Some(identity) = folder {
            #[cfg(unix)]
            {
                let parent = managed_fs::ManagedProviderParent::open(
                    &self.path,
                    &safe_path_component(owner),
                    provider,
                )?;
                parent.remove_matching(id, identity)?;
                parent.sync()?;
            }
            #[cfg(not(unix))]
            {
                let _ = identity;
                remove_managed_root(&root, &self.path)?;
            }
        }
        let mut next = document.clone();
        next.pending_account_removals
            .retain(|entry| entry != pending);
        self.persist_locked(&next)?;
        *document = next;
        if let Some(damaged) = damaged {
            damaged.finish();
        }
        Ok(())
    }

    pub fn finish_pending_account_removals(
        &self,
        config: &DaemonConfig,
    ) -> Result<(), DaemonError> {
        let mut document = self.write_document()?;
        let mut failure = None;
        for pending in document.pending_account_removals.clone() {
            let waits_for_the_vault = (|| {
                Ok::<_, DaemonError>(
                    pending.descriptor.is_some()
                        && !target_vault::target_vault_is_open(config)?
                        && crate::provider::provider_account_credential_registered(
                            &pending.owner,
                            &pending.provider,
                            &pending.profile_id,
                        )?,
                )
            })();
            match waits_for_the_vault {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                    continue;
                }
            }
            if let Err(error) = self.finish_local_removal(config, &mut document, &pending) {
                // A changed identity on one account must not strand unrelated removals.
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
