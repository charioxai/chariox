// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Machine-sealed "unlock at kernel start" for always-on kernels (phone, servers).
//!
//! When the owner explicitly approves unlock-at-start from a client, this module seals
//! the Vault's derived 32-byte key (never the passphrase) to this kernel's own relay
//! identity key, bound by AAD to the kernel id, public key thumbprint, normalized Vault
//! path, and current Vault KDF configuration.
//!
//! On a cold kernel start, `restore_vault_unlock_at_start` unseals the key, verifies all
//! bindings plus payload decryption, and installs a `KernelShutdown` unlock lease. Any
//! mismatch, corruption, or tampering fails closed (the Vault stays locked). Manual Lock
//! and passphrase rotation remove the sealed file so revoked permissions never survive a
//! restart.
use super::*;

const UNLOCK_AT_START_SCHEMA_VERSION: u32 = 1;
const UNLOCK_AT_START_PURPOSE: &[u8] = b"vault-unlock-at-start-v1";
const MAX_UNLOCK_AT_START_ENVELOPE_BYTES: u64 = 64 * 1024;
pub const UNLOCK_AT_START_SUFFIX: &str = ".unlock-at-start.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnlockAtStartEnvelope {
    schema_version: u32,
    kernel_id: String,
    key_thumbprint: String,
    vault_path: String,
    kdf: VaultKdfConfig,
    sealed_key: chariox_relay::protocol::EncryptedRelayPayload,
}

impl std::fmt::Debug for UnlockAtStartEnvelope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UnlockAtStartEnvelope")
            .field("schema_version", &self.schema_version)
            .field("kernel_id", &self.kernel_id)
            .field("key_thumbprint", &self.key_thumbprint)
            .field("vault_path", &self.vault_path)
            .field("sealed_key", &"[redacted sealed key]")
            .finish()
    }
}

fn unlock_at_start_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub fn unlock_at_start_envelope_path(vault_path: &Path) -> PathBuf {
    let file_name = vault_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("vault.json");
    vault_path.with_file_name(format!("{file_name}{UNLOCK_AT_START_SUFFIX}"))
}

fn unlock_at_start_aad(
    schema_version: u32,
    kernel_id: &str,
    key_thumbprint: &str,
    vault_path: &str,
    kdf: &VaultKdfConfig,
) -> Result<Vec<u8>, DaemonError> {
    let kdf = serde_json::to_vec(kdf)
        .map_err(|error| secret_error(format!("failed to encode Vault KDF: {error}")))?;
    Ok([
        b"chariox-vault-unlock-at-start-v1".as_slice(),
        &schema_version.to_be_bytes(),
        kernel_id.as_bytes(),
        key_thumbprint.as_bytes(),
        vault_path.as_bytes(),
        &kdf,
    ]
    .join(&0))
}

fn validate_kernel_binding(kernel_id: &str) -> Result<(), DaemonError> {
    if kernel_id.is_empty() || kernel_id.len() > 4096 || kernel_id.chars().any(char::is_control) {
        return Err(secret_error(
            "kernel id for Vault unlock-at-start is invalid".to_string(),
        ));
    }
    Ok(())
}

/// Whether a regular unlock-at-start envelope file currently exists beside the Vault at `path`.
pub fn vault_unlock_at_start_enabled(path: impl AsRef<Path>) -> bool {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let envelope_path = unlock_at_start_envelope_path(&path);
    fs::symlink_metadata(&envelope_path)
        .map(|metadata| !metadata.file_type().is_symlink() && metadata.is_file())
        .unwrap_or(false)
}

/// Seals the currently unlocked Vault key at `path` to this kernel's own identity key so a
/// subsequent cold kernel start unlocks the Vault automatically. Never stores the passphrase.
pub fn seal_vault_unlock_at_start(
    path: impl AsRef<Path>,
    kernel_id: &str,
    kernel_private_key: &str,
) -> Result<(), DaemonError> {
    validate_kernel_binding(kernel_id)?;
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let _read = vault_read_lock()?;
    let _op = unlock_at_start_lock()
        .lock()
        .map_err(|error| secret_error(format!("Vault unlock-at-start lock poisoned: {error}")))?;

    let key = unlocked_vault_key(&path)?;
    let file = read_vault_file(&path)?;
    validate_vault_file(&file)?;
    decrypt_vault_payload(&file, key.as_ref())?;

    let kernel_public_key = relay_crypto::public_key_from_private_key_base64(kernel_private_key)?;
    let key_thumbprint = public_key_thumbprint(&kernel_public_key);
    let vault_path_str = path.to_string_lossy().into_owned();
    let aad = unlock_at_start_aad(
        UNLOCK_AT_START_SCHEMA_VERSION,
        kernel_id,
        &key_thumbprint,
        &vault_path_str,
        &file.kdf,
    )?;
    let sealed_key = relay_crypto::encrypt_payload_for_peer_bound(
        kernel_private_key,
        &kernel_public_key,
        UNLOCK_AT_START_PURPOSE,
        &aad,
        key.as_ref(),
    )?;
    let envelope = UnlockAtStartEnvelope {
        schema_version: UNLOCK_AT_START_SCHEMA_VERSION,
        kernel_id: kernel_id.to_string(),
        key_thumbprint,
        vault_path: vault_path_str,
        kdf: file.kdf,
        sealed_key,
    };
    let serialized = serde_json::to_vec_pretty(&envelope).map_err(|error| {
        secret_error(format!(
            "failed to serialize Vault unlock-at-start envelope: {error}"
        ))
    })?;
    if serialized.len() as u64 > MAX_UNLOCK_AT_START_ENVELOPE_BYTES {
        return Err(secret_error(
            "Vault unlock-at-start envelope exceeds its size limit".to_string(),
        ));
    }

    let envelope_path = unlock_at_start_envelope_path(&path);
    match fs::symlink_metadata(&envelope_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(secret_error(
                "Vault unlock-at-start target must be a regular file".to_string(),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(secret_error(format!(
                "failed to inspect Vault unlock-at-start path: {error}"
            )));
        }
    }

    let tmp_path = vault_temp_path(&path);
    let write_result = (|| -> Result<(), DaemonError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut tmp_file = options.open(&tmp_path).map_err(|error| {
            secret_error(format!(
                "failed to create Vault unlock-at-start temp file: {error}"
            ))
        })?;
        set_vault_file_permissions(&tmp_file)?;
        tmp_file.write_all(&serialized).map_err(|error| {
            secret_error(format!(
                "failed to write Vault unlock-at-start temp file: {error}"
            ))
        })?;
        tmp_file.sync_all().map_err(|error| {
            secret_error(format!(
                "failed to sync Vault unlock-at-start temp file: {error}"
            ))
        })?;
        drop(tmp_file);
        fs::rename(&tmp_path, &envelope_path).map_err(|error| {
            secret_error(format!(
                "failed to install Vault unlock-at-start envelope: {error}"
            ))
        })?;
        sync_vault_parent_dir(&envelope_path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result?;

    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlock-at-start sealed",
        serde_json::json!({
            "path": path.display().to_string(),
            "kernel_id": kernel_id,
        }),
    );
    Ok(())
}

/// Removes the machine-sealed unlock-at-start envelope beside `path`, if present.
/// Returns `Ok(true)` if an envelope was removed, `Ok(false)` if none existed.
pub fn clear_vault_unlock_at_start(path: impl AsRef<Path>) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let _op = unlock_at_start_lock()
        .lock()
        .map_err(|error| secret_error(format!("Vault unlock-at-start lock poisoned: {error}")))?;
    let envelope_path = unlock_at_start_envelope_path(&path);
    let metadata = match fs::symlink_metadata(&envelope_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(secret_error(format!(
                "failed to inspect Vault unlock-at-start envelope: {error}"
            )));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(secret_error(
            "Vault unlock-at-start target must be a regular file".to_string(),
        ));
    }
    fs::remove_file(&envelope_path).map_err(|error| {
        secret_error(format!(
            "failed to remove Vault unlock-at-start envelope: {error}"
        ))
    })?;
    sync_vault_parent_dir(&envelope_path)?;
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlock-at-start cleared",
        serde_json::json!({
            "path": path.display().to_string(),
        }),
    );
    Ok(true)
}

/// Unseals `<vault_path>.unlock-at-start.json` on cold kernel start and installs a
/// `KernelShutdown` unlock lease if all cryptographic and file bindings verify.
///
/// Returns `Ok(false)` if the Vault is already unlocked (e.g. hot-reload handover or
/// transferred Vault) or no unlock-at-start envelope exists. Returns `Err` on any
/// mismatch, corruption, or tampering so the caller fails closed (Vault stays locked).
pub fn restore_vault_unlock_at_start(
    path: impl AsRef<Path>,
    kernel_id: &str,
    kernel_private_key: &str,
) -> Result<bool, DaemonError> {
    validate_kernel_binding(kernel_id)?;
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    if chariox_encrypted_vault_status(&path)?.unlocked {
        return Ok(false);
    }
    let _read = vault_read_lock()?;
    let _op = unlock_at_start_lock()
        .lock()
        .map_err(|error| secret_error(format!("Vault unlock-at-start lock poisoned: {error}")))?;
    let envelope_path = unlock_at_start_envelope_path(&path);
    match fs::symlink_metadata(&envelope_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(secret_error(
                "Vault unlock-at-start envelope must be a regular file".to_string(),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(secret_error(format!(
                "failed to inspect Vault unlock-at-start envelope: {error}"
            )));
        }
    }

    let envelope_bytes =
        read_bounded_regular_file(&envelope_path, MAX_UNLOCK_AT_START_ENVELOPE_BYTES)?;
    let envelope =
        serde_json::from_slice::<UnlockAtStartEnvelope>(&envelope_bytes).map_err(|error| {
            secret_error(format!(
                "failed to parse Vault unlock-at-start envelope: {error}"
            ))
        })?;
    if envelope.schema_version != UNLOCK_AT_START_SCHEMA_VERSION {
        return Err(secret_error(format!(
            "unsupported Vault unlock-at-start schema version {}",
            envelope.schema_version
        )));
    }
    let kernel_public_key = relay_crypto::public_key_from_private_key_base64(kernel_private_key)?;
    let key_thumbprint = public_key_thumbprint(&kernel_public_key);
    let vault_path_str = path.to_string_lossy().into_owned();
    if envelope.kernel_id != kernel_id
        || envelope.key_thumbprint != key_thumbprint
        || envelope.vault_path != vault_path_str
        || public_key_thumbprint(&envelope.sealed_key.sender_public_key) != key_thumbprint
    {
        return Err(secret_error(
            "Vault unlock-at-start envelope is not bound to this kernel and Vault path".to_string(),
        ));
    }

    if !path.exists() {
        return Err(secret_error(
            "Vault file is missing for unlock-at-start envelope".to_string(),
        ));
    }
    let file = read_vault_file(&path)?;
    validate_vault_file(&file)?;
    if file.kdf != envelope.kdf {
        return Err(secret_error(
            "Vault unlock-at-start envelope no longer matches the Vault KDF".to_string(),
        ));
    }

    let aad = unlock_at_start_aad(
        envelope.schema_version,
        &envelope.kernel_id,
        &envelope.key_thumbprint,
        &envelope.vault_path,
        &envelope.kdf,
    )?;
    let decrypted = relay_crypto::decrypt_payload_for_private_key_bound(
        kernel_private_key,
        &envelope.sealed_key,
        UNLOCK_AT_START_PURPOSE,
        &aad,
    )?;
    if decrypted.plaintext.len() != KEY_LEN {
        return Err(secret_error(
            "unsealed Vault unlock-at-start key has invalid length".to_string(),
        ));
    }
    let mut key = Zeroizing::new([0_u8; KEY_LEN]);
    key.copy_from_slice(decrypted.plaintext.as_slice());

    decrypt_vault_payload(&file, key.as_ref())?;
    install_direct_unlocked_vault(path.clone(), key, None, false)?;
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlocked automatically at kernel start",
        serde_json::json!({
            "path": path.display().to_string(),
            "kernel_id": kernel_id,
        }),
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault_dir(name: &str) -> crate::test_support::TestTempDir {
        crate::test_support::TestTempDir::new(&format!("vault-unlock-at-start-{name}"))
    }

    #[test]
    fn row1054_seal_and_cold_restore_unlocks_vault_without_storing_passphrase() {
        let dir = test_vault_dir("seal-restore");
        let vault_path = dir.path().join("vault.json");
        let kernel_id = "kernel-phone-1";
        let private_key = relay_crypto::generate_private_key_base64();
        let passphrase = "phone-master-passphrase-1054";

        unlock_chariox_encrypted_vault(&vault_path, passphrase, VaultUnlockLease::KernelShutdown)
            .expect("create and unlock vault");
        CharioxEncryptedCredentialVaultStore::new(&vault_path)
            .set_secret("svc", "api_key", "super-secret-value")
            .expect("store secret");

        assert!(!vault_unlock_at_start_enabled(&vault_path));
        seal_vault_unlock_at_start(&vault_path, kernel_id, &private_key)
            .expect("seal unlock-at-start");
        assert!(vault_unlock_at_start_enabled(&vault_path));

        let envelope_path = unlock_at_start_envelope_path(&vault_path);
        let raw_envelope = fs::read_to_string(&envelope_path).expect("read sealed envelope");
        assert!(
            !raw_envelope.contains(passphrase),
            "sealed envelope must never contain the Vault passphrase"
        );
        assert!(
            !raw_envelope.contains("super-secret-value"),
            "sealed envelope must never contain Vault secret values"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&envelope_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "sealed envelope must be owner-only 0600");
        }
        assert!(
            is_vault_companion(
                "vault.json",
                envelope_path.file_name().unwrap().to_str().unwrap()
            ),
            "state confinement must recognize unlock-at-start envelope as a Vault companion"
        );
        let guard = crate::machine_files::StateGuard::new(Some(vault_path.to_str().unwrap()));
        assert!(
            guard.check(&envelope_path).is_err(),
            "Files StateGuard must refuse listing/reading/writing the unlock-at-start envelope"
        );

        // Simulate cold kernel restart: drop in-memory unlock table without revoking disk file.
        clear_chariox_encrypted_vault_unlock(&vault_path).unwrap();
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );

        let restored = restore_vault_unlock_at_start(&vault_path, kernel_id, &private_key)
            .expect("cold restore succeeds");
        assert!(restored);
        let status = chariox_encrypted_vault_status(&vault_path).unwrap();
        assert!(status.unlocked);
        assert_eq!(status.expires_at_ms, None);
        assert!(!status.single_use);

        let value = CharioxEncryptedCredentialVaultStore::new(&vault_path)
            .get_secret("svc", "api_key")
            .expect("read secret after cold restore");
        assert_eq!(value, "super-secret-value");
    }

    #[test]
    fn row1054_wrong_kernel_wrong_key_moved_path_tamper_and_rotated_kdf_all_fail_closed() {
        let dir = test_vault_dir("tamper-boundaries");
        let vault_path = dir.path().join("vault.json");
        let kernel_id = "kernel-phone-2";
        let private_key = relay_crypto::generate_private_key_base64();
        let other_key = relay_crypto::generate_private_key_base64();
        let passphrase = "boundary-passphrase-1054";

        unlock_chariox_encrypted_vault(&vault_path, passphrase, VaultUnlockLease::KernelShutdown)
            .unwrap();
        seal_vault_unlock_at_start(&vault_path, kernel_id, &private_key).unwrap();
        clear_chariox_encrypted_vault_unlock(&vault_path).unwrap();

        // Wrong kernel_id -> fail closed
        assert!(restore_vault_unlock_at_start(&vault_path, "other-kernel", &private_key).is_err());
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );

        // Wrong private key -> fail closed
        assert!(restore_vault_unlock_at_start(&vault_path, kernel_id, &other_key).is_err());
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );

        // Copied to another vault_path -> fail closed
        let moved_vault = dir.path().join("other-vault.json");
        fs::copy(&vault_path, &moved_vault).unwrap();
        fs::copy(
            unlock_at_start_envelope_path(&vault_path),
            unlock_at_start_envelope_path(&moved_vault),
        )
        .unwrap();
        assert!(restore_vault_unlock_at_start(&moved_vault, kernel_id, &private_key).is_err());
        assert!(
            !chariox_encrypted_vault_status(&moved_vault)
                .unwrap()
                .unlocked
        );

        // Tampered ciphertext -> fail closed
        let envelope_path = unlock_at_start_envelope_path(&vault_path);
        let original = fs::read(&envelope_path).unwrap();
        let mut tampered: serde_json::Value = serde_json::from_slice(&original).unwrap();
        let ct = tampered["sealedKey"]["ciphertext"]
            .as_str()
            .unwrap()
            .to_string();
        let mut bytes = base64::engine::general_purpose::STANDARD
            .decode(&ct)
            .unwrap();
        bytes[0] ^= 0xff;
        tampered["sealedKey"]["ciphertext"] =
            serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
        fs::write(&envelope_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(restore_vault_unlock_at_start(&vault_path, kernel_id, &private_key).is_err());
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );

        // Restore valid envelope, then rotate Vault passphrase -> envelope must be cleared
        fs::write(&envelope_path, &original).unwrap();
        assert!(restore_vault_unlock_at_start(&vault_path, kernel_id, &private_key).unwrap());
        change_chariox_encrypted_vault_passphrase(
            &vault_path,
            passphrase,
            "rotated-passphrase-1054",
            |_| Ok(()),
        )
        .unwrap();
        assert!(
            !vault_unlock_at_start_enabled(&vault_path),
            "rotating the passphrase must clear the old unlock-at-start envelope"
        );

        // Replaying the old pre-rotation envelope against the rotated Vault must also fail closed
        fs::write(&envelope_path, &original).unwrap();
        clear_chariox_encrypted_vault_unlock(&vault_path).unwrap();
        assert!(restore_vault_unlock_at_start(&vault_path, kernel_id, &private_key).is_err());
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );
    }

    #[test]
    fn row1054_manual_lock_revokes_unlock_at_start_so_restart_stays_locked() {
        let dir = test_vault_dir("manual-lock");
        let vault_path = dir.path().join("vault.json");
        let kernel_id = "kernel-phone-3";
        let private_key = relay_crypto::generate_private_key_base64();

        unlock_chariox_encrypted_vault(
            &vault_path,
            "lock-test-passphrase-1054",
            VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        seal_vault_unlock_at_start(&vault_path, kernel_id, &private_key).unwrap();
        assert!(vault_unlock_at_start_enabled(&vault_path));

        lock_chariox_encrypted_vault(&vault_path).unwrap();
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );
        assert!(
            !vault_unlock_at_start_enabled(&vault_path),
            "manual Lock must revoke unlock-at-start"
        );
        assert!(!restore_vault_unlock_at_start(&vault_path, kernel_id, &private_key).unwrap());
        assert!(
            !chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );
    }
}
