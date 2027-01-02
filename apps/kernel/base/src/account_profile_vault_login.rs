//! MP-08 / MP-09 / MP-10 / MP-11: a Vault-backed login moves in a managed-context
//! transfer. The source seals it for the target's relay key; the target verifies it,
//! writes it into its own Vault under the same deterministic handle and publishes the
//! profile authenticated only afterwards.
use super::*;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::DaemonConfig;
use crate::provider_vault_login::{self, VaultLoginBinding, VaultLoginMaterialization};

/// Who seals for whom: the source kernel's key, the target's public key and the transfer's identity.
pub struct VaultLoginSeal<'a> {
    pub source_private_key: &'a str,
    pub target_public_key: &'a str,
    pub context_id: &'a str,
    pub source_kernel_id: &'a str,
    pub target_kernel_id: &'a str,
}

/// What the target checks a seal against: its own expected binding and the source key it pinned.
pub struct VaultLoginOpen<'a> {
    pub target_private_key: &'a str,
    pub source_key_thumbprint: &'a str,
    pub source_kernel_id: &'a str,
    pub target_kernel_id: &'a str,
}

/// How long an undo waits for an import that is writing the same profile's login.
const SLOT_ROLLBACK_WAIT: Duration = Duration::from_secs(5);

/// The profiles whose Vault login an import or its undo is writing. The Vault handle of a
/// login is the same for every context, so only one writer may hold a profile at a time.
#[derive(Clone, Default)]
pub struct VaultLoginSlots(Arc<Mutex<BTreeSet<(String, String, String)>>>);

pub(super) struct VaultLoginSlot<'a> {
    slots: &'a VaultLoginSlots,
    key: (String, String, String),
}

impl VaultLoginSlots {
    /// Takes the profile's slot, waiting at most `wait`; `None` while another writer holds it.
    fn reserve(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        wait: Duration,
    ) -> Option<VaultLoginSlot<'_>> {
        let key = (
            owner_user_id.to_string(),
            provider.to_string(),
            profile_id.to_string(),
        );
        let deadline = Instant::now() + wait;
        loop {
            let taken = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key.clone());
            if taken {
                return Some(VaultLoginSlot { slots: self, key });
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for VaultLoginSlot<'_> {
    fn drop(&mut self) {
        self.slots
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

fn remove_managed_profile_roots(locator: &ProviderAccountLocator, managed_root: &Path) {
    for root in locator.roots() {
        let _ = fs::remove_dir_all(root);
    }
    let _ = fs::remove_dir_all(managed_root);
}

impl ProviderAccountProfileRegistry {
    pub(super) fn reserve_login(
        &self,
        owner: &str,
        provider: &str,
        id: &str,
    ) -> Result<VaultLoginSlot<'_>, DaemonError> {
        self.vault_login_slots
            .reserve(owner, provider, id, Duration::ZERO)
            .ok_or_else(|| {
                registry_error(
                    "change provider login",
                    "This account is changing. Try again.",
                )
            })
    }

    /// Verification and unlocking can outlive a removal. Recheck the stable ID after
    /// taking the same per-account reservation as removal, before writing the login.
    pub fn with_registered_login<T>(
        &self,
        owner: &str,
        provider: &str,
        id: &str,
        store: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let provider = normalize_provider(provider)?;
        let _slot = self.reserve_login(owner, provider, id)?;
        if self.get(owner, provider, id)?.profile_id != id {
            return Err(missing_account_profile(provider, id));
        }
        store()
    }

    pub(super) fn managed_profile_root(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id)
    }

    /// Whether the profile's login is a Vault credential, which only the Vault can carry.
    /// Linked profiles inherit their credential from their linked source profile.
    pub fn login_is_vault_credential(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let profile = self.get(owner_user_id, provider, profile_id)?;
        let source = self.credential_source_profile_id(
            owner_user_id,
            &profile.provider,
            &profile.profile_id,
        )?;
        crate::provider::provider_account_credential_uses_vault(
            owner_user_id,
            &profile.provider,
            &source,
        )
    }

    pub fn export_vault_login(
        &self,
        config: &DaemonConfig,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        seal: &VaultLoginSeal<'_>,
    ) -> Result<VaultLoginMaterialization, DaemonError> {
        let profile = self.get(owner_user_id, provider, profile_id)?;
        let source = self.credential_source_profile_id(
            owner_user_id,
            &profile.provider,
            &profile.profile_id,
        )?;
        if profile.auth_state != ProviderAccountAuthState::Authenticated
            || !crate::provider::provider_account_credential_uses_vault(
                owner_user_id,
                &profile.provider,
                &source,
            )?
        {
            return Err(registry_error(
                "export account Vault login",
                "the selected account is not signed in with a Vault credential",
            ));
        }
        let selected = crate::provider::resolve_provider_account_credentials(
            config,
            owner_user_id,
            &profile.provider,
            &source,
        )?;
        let secret = selected
            .iter()
            .next()
            .map(|(_, value)| zeroize::Zeroizing::new(value.to_string()))
            .ok_or_else(|| {
                registry_error(
                    "export account Vault login",
                    "the selected account has no Vault credential",
                )
            })?;
        let token_issued_at_ms = crate::provider::provider_account_credential_issued_at_ms(
            owner_user_id,
            &profile.provider,
            &source,
        )?;
        provider_vault_login::seal_with_issued_at(
            seal.source_private_key,
            seal.target_public_key,
            &VaultLoginBinding {
                context_id: seal.context_id.to_string(),
                source_kernel_id: seal.source_kernel_id.to_string(),
                target_kernel_id: seal.target_kernel_id.to_string(),
                provider: profile.provider.clone(),
                profile_id: profile.profile_id.clone(),
            },
            ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: profile.owner_user_id,
                provider: profile.provider,
                profile_id: profile.profile_id,
                label: profile.label,
                origin: profile.origin,
                is_default: profile.is_default,
            },
            &secret,
            token_issued_at_ms,
        )
    }

    pub fn install_vault_login_replica(
        &self,
        config: &DaemonConfig,
        owner_user_id: &str,
        context_id: &str,
        package_sha256: &str,
        open: &VaultLoginOpen<'_>,
        login: &VaultLoginMaterialization,
    ) -> Result<ManagedContextProviderAccountReceipt, DaemonError> {
        let operation = "install account Vault login";
        if login.profile.owner_user_id != owner_user_id {
            return Err(registry_error(
                operation,
                "the Vault login owner does not match the transfer owner",
            ));
        }
        let provider = normalize_provider(&login.profile.provider)?;
        let profile_id = validate_profile_id(&login.profile.profile_id)?;
        let provider_account_id = identity::imported_claude_account_id(provider, &login.profile)?;
        let materialization_sha256 = provider_vault_login::materialization_sha256(login)?;
        let receipt = ManagedContextProviderAccountReceipt {
            context_id: context_id.to_string(),
            package_sha256: package_sha256.to_string(),
            materialization_sha256: materialization_sha256.clone(),
            provider: provider.to_string(),
            profile_id: profile_id.to_string(),
        };
        let intent = ManagedContextReplicaIntent {
            context_id,
            package_sha256,
            materialization_sha256: &materialization_sha256,
        };
        let existing = |document: &RegistryDocument| {
            find_stored_profile(document, owner_user_id, provider, profile_id).map(|stored| {
                stored
                    .managed_context_replica
                    .as_ref()
                    .is_some_and(|binding| binding.vault_login && binding.matches(intent))
            })
        };
        // `Some(receipt)` when this same import already installed the login.
        let check_slot_free = || {
            let document = self.read_document()?;
            document.check_removal(owner_user_id, provider, profile_id)?;
            match existing(&document) {
                Some(true) => Ok(Some(receipt.clone())),
                Some(false) => Err(registry_error(
                    operation,
                    "refusing to replace an existing provider account profile",
                )),
                None => Ok(None),
            }
        };
        if let Some(receipt) = check_slot_free()? {
            return Ok(receipt);
        }
        let secret = provider_vault_login::open(
            open.target_private_key,
            open.source_key_thumbprint,
            &VaultLoginBinding {
                context_id: context_id.to_string(),
                source_kernel_id: open.source_kernel_id.to_string(),
                target_kernel_id: open.target_kernel_id.to_string(),
                provider: provider.to_string(),
                profile_id: profile_id.to_string(),
            },
            login,
        )?;
        // Run the provider check in a private scratch directory so a failed check (or a
        // concurrent import that loses the slot) leaves neither a profile folder nor check
        // session files on the target machine.
        {
            let check_root = tempfile::Builder::new()
                .prefix("chariox-vault-login-check-")
                .tempdir()
                .map_err(registry_io(operation))?;
            let check_locator = ProviderAccountLocator::managed(provider, check_root.path())?;
            create_private_roots(&check_locator)?;
            crate::provider::verify_account_login(provider, &check_locator.environment(), &secret)?;
        }
        // The slot is taken only after the provider check, which can take long, and is never
        // waited for: a second import of the same profile is told to retry.
        let Some(_slot) =
            self.vault_login_slots
                .reserve(owner_user_id, provider, profile_id, Duration::ZERO)
        else {
            return Err(registry_error(
                operation,
                "another import of this provider account is in progress; try again",
            ));
        };
        if let Some(receipt) = check_slot_free()? {
            return Ok(receipt);
        }
        let managed_root = self.managed_profile_root(owner_user_id, provider, profile_id);
        let locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        create_private_roots(&locator)?;
        // A login that fails the official check is never written. An orphan value left by a
        // crash after this point has no registered profile, so nothing can select it, and a
        // retry replaces it.
        if let Err(error) = crate::provider::store_provider_account_credential_with_issued_at(
            config,
            owner_user_id,
            provider,
            profile_id,
            &secret,
            true,
            login.token_issued_at_ms,
        ) {
            if self
                .read_document()
                .is_ok_and(|document| existing(&document).is_none())
            {
                remove_managed_profile_roots(&locator, &managed_root);
            }
            return Err(error);
        }
        let published = (|| {
            let mut document = self.write_document()?;
            if existing(&document).is_some() {
                return Err(registry_error(
                    operation,
                    "refusing to replace an existing provider account profile",
                ));
            }
            let mut next = document.clone();
            // The home's default login becomes the machine's default, as a file login does;
            // otherwise the machine's own signed-out default stays the one its agents use.
            let previous_default_profile_id = login
                .profile
                .is_default
                .then(|| {
                    next.profiles.iter_mut().find(|stored| {
                        stored.public.owner_user_id == owner_user_id
                            && stored.public.provider == provider
                            && stored.public.is_default
                    })
                })
                .flatten()
                .map(|previous| {
                    previous.public.is_default = false;
                    previous.public.profile_id.clone()
                });
            let mut public = new_public_profile(
                owner_user_id,
                provider,
                profile_id,
                &login.profile.label,
                ProviderAccountProfileOrigin::CharioxCreated,
                login.profile.is_default,
            );
            public.auth_state = ProviderAccountAuthState::Authenticated;
            public.last_validated_at_ms = Some(crate::session::unix_epoch_ms());
            next.profiles.push(StoredProviderAccountProfile {
                public,
                locator: locator.clone(),
                provider_account_id,
                antigravity_account_id: None,
                label_source: Some(ProviderAccountLabelSource::Explicit),
                materialized_replica: false,
                pending_native_validation: false,
                legacy_unpinned_replica: false,
                replica_previous_default_profile_id: None,
                replica_root_identity: None,
                managed_context_replica: Some(ManagedContextReplicaBinding {
                    context_id: context_id.to_string(),
                    package_sha256: package_sha256.to_string(),
                    materialization_sha256: materialization_sha256.clone(),
                    replaced_profile: None,
                    previous_default_profile_id,
                    vault_login: true,
                }),
                transferred_from: None,
                local_credential_source: None,
                signed_in_once: Some(true),
                lineage_id: None,
                label_stamp: None,
                claude_mode_stamp: None,
            });
            next.remember_claude_merges();
            self.persist_locked(&next)?;
            *document = next;
            Ok(())
        })();
        if let Err(error) = published {
            // The value written above is this attempt's own only while no profile holds the
            // slot; a profile that appeared meanwhile owns the value now.
            if self
                .read_document()
                .is_ok_and(|document| existing(&document).is_none())
            {
                let _ = crate::provider::remove_provider_account_credential(
                    config,
                    owner_user_id,
                    provider,
                    profile_id,
                );
                remove_managed_profile_roots(&locator, &managed_root);
            }
            return Err(error);
        }
        Ok(receipt)
    }

    /// Undoes one account a managed-context import installed: a Vault login also loses its
    /// credential record and Vault value, a file login goes through the file rollback.
    pub fn rollback_managed_context_account(
        &self,
        config: &DaemonConfig,
        owner_user_id: &str,
        receipt: &ManagedContextProviderAccountReceipt,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(&receipt.provider)?;
        let profile_id = validate_profile_id(&receipt.profile_id)?;
        let Some(_slot) =
            self.vault_login_slots
                .reserve(owner_user_id, provider, profile_id, SLOT_ROLLBACK_WAIT)
        else {
            return Err(registry_error(
                "roll back account Vault login",
                "another import of this provider account is in progress; try again",
            ));
        };
        let mut document = self.write_document()?;
        let Some(index) = document.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.public.profile_id == profile_id
        }) else {
            drop(document);
            return self.rollback_managed_context_replica(owner_user_id, receipt);
        };
        let Some(binding) = document.profiles[index]
            .managed_context_replica
            .clone()
            .filter(|binding| binding.vault_login)
        else {
            drop(document);
            return self.rollback_managed_context_replica(owner_user_id, receipt);
        };
        if binding.context_id != receipt.context_id
            || binding.package_sha256 != receipt.package_sha256
            || binding.materialization_sha256 != receipt.materialization_sha256
        {
            return Err(registry_error(
                "roll back account Vault login",
                "provider account belongs to another managed context",
            ));
        }
        // Reverse of the import: the login goes first. A locked Vault fails here with the
        // profile still registered, so a retry finds the work and removes the login once the
        // Vault opens.
        crate::provider::remove_provider_account_credential(
            config,
            owner_user_id,
            provider,
            profile_id,
        )?;
        let mut next = document.clone();
        let removed = next.profiles.remove(index);
        if let Some(previous) = binding
            .previous_default_profile_id
            .as_deref()
            .and_then(|id| {
                next.profiles.iter_mut().find(|stored| {
                    stored.public.owner_user_id == owner_user_id
                        && stored.public.provider == provider
                        && stored.public.profile_id == id
                })
            })
        {
            previous.public.is_default = true;
        }
        self.persist_locked(&next)?;
        *document = next;
        drop(document);
        let managed_root = self.managed_profile_root(owner_user_id, provider, profile_id);
        remove_managed_profile_roots(&removed.locator, &managed_root);
        Ok(())
    }
}
