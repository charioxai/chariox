//! A transfer that carries Vault information starts only when the receiving kernel's Vault is open.
use crate::config::{CredentialVaultBackend, DaemonConfig};
use crate::error::DaemonError;

/// The reason class clients read when the receiving Vault is closed.
pub(crate) const TARGET_VAULT_LOCKED: &str = "target_vault_locked";

pub(crate) fn target_vault_is_open(config: &DaemonConfig) -> Result<bool, DaemonError> {
    let vault = &config.user_config.credential_vault;
    match vault.backend {
        CredentialVaultBackend::CharioxEncrypted => {
            Ok(crate::secret::chariox_encrypted_vault_status(&vault.path)?.unlocked)
        }
        CredentialVaultBackend::ProcessMemory => Ok(true),
    }
}

/// Refuses the whole import while the receiving Vault is closed; nothing has been written yet.
pub(crate) fn require_open_target_vault(config: &DaemonConfig) -> Result<(), DaemonError> {
    if target_vault_is_open(config)? {
        Ok(())
    } else {
        Err(target_vault_locked())
    }
}

pub(crate) fn target_vault_locked() -> DaemonError {
    DaemonError::ManagedContext {
        code: TARGET_VAULT_LOCKED,
        operation: "import managed context",
        message: "the receiving kernel's Vault is locked; unlock it and try again".into(),
        retryable: true,
    }
}

/// Importing named Secret entries writes them into this kernel's own Vault: refuse the whole
/// import, before any entry lands, while that Vault is closed. An Update names nothing; its
/// selection comes from the source's record, so `run_import` makes the same refusal once it has it.
pub(crate) fn require_open_vault_for_secret_entries(
    config: &DaemonConfig,
    entries: Option<&[crate::local::EnvironmentEntryRef]>,
) -> Result<(), DaemonError> {
    let names_a_secret = entries.is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry.kind == crate::local::EnvironmentEntryKind::Secret)
    });
    if names_a_secret && !target_vault_is_open(config)? {
        return Err(secret_import_refused());
    }
    Ok(())
}

pub(crate) fn secret_import_refused() -> DaemonError {
    DaemonError::VaultUnlock {
        code: TARGET_VAULT_LOCKED,
        message: "this kernel's Vault is locked; unlock it and try again".into(),
        retryable: true,
    }
}

/// Whether the receiving kernel's Vault file exists at all (open or closed).
pub(crate) fn target_vault_exists(config: &DaemonConfig) -> Result<bool, DaemonError> {
    let vault = &config.user_config.credential_vault;
    match vault.backend {
        CredentialVaultBackend::CharioxEncrypted => {
            Ok(crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path)).exists())
        }
        CredentialVaultBackend::ProcessMemory => Ok(true),
    }
}

/// Returns true when the durable seed-creation marker records that this exact `context_id`
/// published the target Vault (so a resumed apply after a target restart can reopen it from the
/// sealed seed rather than failing pre-check with `target_vault_locked`).
pub(crate) fn seed_vault_owned_by_context(config: &DaemonConfig, context_id: &str) -> bool {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return false;
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    crate::secret::vault_owned_by_seed(&vault_path, &marker, context_id)
}

/// Returns true when `context_id` still has whole-file rollback deletion permission for its
/// seed-created target Vault (revoked immediately on any independent Vault write or separate
/// import write, while reopen permission survives until completion or rekey/replacement).
#[cfg(test)]
pub(crate) fn seed_vault_deletable_on_rollback(config: &DaemonConfig, context_id: &str) -> bool {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return false;
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    crate::secret::seed_vault_rollback_deletable(&vault_path, &marker, context_id)
}

pub(crate) fn seed_vault_marker_path_for_config(
    config: &DaemonConfig,
) -> Option<std::path::PathBuf> {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return None;
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    Some(seed_vault_marker_path(&vault_path))
}

fn seed_vault_marker_path(vault_path: &std::path::Path) -> std::path::PathBuf {
    let mut os = vault_path.as_os_str().to_os_string();
    os.push(".chariox-seed-import");
    std::path::PathBuf::from(os)
}

/// Row 582: creates the receiving kernel's own Vault from the key the source sealed for it, as a
/// client-created Vault would be (`CreateCredentialVault` with a seed), and leaves it open the way
/// the owner's unlock policy leaves a client-created one; after a restart it opens with the
/// owner's passphrase. A Vault that already exists (not created by this exact `context_id`) is
/// never replaced or deleted: it only has to be open. If a previous uncommitted attempt of this
/// exact `context_id` already published the seed Vault (e.g. before a target restart or lost Cloud
/// completion response), this reopens it using the sealed seed under the Vault write lock so
/// idempotent replay never stalls on an owner unlock.
pub(crate) fn create_target_vault_from_seed(
    config: &DaemonConfig,
    seed: &crate::secret::VaultKeySeed,
    target_kernel_id: &str,
    target_private_key: &str,
    context_id: &str,
) -> Result<(), DaemonError> {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return Ok(());
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    match crate::secret::create_or_reopen_vault_from_key_seed_marked(
        &vault_path,
        &marker,
        context_id,
        seed,
        target_kernel_id,
        target_private_key,
        crate::runtime::state::vault_unlock_request::owner_client_lease(vault),
    )? {
        crate::secret::SeedVaultImportOutcome::CreatedByThisImport
        | crate::secret::SeedVaultImportOutcome::ReusedOwnSeed => Ok(()),
        crate::secret::SeedVaultImportOutcome::PreExisting => require_open_target_vault(config),
    }
}

/// Clears the durable seed-creation ownership marker once Cloud completion and local receipt commit
/// have both succeeded.
pub(crate) fn finish_seed_created_target_vault(config: &DaemonConfig, context_id: &str) {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return;
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    crate::secret::finish_seed_vault_ownership(&marker, context_id);
}

/// Rolls back a seed-created target Vault under the Vault write lock ONLY when the durable
/// ownership marker proves `context_id` owns its publication (never touching an owner-created
/// Vault or another import's Vault).
pub(crate) fn rollback_seed_created_target_vault_for_context(
    config: &DaemonConfig,
    context_id: &str,
) -> Result<(), DaemonError> {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return Ok(());
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    crate::secret::rollback_seed_owned_vault(&vault_path, &marker, context_id).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{EnvironmentEntryKind, EnvironmentEntryRef};

    const PASSPHRASE: &str = "target-vault-test-passphrase";

    fn kernel(label: &str) -> (DaemonConfig, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "target-vault-{label}-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = DaemonConfig::new(label, label, "owner");
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            root.join("vault.json").to_string_lossy().into_owned();
        (config, root)
    }

    fn entry(kind: EnvironmentEntryKind, name: &str) -> EnvironmentEntryRef {
        EnvironmentEntryRef {
            kind,
            name: name.into(),
        }
    }

    #[test]
    fn a_selected_secret_is_refused_while_the_receiving_vault_is_closed_and_allowed_after_unlock() {
        let (config, root) = kernel("env-secret");
        let entries = [
            entry(EnvironmentEntryKind::File, ".env.example"),
            entry(EnvironmentEntryKind::Secret, "API_KEY"),
        ];

        let error = require_open_vault_for_secret_entries(&config, Some(&entries))
            .expect_err("the Vault is not open");
        assert!(
            matches!(
                &error,
                DaemonError::VaultUnlock {
                    code: "target_vault_locked",
                    retryable: true,
                    ..
                }
            ),
            "{error:?}"
        );

        crate::secret::unlock_chariox_encrypted_vault(
            &config.user_config.credential_vault.path,
            PASSPHRASE,
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        require_open_vault_for_secret_entries(&config, Some(&entries))
            .expect("the same request starts once the Vault is open");
        crate::secret::lock_chariox_encrypted_vault(&config.user_config.credential_vault.path)
            .unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_import_without_a_secret_does_not_need_the_vault() {
        let (config, root) = kernel("env-files");
        let entries = [
            entry(EnvironmentEntryKind::File, ".env.example"),
            entry(EnvironmentEntryKind::Mcp, "docs"),
        ];
        require_open_vault_for_secret_entries(&config, Some(&entries)).unwrap();
        require_open_vault_for_secret_entries(&config, None).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn failed_seed_import_never_deletes_owner_created_vault_and_competing_import_cannot_roll_back_other_import(
    ) {
        use crate::secret::CredentialVaultStore;
        let (source_config, source_root) = kernel("seed-src");
        let (target_config, target_root) = kernel("seed-dst");
        let source_vault =
            std::path::PathBuf::from(&source_config.user_config.credential_vault.path);
        let target_vault =
            std::path::PathBuf::from(&target_config.user_config.credential_vault.path);

        crate::secret::create_chariox_encrypted_vault_for_test(&source_vault, PASSPHRASE)
            .expect("source vault");
        crate::secret::unlock_chariox_encrypted_vault(
            &source_vault,
            PASSPHRASE,
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("unlock source vault");
        let source_private = crate::transport::relay_crypto::generate_private_key_base64();
        let target_private = crate::transport::relay_crypto::generate_private_key_base64();
        let target_public =
            crate::transport::relay_crypto::public_key_from_private_key_base64(&target_private)
                .unwrap();
        let seed = crate::secret::export_vault_key_seed(
            &source_vault,
            "source-k",
            &source_private,
            "target-k",
            &target_public,
        )
        .expect("export seed");

        // 1. Owner creates a locked Vault on target first; seed import sees PreExisting and refuses
        // because it is locked, without deleting the owner's Vault file or contents.
        crate::secret::create_chariox_encrypted_vault_for_test(&target_vault, "owner-secret-pass")
            .expect("owner vault");
        crate::secret::unlock_chariox_encrypted_vault(
            &target_vault,
            "owner-secret-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        crate::secret::set_chariox_encrypted_vault_secret_for_test(
            target_vault.clone(),
            "owner-svc",
            "owner-key",
            "owner-value",
        )
        .unwrap();
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();

        create_target_vault_from_seed(
            &target_config,
            &seed,
            "target-k",
            &target_private,
            "ctx-owner-race",
        )
        .expect_err("locked owner-created Vault must refuse rather than overwrite");
        rollback_seed_created_target_vault_for_context(&target_config, "ctx-owner-race")
            .expect("rollback of non-owned Vault is a no-op");
        assert!(
            target_vault.exists(),
            "failed seed import and rollback must never delete an owner-created Vault"
        );
        crate::secret::unlock_chariox_encrypted_vault(
            &target_vault,
            "owner-secret-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("owner Vault still opens with owner passphrase");
        let store = crate::secret::CharioxEncryptedCredentialVaultStore::new(target_vault.clone());
        assert_eq!(
            store
                .find_secret("owner-svc", "owner-key")
                .unwrap()
                .as_deref(),
            Some("owner-value")
        );
        crate::secret::lock_chariox_encrypted_vault(&target_vault).unwrap();
        std::fs::remove_file(&target_vault).unwrap();

        // 2. Import ctx-1 creates the Vault from seed; competing ctx-2 cannot roll back ctx-1's
        // Vault, whereas ctx-1's own rollback removes it cleanly.
        create_target_vault_from_seed(&target_config, &seed, "target-k", &target_private, "ctx-1")
            .expect("ctx-1 creates Vault from seed");
        assert!(target_vault.exists());
        rollback_seed_created_target_vault_for_context(&target_config, "ctx-2")
            .expect("competing ctx-2 rollback must not delete ctx-1 Vault");
        assert!(target_vault.exists(), "ctx-1's Vault remains intact");
        rollback_seed_created_target_vault_for_context(&target_config, "ctx-1")
            .expect("ctx-1 rollback deletes its own seed-created Vault");
        assert!(
            !target_vault.exists(),
            "ctx-1 rollback removed its seed-created Vault"
        );

        crate::secret::lock_chariox_encrypted_vault(&source_vault).ok();
        let _ = std::fs::remove_dir_all(source_root);
        let _ = std::fs::remove_dir_all(target_root);
    }
}
