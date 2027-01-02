// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A local account removal outlives the request, including an Undo window and restarts with the Vault locked.
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

use super::*;
use crate::config::{DaemonConfig, UserCredentialSourceConfig};
use crate::managed_context::target_vault;
use crate::provider::{provider_account_credential_id, remove_provider_account_credential};

const REMOVE: &str = "remove provider account";
const UNDO_REMOVE: &str = "undo provider account removal";
const RECENT_REMOVAL_HISTORY_LIMIT: usize = 64;

/// Matches `deleteUndoMs` in the web/terminal UI so every delete shares one Undo duration.
pub const PROVIDER_ACCOUNT_REMOVE_UNDO_DISPLAY_MS: u64 = 5_000;
/// Extra server-side cushion beyond the displayed countdown so a last-moment Undo press still succeeds.
pub const PROVIDER_ACCOUNT_REMOVE_UNDO_GRACE_MS: u64 = 2_000;
pub const PROVIDER_ACCOUNT_REMOVE_UNDO_KERNEL_MS: u64 =
    PROVIDER_ACCOUNT_REMOVE_UNDO_DISPLAY_MS + PROVIDER_ACCOUNT_REMOVE_UNDO_GRACE_MS;

/// Public, value-free description of a local account removal currently in its Undo window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingProviderAccountRemoval {
    pub removal_id: String,
    pub provider: String,
    pub profile_id: String,
    pub label: String,
    pub removed_at_ms: u64,
    pub undo_display_ms: u64,
    pub undo_display_until_ms: u64,
    #[serde(default)]
    pub undo_remaining_ms: u64,
    pub finalize_at_ms: u64,
}

/// Bound idle agent of a failed-trial account whose fallback waits until the Undo window expires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRemovalAgentFallback {
    pub session_id: String,
    pub agent_id: String,
    pub agent_label: String,
}

/// Saved registration held during the Undo window so Undo restores the exact entry
/// without touching files, Vault descriptors, or agent bindings before expiry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct UndoableAccountRemoval {
    pub(super) removal_id: String,
    pub(super) removed_at_ms: u64,
    pub(super) undo_display_ms: u64,
    pub(super) finalize_at_ms: u64,
    pub(super) stored: StoredProviderAccountProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) promoted_default_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fallback_agents: Vec<PendingRemovalAgentFallback>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fallback_aliases: Vec<String>,
}

impl UndoableAccountRemoval {
    fn to_public(&self, now_ms: u64) -> PendingProviderAccountRemoval {
        let undo_display_until_ms = self.removed_at_ms.saturating_add(self.undo_display_ms);
        PendingProviderAccountRemoval {
            removal_id: self.removal_id.clone(),
            provider: self.stored.public.provider.clone(),
            profile_id: self.stored.public.profile_id.clone(),
            label: self.stored.public.label.clone(),
            removed_at_ms: self.removed_at_ms,
            undo_display_ms: self.undo_display_ms,
            undo_display_until_ms,
            undo_remaining_ms: undo_display_until_ms.saturating_sub(now_ms),
            finalize_at_ms: self.finalize_at_ms,
        }
    }
}

/// Returned when a pending removal finishes its Undo window and commits local deletion.
#[derive(Clone, Debug)]
pub struct CompletedLocalAccountRemoval {
    pub owner: String,
    pub provider: String,
    pub profile_id: String,
    pub profile: Option<ProviderAccountProfile>,
    pub removal_id: Option<String>,
    pub fallback_agents: Vec<PendingRemovalAgentFallback>,
    pub fallback_aliases: Vec<String>,
    pub local_cleanup_deferred_for_vault: bool,
}

/// Returned when an active Undo window restores the removed account registration.
#[derive(Clone, Debug)]
pub struct UndoneLocalAccountRemoval {
    pub profile: ProviderAccountProfile,
    pub already_undone: bool,
}

#[derive(Clone, Debug)]
struct RecentUndoneRemoval {
    owner: String,
    provider: String,
    profile_id: String,
    removal_id: String,
}

#[derive(Clone, Debug)]
struct RecentFinalizedRemoval {
    owner: String,
    removal_id: String,
}

#[derive(Default)]
pub(super) struct RemovalUndoState {
    recent_undone: Mutex<VecDeque<RecentUndoneRemoval>>,
    recent_finalized: Mutex<VecDeque<RecentFinalizedRemoval>>,
    notify: tokio::sync::Notify,
}

impl RemovalUndoState {
    fn record_undone(&self, owner: &str, provider: &str, profile_id: &str, removal_id: &str) {
        let mut recent = self
            .recent_undone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recent.retain(|entry| entry.removal_id != removal_id);
        recent.push_back(RecentUndoneRemoval {
            owner: owner.to_string(),
            provider: provider.to_string(),
            profile_id: profile_id.to_string(),
            removal_id: removal_id.to_string(),
        });
        while recent.len() > RECENT_REMOVAL_HISTORY_LIMIT {
            recent.pop_front();
        }
    }

    fn evict_undone_for_profile(&self, owner: &str, provider: &str, profile_id: &str) {
        let mut recent = self
            .recent_undone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recent.retain(|entry| {
            !(entry.owner == owner && entry.provider == provider && entry.profile_id == profile_id)
        });
    }

    fn find_undone(&self, owner: &str, removal_id: &str) -> Option<RecentUndoneRemoval> {
        self.recent_undone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|entry| entry.owner == owner && entry.removal_id == removal_id)
            .cloned()
    }

    fn record_finalized(&self, owner: &str, removal_id: &str) {
        let mut recent = self
            .recent_finalized
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if recent
            .iter()
            .any(|entry| entry.owner == owner && entry.removal_id == removal_id)
        {
            return;
        }
        recent.push_back(RecentFinalizedRemoval {
            owner: owner.to_string(),
            removal_id: removal_id.to_string(),
        });
        while recent.len() > RECENT_REMOVAL_HISTORY_LIMIT {
            recent.pop_front();
        }
    }

    fn was_finalized(&self, owner: &str, removal_id: &str) -> bool {
        self.recent_finalized
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|entry| entry.owner == owner && entry.removal_id == removal_id)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingRuntimeCleanup {
    profile: ProviderAccountProfile,
    removal_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fallback_agents: Vec<PendingRemovalAgentFallback>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fallback_aliases: Vec<String>,
}

impl PendingRuntimeCleanup {
    fn from_undo(undo: &UndoableAccountRemoval) -> Self {
        Self {
            profile: project_usage_freshness(undo.stored.public.clone()),
            removal_id: undo.removal_id.clone(),
            fallback_agents: undo.fallback_agents.clone(),
            fallback_aliases: undo.fallback_aliases.clone(),
        }
    }

    fn to_completed(
        &self,
        pending: &LocalAccountRemoval,
        local_cleanup_deferred_for_vault: bool,
    ) -> CompletedLocalAccountRemoval {
        CompletedLocalAccountRemoval {
            owner: pending.owner.clone(),
            provider: pending.provider.clone(),
            profile_id: pending.profile_id.clone(),
            profile: Some(self.profile.clone()),
            removal_id: Some(self.removal_id.clone()),
            fallback_agents: self.fallback_agents.clone(),
            fallback_aliases: self.fallback_aliases.clone(),
            local_cleanup_deferred_for_vault,
        }
    }
}

/// Stored instead of the active registration until local cleanup is complete.
/// No provider value or path from a request is stored or replayed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalAccountRemoval {
    owner: String,
    provider: String,
    profile_id: String,
    folder: Option<(u64, u64)>,
    descriptor: Option<(u64, u64)>,
    #[cfg(any(target_os = "macos", all(test, unix)))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undo: Option<UndoableAccountRemoval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_cleanup: Option<PendingRuntimeCleanup>,
    #[serde(default, skip_serializing_if = "is_false")]
    local_cleanup_done: bool,
}

impl LocalAccountRemoval {
    fn same_marks(&self, other: &Self) -> bool {
        let same_base = self.owner == other.owner
            && self.provider == other.provider
            && self.profile_id == other.profile_id
            && self.folder == other.folder
            && self.descriptor == other.descriptor;
        #[cfg(any(target_os = "macos", all(test, unix)))]
        {
            same_base && self.claude_scope == other.claude_scope
        }
        #[cfg(not(any(target_os = "macos", all(test, unix))))]
        {
            same_base
        }
    }

    fn same_entry(&self, other: &Self) -> bool {
        self.same_marks(other)
            && self.undo.as_ref().map(|u| u.removal_id.as_str())
                == other.undo.as_ref().map(|u| u.removal_id.as_str())
            && self.runtime_cleanup.as_ref().map(|c| c.removal_id.as_str())
                == other
                    .runtime_cleanup
                    .as_ref()
                    .map(|c| c.removal_id.as_str())
    }

    pub(super) fn hash_for_auth_digest<H: Hasher>(&self, hasher: &mut H) {
        self.owner.hash(hasher);
        self.provider.hash(hasher);
        self.profile_id.hash(hasher);
        if let Some(undo) = &self.undo {
            undo.removal_id.hash(hasher);
            undo.finalize_at_ms.hash(hasher);
        }
    }
}

fn changed() -> DaemonError {
    registry_error(
        REMOVE,
        "The account changed. Its replacement was left alone. Check Accounts and try again.",
    )
}

fn generate_removal_id(now_ms: u64) -> String {
    let suffix: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(10)
        .map(char::from)
        .collect();
    format!("acct-rm-{now_ms}-{suffix}")
}

impl RegistryDocument {
    pub(super) fn removing(&self, owner: &str, provider: &str, id: &str) -> bool {
        self.pending_account_removals
            .iter()
            .any(|r| r.owner == owner && r.provider == provider && r.profile_id == id)
    }

    pub(super) fn removing_reference(&self, owner: &str, provider: &str, reference: &str) -> bool {
        let reference = reference.trim();
        self.pending_account_removals.iter().any(|r| {
            r.owner == owner
                && r.provider == provider
                && (r.profile_id == reference
                    || r.undo.as_ref().is_some_and(|undo| {
                        undo.stored.public.label == reference
                            || (reference == "default" && undo.stored.public.is_default)
                    }))
        })
    }

    pub(super) fn reserves_label(
        &self,
        owner: &str,
        provider: &str,
        label: &str,
        excluded_profile_id: &str,
    ) -> bool {
        self.pending_account_removals.iter().any(|r| {
            r.owner == owner
                && r.provider == provider
                && r.profile_id != excluded_profile_id
                && r.undo
                    .as_ref()
                    .is_some_and(|undo| undo.stored.public.label.eq_ignore_ascii_case(label))
        })
    }

    pub(super) fn check_removal(
        &self,
        owner: &str,
        provider: &str,
        id: &str,
    ) -> Result<(), DaemonError> {
        if let Some(entry) = self
            .pending_account_removals
            .iter()
            .find(|r| r.owner == owner && r.provider == provider && r.profile_id == id)
        {
            let message = if entry.undo.is_some() {
                "This account is being removed. Undo the removal or wait for it to finish."
            } else {
                "This account is being removed. Unlock the Vault and try again."
            };
            return Err(registry_error(REMOVE, message));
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
    let Some(entry) = registry.get(&key)? else {
        return Ok(None);
    };
    if entry.id != key
        || !matches!(&entry.source, UserCredentialSourceConfig::Vault {key: slot} if slot == &key)
        || !entry.metadata.as_ref().is_some_and(|m| {
            m.created_by_kind.as_deref() == Some("provider_account_profile")
                && m.created_by_id.as_deref() == Some(id)
                && m.provider.as_deref() == Some(provider)
        })
        || registry.other_handle_using_vault_key(&key, &key)?.is_some()
    {
        return Err(registry_error(
            REMOVE,
            "Another sign-in may use this Vault entry. It was left alone.",
        ));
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
            undo: None,
            runtime_cleanup: None,
            local_cleanup_done: false,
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
        if !pending.same_marks(expected) {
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
        if !current.same_marks(expected) {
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

    /// Stages a local account removal with a durable Undo window. The registration is removed
    /// from active use immediately, while local files, Vault entries, and bound agent fallbacks
    /// stay untouched until the Undo deadline passes.
    pub fn begin_undoable_local_removal(
        &self,
        config: &DaemonConfig,
        expected: &LocalAccountRemoval,
        now_ms: u64,
        before_remove: impl FnOnce() -> Result<
            (Vec<PendingRemovalAgentFallback>, Vec<String>),
            DaemonError,
        >,
    ) -> Result<(ProviderAccountProfile, PendingProviderAccountRemoval), DaemonError> {
        let _slot =
            self.reserve_login(&expected.owner, &expected.provider, &expected.profile_id)?;
        let current = self.prepare_local_removal(
            config,
            &expected.owner,
            &expected.provider,
            &expected.profile_id,
        )?;
        if !current.same_marks(expected) {
            return Err(changed());
        }
        let (fallback_agents, fallback_aliases) = before_remove()?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(
            &document,
            &expected.owner,
            &expected.provider,
            &expected.profile_id,
        )?;
        let mut pending = self.local_removal(config, &document, index)?;
        if !pending.same_marks(expected) {
            return Err(changed());
        }
        let mut next = document.clone();
        let (stored, promoted_default_profile_id) =
            take_registration_with_promotion(&mut next, &pending.owner, &pending.provider, index);
        let removed_public = project_usage_freshness(stored.public.clone());
        let undo = UndoableAccountRemoval {
            removal_id: generate_removal_id(now_ms),
            removed_at_ms: now_ms,
            undo_display_ms: PROVIDER_ACCOUNT_REMOVE_UNDO_DISPLAY_MS,
            finalize_at_ms: now_ms.saturating_add(PROVIDER_ACCOUNT_REMOVE_UNDO_KERNEL_MS),
            stored,
            promoted_default_profile_id,
            fallback_agents,
            fallback_aliases,
        };
        let pending_public = undo.to_public(now_ms);
        pending.undo = Some(undo);
        next.pending_account_removals.push(pending);
        self.persist_locked(&next)?;
        *document = next;
        self.removal_state.evict_undone_for_profile(
            &expected.owner,
            &expected.provider,
            &expected.profile_id,
        );
        self.removal_state.notify.notify_waiters();
        Ok((removed_public, pending_public))
    }

    /// Restores a locally removed account while its Undo window is open. Repeating Undo or
    /// racing two Undo requests for the same `removal_id` is idempotent.
    pub fn undo_local_removal(
        &self,
        owner: &str,
        removal_id: &str,
        now_ms: u64,
    ) -> Result<UndoneLocalAccountRemoval, DaemonError> {
        let removal_id = removal_id.trim();
        if removal_id.is_empty() {
            return Err(registry_error(
                UNDO_REMOVE,
                "A removal id is required to undo an account removal.",
            ));
        }
        let mut document = self.write_document()?;
        if let Some(index) = document.pending_account_removals.iter().position(|entry| {
            entry.owner == owner
                && entry
                    .undo
                    .as_ref()
                    .is_some_and(|undo| undo.removal_id == removal_id)
        }) {
            let finalize_at_ms = document.pending_account_removals[index]
                .undo
                .as_ref()
                .map(|undo| undo.finalize_at_ms)
                .unwrap_or(0);
            if now_ms >= finalize_at_ms {
                return Err(registry_error(
                    UNDO_REMOVE,
                    "That account removal already finished and can no longer be undone.",
                ));
            }
            let entry = &document.pending_account_removals[index];
            if document.profiles.iter().any(|profile| {
                profile.public.owner_user_id == entry.owner
                    && profile.public.provider == entry.provider
                    && profile.public.profile_id == entry.profile_id
            }) {
                return Err(changed());
            }
            let mut next = document.clone();
            let removed_entry = next.pending_account_removals.remove(index);
            let Some(undo) = removed_entry.undo else {
                return Err(registry_error(
                    UNDO_REMOVE,
                    "That account removal already finished and can no longer be undone.",
                ));
            };
            let mut restored = undo.stored;
            if restored.public.is_default {
                let current_default_index = next.profiles.iter().position(|profile| {
                    profile.public.owner_user_id == removed_entry.owner
                        && profile.public.provider == removed_entry.provider
                        && profile.public.is_default
                });
                match current_default_index {
                    None => {}
                    Some(current_idx)
                        if undo.promoted_default_profile_id.as_deref()
                            == Some(next.profiles[current_idx].public.profile_id.as_str()) =>
                    {
                        next.profiles[current_idx].public.is_default = false;
                    }
                    Some(_) => {
                        restored.public.is_default = false;
                    }
                }
            } else {
                let has_default = next.profiles.iter().any(|profile| {
                    profile.public.owner_user_id == removed_entry.owner
                        && profile.public.provider == removed_entry.provider
                        && profile.public.is_default
                });
                if !has_default {
                    restored.public.is_default = true;
                }
            }
            let public = project_usage_freshness(restored.public.clone());
            next.profiles.push(restored);
            self.persist_locked(&next)?;
            *document = next;
            self.removal_state.record_undone(
                &removed_entry.owner,
                &removed_entry.provider,
                &removed_entry.profile_id,
                removal_id,
            );
            self.removal_state.notify.notify_waiters();
            return Ok(UndoneLocalAccountRemoval {
                profile: public,
                already_undone: false,
            });
        }
        if let Some(recent) = self.removal_state.find_undone(owner, removal_id) {
            if !document.removing(&recent.owner, &recent.provider, &recent.profile_id) {
                if let Some(live) = find_stored_profile(
                    &document,
                    &recent.owner,
                    &recent.provider,
                    &recent.profile_id,
                ) {
                    return Ok(UndoneLocalAccountRemoval {
                        profile: project_usage_freshness(live.public.clone()),
                        already_undone: true,
                    });
                }
            }
            return Err(registry_error(
                UNDO_REMOVE,
                "That account removal can no longer be undone.",
            ));
        }
        if self.removal_state.was_finalized(owner, removal_id) {
            return Err(registry_error(
                UNDO_REMOVE,
                "That account removal already finished and can no longer be undone.",
            ));
        }
        Err(registry_error(
            UNDO_REMOVE,
            "No pending account removal matches that id.",
        ))
    }

    pub fn list_pending_removals(
        &self,
        owner: &str,
        provider: Option<&str>,
        now_ms: u64,
    ) -> Result<Vec<PendingProviderAccountRemoval>, DaemonError> {
        let provider = provider.map(normalize_provider).transpose()?;
        let document = self.read_document()?;
        Ok(document
            .pending_account_removals
            .iter()
            .filter(|entry| {
                entry.owner == owner && provider.is_none_or(|wanted| entry.provider == wanted)
            })
            .filter_map(|entry| entry.undo.as_ref())
            .filter(|undo| now_ms < undo.finalize_at_ms)
            .map(|undo| undo.to_public(now_ms))
            .collect())
    }

    pub fn next_pending_removal_deadline_ms(&self) -> Option<u64> {
        let document = self.read_document().ok()?;
        document
            .pending_account_removals
            .iter()
            .filter_map(|entry| entry.undo.as_ref().map(|undo| undo.finalize_at_ms))
            .min()
    }

    pub fn pending_removal_change_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.removal_state.notify.notified()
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
        if pending.descriptor.is_some() {
            if let Some(current) = descriptor_identity(owner, provider, id)? {
                if Some(current) != pending.descriptor {
                    return Err(changed());
                }
                remove_provider_account_credential(config, owner, provider, id)?;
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
        if pending.undo.is_some() || pending.runtime_cleanup.is_some() {
            if let Some(entry) = next
                .pending_account_removals
                .iter_mut()
                .find(|entry| entry.same_entry(pending))
            {
                if entry.runtime_cleanup.is_none() {
                    entry.runtime_cleanup =
                        entry.undo.as_ref().map(PendingRuntimeCleanup::from_undo);
                }
                entry.undo = None;
                entry.local_cleanup_done = true;
            }
        } else {
            next.pending_account_removals
                .retain(|entry| !entry.same_entry(pending));
        }
        next.credential_copy_notices.retain(|notice| {
            !(notice.matches_profile(&pending.owner, &pending.provider, &pending.profile_id))
        });
        self.persist_locked(&next)?;
        *document = next;
        Ok(())
    }

    pub fn acknowledge_runtime_cleanup(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
        removal_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        let mut document = self.write_document()?;
        let mut next = document.clone();
        let mut changed = false;
        let mut idx = 0;
        while idx < next.pending_account_removals.len() {
            let matches = {
                let entry = &next.pending_account_removals[idx];
                entry.owner == owner
                    && entry.provider == provider
                    && entry.profile_id == profile_id
                    && match removal_id {
                        Some(wanted) => entry
                            .runtime_cleanup
                            .as_ref()
                            .is_some_and(|cleanup| cleanup.removal_id == wanted),
                        None => entry.runtime_cleanup.is_some(),
                    }
            };
            if matches {
                next.pending_account_removals[idx].runtime_cleanup = None;
                changed = true;
                if next.pending_account_removals[idx].local_cleanup_done
                    && next.pending_account_removals[idx].undo.is_none()
                {
                    next.pending_account_removals.remove(idx);
                    continue;
                }
            }
            idx += 1;
        }
        if changed {
            self.persist_locked(&next)?;
            *document = next;
        }
        Ok(())
    }

    pub fn finish_due_account_removals_at(
        &self,
        config: &DaemonConfig,
        now_ms: u64,
    ) -> Result<(Vec<CompletedLocalAccountRemoval>, Option<DaemonError>), DaemonError> {
        let mut document = self.write_document()?;
        let mut completed = Vec::new();
        let mut failure = None;
        for pending in document.pending_account_removals.clone() {
            if pending
                .undo
                .as_ref()
                .is_some_and(|undo| now_ms < undo.finalize_at_ms)
            {
                continue;
            }
            if pending.local_cleanup_done {
                if let Some(cleanup) = pending.runtime_cleanup.as_ref() {
                    completed.push(cleanup.to_completed(&pending, false));
                } else {
                    let mut next = document.clone();
                    next.pending_account_removals
                        .retain(|entry| !entry.same_entry(&pending));
                    match self.persist_locked(&next) {
                        Ok(()) => *document = next,
                        Err(error) => {
                            failure.get_or_insert(error);
                        }
                    }
                }
                continue;
            }
            let vault_locked = if pending.descriptor.is_some() {
                match target_vault::target_vault_is_open(config) {
                    Ok(true) => false,
                    Ok(false) => match crate::provider::provider_account_credential_registered(
                        &pending.owner,
                        &pending.provider,
                        &pending.profile_id,
                    ) {
                        Ok(registered) => registered,
                        Err(error) => {
                            failure.get_or_insert(error);
                            continue;
                        }
                    },
                    Err(error) => {
                        failure.get_or_insert(error);
                        continue;
                    }
                }
            } else {
                false
            };
            if vault_locked {
                if let Some(undo) = pending.undo.clone() {
                    let cleanup = PendingRuntimeCleanup::from_undo(&undo);
                    let mut next = document.clone();
                    if let Some(entry) = next
                        .pending_account_removals
                        .iter_mut()
                        .find(|entry| entry.same_entry(&pending))
                    {
                        entry.undo = None;
                        entry.runtime_cleanup = Some(cleanup.clone());
                    }
                    if let Err(error) = self.persist_locked(&next) {
                        failure.get_or_insert(error);
                        continue;
                    }
                    *document = next;
                    self.removal_state
                        .record_finalized(&pending.owner, &undo.removal_id);
                    completed.push(cleanup.to_completed(&pending, true));
                } else if let Some(cleanup) = pending.runtime_cleanup.as_ref() {
                    completed.push(cleanup.to_completed(&pending, true));
                }
                continue;
            }
            match self.finish_local_removal(config, &mut document, &pending) {
                Ok(()) => {
                    if let Some(undo) = pending.undo.as_ref() {
                        self.removal_state
                            .record_finalized(&pending.owner, &undo.removal_id);
                        completed.push(
                            PendingRuntimeCleanup::from_undo(undo).to_completed(&pending, false),
                        );
                    } else if let Some(cleanup) = pending.runtime_cleanup.as_ref() {
                        completed.push(cleanup.to_completed(&pending, false));
                    } else {
                        completed.push(CompletedLocalAccountRemoval {
                            owner: pending.owner,
                            provider: pending.provider,
                            profile_id: pending.profile_id,
                            profile: None,
                            removal_id: None,
                            fallback_agents: Vec::new(),
                            fallback_aliases: Vec::new(),
                            local_cleanup_deferred_for_vault: false,
                        });
                    }
                }
                Err(error) => {
                    // Once the Undo window has passed, keep the removal non-undoable even if
                    // local cleanup hit an error; persist runtime cleanup metadata until
                    // RuntimeState acknowledges it, and never strand unrelated removals.
                    if let Some(undo) = pending.undo.clone() {
                        let cleanup = PendingRuntimeCleanup::from_undo(&undo);
                        let mut next = document.clone();
                        if let Some(entry) = next
                            .pending_account_removals
                            .iter_mut()
                            .find(|entry| entry.same_entry(&pending))
                        {
                            entry.undo = None;
                            entry.runtime_cleanup = Some(cleanup.clone());
                        }
                        match self.persist_locked(&next) {
                            Ok(()) => {
                                *document = next;
                                self.removal_state
                                    .record_finalized(&pending.owner, &undo.removal_id);
                                completed.push(cleanup.to_completed(&pending, false));
                            }
                            Err(save_error) => {
                                failure.get_or_insert(save_error);
                            }
                        }
                    } else if let Some(cleanup) = pending.runtime_cleanup.as_ref() {
                        completed.push(cleanup.to_completed(&pending, false));
                    }
                    failure.get_or_insert(error);
                }
            }
        }
        Ok((completed, failure))
    }

    pub fn finish_pending_account_removals(
        &self,
        config: &DaemonConfig,
    ) -> Result<(), DaemonError> {
        let now_ms = crate::session::unix_epoch_ms();
        let needs_runtime_finalizer = {
            let document = self.read_document()?;
            document.pending_account_removals.iter().any(|entry| {
                entry.runtime_cleanup.is_some()
                    || entry
                        .undo
                        .as_ref()
                        .is_some_and(|undo| now_ms >= undo.finalize_at_ms)
            })
        };
        if needs_runtime_finalizer {
            // Leave due Undo removals and unacknowledged runtime cleanups for the runtime
            // bootstrap finalizer so RuntimeState reconciles agents, alerts, and notices.
            return Ok(());
        }
        let (_, failure) = self.finish_due_account_removals_at(config, now_ms)?;
        failure.map_or(Ok(()), Err)
    }
}
