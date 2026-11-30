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

fn seed_vault_marker_path(vault_path: &std::path::Path) -> std::path::PathBuf {
    let mut os = vault_path.as_os_str().to_os_string();
    os.push(".chariox-seed-import");
    std::path::PathBuf::from(os)
}

/// Row 582: creates the receiving kernel's own Vault from the key the source sealed for it, as a
/// client-created Vault would be (`CreateCredentialVault` with a seed), and leaves it open the way
/// the owner's unlock policy leaves a client-created one; after a restart it opens with the
/// owner's passphrase. A Vault that already exists is never replaced: it only has to be open.
/// Returns `Ok(true)` only when this call created a brand-new Vault file (so rollback removes it
/// without touching any pre-existing Vault).
pub(crate) fn create_target_vault_from_seed(
    config: &DaemonConfig,
    seed: &crate::secret::VaultKeySeed,
    target_kernel_id: &str,
    target_private_key: &str,
    context_id: &str,
) -> Result<bool, DaemonError> {
    if target_vault_exists(config)? {
        require_open_target_vault(config)?;
        return Ok(false);
    }
    let vault = &config.user_config.credential_vault;
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).map_err(|error| DaemonError::ManagedContext {
            code: "managed_context_vault_seed_marker_failed",
            operation: "import managed context",
            message: format!("prepare target Vault directory: {error}"),
            retryable: true,
        })?;
    }
    std::fs::write(&marker, context_id.as_bytes()).map_err(|error| DaemonError::ManagedContext {
        code: "managed_context_vault_seed_marker_failed",
        operation: "import managed context",
        message: format!("record target Vault seed marker: {error}"),
        retryable: true,
    })?;
    if let Err(error) = crate::secret::create_vault_from_key_seed(
        &vault_path,
        seed,
        target_kernel_id,
        target_private_key,
        crate::runtime::state::vault_unlock_request::owner_client_lease(vault),
    ) {
        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
        let _ = std::fs::remove_file(&vault_path);
        let _ = std::fs::remove_file(&marker);
        return Err(error);
    }
    Ok(true)
}

/// Clears the transient seed-creation marker once the full import has committed.
pub(crate) fn finish_seed_created_target_vault(config: &DaemonConfig, context_id: &str) {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return;
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    let marker = seed_vault_marker_path(&vault_path);
    if std::fs::read_to_string(&marker).ok().as_deref() == Some(context_id) {
        let _ = std::fs::remove_file(&marker);
    }
}

/// Rolls back a target Vault created from a package seed during a failed import.
pub(crate) fn rollback_created_target_vault(config: &DaemonConfig) -> Result<(), DaemonError> {
    let vault = &config.user_config.credential_vault;
    if vault.backend != CredentialVaultBackend::CharioxEncrypted {
        return Ok(());
    }
    let vault_path = crate::secret::normalize_vault_path(std::path::PathBuf::from(&vault.path));
    crate::secret::lock_chariox_encrypted_vault(&vault_path)?;
    crate::secret::clear_vault_secret_process_cache()?;
    if vault_path.exists() {
        std::fs::remove_file(&vault_path).map_err(|error| DaemonError::ManagedContext {
            code: "managed_context_vault_rollback_failed",
            operation: "rollback managed context",
            message: format!("remove seed-created target Vault: {error}"),
            retryable: true,
        })?;
    }
    let marker = seed_vault_marker_path(&vault_path);
    if marker.exists() {
        let _ = std::fs::remove_file(&marker);
    }
    Ok(())
}

/// Crash-recovery rollback: removes the target Vault only if the marker proves this exact context
/// import created it (never touching a pre-existing owner Vault).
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
    if std::fs::read_to_string(&marker).ok().as_deref() == Some(context_id) {
        rollback_created_target_vault(config)?;
    }
    Ok(())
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
}
