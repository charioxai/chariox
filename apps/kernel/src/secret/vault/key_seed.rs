//! A new Vault on another kernel that opens with the passphrase of this one.
//!
//! The Vault key is the passphrase run through the KDF parameters and salt stored in the Vault file. The
//! source seals its unlocked key and those parameters to the new kernel's relay key; the new kernel writes
//! its own empty Vault under that key. Each kernel keeps its own file, and the passphrase never leaves the
//! kernel where it was typed.
use super::*;

const SEED_PURPOSE: &[u8] = b"vault-key-seed-v1";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VaultKeySeed {
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    kdf: VaultKdfConfig,
    sealed_key: chariox_relay::protocol::EncryptedRelayPayload,
}

impl std::fmt::Debug for VaultKeySeed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VaultKeySeed")
            .field("source_kernel_id", &self.source_kernel_id)
            .field("target_kernel_id", &self.target_kernel_id)
            .field("sealed_key", &"[redacted sealed key]")
            .finish()
    }
}

fn seed_aad(
    source_kernel_id: &str,
    source_key_thumbprint: &str,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
    kdf: &VaultKdfConfig,
) -> Result<Vec<u8>, DaemonError> {
    let kdf = serde_json::to_vec(kdf)
        .map_err(|error| secret_error(format!("failed to encode Vault KDF: {error}")))?;
    Ok([
        b"chariox-vault-key-seed-v1".as_slice(),
        source_kernel_id.as_bytes(),
        source_key_thumbprint.as_bytes(),
        target_kernel_id.as_bytes(),
        target_key_thumbprint.as_bytes(),
        &kdf,
    ]
    .join(&0))
}

/// Seals the unlocked key of the Vault at `path`, with its KDF parameters, to `target_public_key`.
pub fn export_vault_key_seed(
    path: impl AsRef<Path>,
    source_kernel_id: &str,
    source_private_key: &str,
    target_kernel_id: &str,
    target_public_key: &str,
) -> Result<VaultKeySeed, DaemonError> {
    validate_transfer_binding(source_kernel_id, "source kernel id")?;
    validate_transfer_binding(target_kernel_id, "target kernel id")?;
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let _read = vault_read_lock()?;
    let key = unlocked_vault_key(&path)?;
    let file = read_vault_file(&path)?;
    validate_vault_file(&file)?;
    decrypt_vault_payload(&file, key.as_ref())?;
    let source_key_thumbprint = public_key_thumbprint(
        &relay_crypto::public_key_from_private_key_base64(source_private_key)?,
    );
    let target_key_thumbprint = public_key_thumbprint(target_public_key);
    let aad = seed_aad(
        source_kernel_id,
        &source_key_thumbprint,
        target_kernel_id,
        &target_key_thumbprint,
        &file.kdf,
    )?;
    let sealed_key = relay_crypto::encrypt_payload_for_peer_bound(
        source_private_key,
        target_public_key,
        SEED_PURPOSE,
        &aad,
        key.as_ref(),
    )?;
    Ok(VaultKeySeed {
        source_kernel_id: source_kernel_id.to_string(),
        source_key_thumbprint,
        target_kernel_id: target_kernel_id.to_string(),
        target_key_thumbprint,
        kdf: file.kdf,
        sealed_key,
    })
}

/// Writes a new, empty Vault at `path` under the sealed key and leaves it unlocked for `lease`. An existing
/// Vault is never replaced.
pub fn create_vault_from_key_seed(
    path: impl AsRef<Path>,
    seed: &VaultKeySeed,
    target_kernel_id: &str,
    target_private_key: &str,
    lease: VaultUnlockLease,
) -> Result<CharioxVaultUnlockStatus, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let target_key_thumbprint = public_key_thumbprint(
        &relay_crypto::public_key_from_private_key_base64(target_private_key)?,
    );
    if seed.target_kernel_id != target_kernel_id
        || seed.target_key_thumbprint != target_key_thumbprint
        || public_key_thumbprint(&seed.sealed_key.sender_public_key) != seed.source_key_thumbprint
    {
        return Err(secret_error(
            "the Vault key was not sealed by that kernel for this one".to_string(),
        ));
    }
    let probe = EncryptedVaultFile {
        version: VAULT_FILE_VERSION,
        kdf: seed.kdf.clone(),
        cipher: VAULT_CIPHER.to_string(),
        nonce: base64_encode(&[0; NONCE_LEN]),
        ciphertext: base64_encode(&[0; AUTH_TAG_LEN]),
        publication_id: None,
        seed_rollback_deletable: None,
    };
    validate_vault_file(&probe)?;
    let aad = seed_aad(
        &seed.source_kernel_id,
        &seed.source_key_thumbprint,
        &seed.target_kernel_id,
        &seed.target_key_thumbprint,
        &seed.kdf,
    )?;
    let decrypted = relay_crypto::decrypt_payload_for_private_key_bound(
        target_private_key,
        &seed.sealed_key,
        SEED_PURPOSE,
        &aad,
    )?;
    let key: [u8; KEY_LEN] = decrypted
        .plaintext
        .as_slice()
        .try_into()
        .map_err(|_| secret_error("the sealed Vault key has an invalid length".to_string()))?;
    let key = Zeroizing::new(key);
    let _write = vault_write_lock()?;
    if path.try_exists().map_err(|error| {
        secret_error(format!(
            "failed to inspect Chariox vault `{}`: {error}",
            path.display()
        ))
    })? {
        return Err(secret_error(
            "this kernel already has a Vault; it is not replaced".to_string(),
        ));
    }
    write_vault_file(
        &path,
        key.as_ref(),
        &VaultPlaintext::default(),
        seed.kdf.clone(),
        None,
        None,
    )?;
    let expires_at_ms = unlock_expiry_ms(lease, crate::session::unix_epoch_ms());
    unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?
        .insert(
            path.clone(),
            UnlockedVault {
                key,
                expires_at_ms,
                single_use: lease == VaultUnlockLease::SingleUse,
                held_by: None,
                generation: next_unlock_generation(),
            },
        );
    Ok(CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        path,
        unlocked: true,
        expires_at_ms,
        single_use: lease == VaultUnlockLease::SingleUse,
    })
}

/// Outcome of an atomic, ownership-marked target Vault seed import under the Vault write lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedVaultImportOutcome {
    /// This import attempt created a brand-new Vault file and recorded its ownership marker under
    /// the Vault write lock.
    CreatedByThisImport,
    /// A prior attempt of this exact `owner_id` already published this Vault file (proved by the
    /// marker and key verification under the Vault write lock); it is now unlocked.
    ReusedOwnSeed,
    /// A Vault file not owned by `owner_id` already existed under the Vault write lock; nothing
    /// was created, overwritten, or deleted.
    PreExisting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeedVaultOwnershipMarker {
    owner_id: String,
    publication_id: String,
    kdf: VaultKdfConfig,
}

fn read_seed_ownership_marker(marker_path: &Path) -> Option<SeedVaultOwnershipMarker> {
    let raw = fs::read_to_string(marker_path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_seed_ownership_marker(
    marker_path: &Path,
    marker: &SeedVaultOwnershipMarker,
) -> Result<(), DaemonError> {
    if let Some(parent) = marker_path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            secret_error(format!(
                "failed to prepare Chariox vault marker directory `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    let bytes = serde_json::to_vec(marker).map_err(|error| {
        secret_error(format!(
            "failed to serialize Chariox vault seed ownership marker: {error}"
        ))
    })?;
    let tmp_path = marker_path.with_extension(format!(
        "tmp-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|error| {
            secret_error(format!(
                "failed to create Chariox vault seed ownership marker `{}`: {error}",
                tmp_path.display()
            ))
        })?;
    std::io::Write::write_all(&mut file, &bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            let _ = fs::remove_file(&tmp_path);
            secret_error(format!(
                "failed to write Chariox vault seed ownership marker `{}`: {error}",
                marker_path.display()
            ))
        })?;
    drop(file);
    fs::rename(&tmp_path, marker_path).map_err(|error| {
        let _ = fs::remove_file(&tmp_path);
        secret_error(format!(
            "failed to publish Chariox vault seed ownership marker `{}`: {error}",
            marker_path.display()
        ))
    })?;
    if let Some(parent) = marker_path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn vault_matches_publication(
    path: &Path,
    expected_publication_id: &str,
    expected_kdf: &VaultKdfConfig,
) -> bool {
    !expected_publication_id.is_empty()
        && read_vault_file(path).ok().is_some_and(|existing| {
            existing.publication_id.as_deref() == Some(expected_publication_id)
                && existing.kdf == *expected_kdf
        })
}

fn vault_deletable_by_seed(
    path: &Path,
    expected_publication_id: &str,
    expected_kdf: &VaultKdfConfig,
) -> bool {
    !expected_publication_id.is_empty()
        && read_vault_file(path).ok().is_some_and(|existing| {
            existing.seed_rollback_deletable == Some(true)
                && existing.publication_id.as_deref() == Some(expected_publication_id)
                && existing.kdf == *expected_kdf
        })
}

/// Checks inside the caller's Vault write lock whether `owner_id` currently owns the on-disk
/// seed marker matching `existing`. Fail-safe: any unreadable/corrupted marker or non-owner
/// write returns `false`, causing `write_vault_plaintext` to clear `seed_rollback_deletable`
/// atomically inside the same Vault file publication.
pub(super) fn seed_marker_matches_publication(
    marker_path: &Path,
    owner_id: &str,
    existing: &EncryptedVaultFile,
) -> bool {
    let Some(marker) = read_seed_ownership_marker(marker_path) else {
        return false;
    };
    !marker.publication_id.is_empty()
        && marker.owner_id == owner_id
        && existing.publication_id.as_deref() == Some(marker.publication_id.as_str())
        && existing.kdf == marker.kdf
}

/// Returns true ONLY when the durable ownership marker names `owner_id` AND the on-disk Vault
/// file still carries `seed_rollback_deletable == Some(true)` together with this seed's
/// `publication_id` and `kdf`.
pub fn seed_vault_rollback_deletable(
    path: impl AsRef<Path>,
    marker_path: impl AsRef<Path>,
    owner_id: &str,
) -> bool {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let Some(marker) = read_seed_ownership_marker(marker_path.as_ref()) else {
        return false;
    };
    marker.owner_id == owner_id
        && vault_deletable_by_seed(&path, &marker.publication_id, &marker.kdf)
}

/// Returns true ONLY when the durable ownership marker names `owner_id` AND the on-disk Vault
/// file carries both the exact random `publication_id` and `kdf` written by that import. A stale
/// marker left by a pre-rename crash never matches an owner-created Vault (even one seeded from
/// the same source), and an owner-rekeyed Vault never matches rollback.
pub fn vault_owned_by_seed(
    path: impl AsRef<Path>,
    marker_path: impl AsRef<Path>,
    owner_id: &str,
) -> bool {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let Some(marker) = read_seed_ownership_marker(marker_path.as_ref()) else {
        return false;
    };
    marker.owner_id == owner_id
        && vault_matches_publication(&path, &marker.publication_id, &marker.kdf)
}

/// Atomically checks Vault absence, records seed ownership (`owner_id` + unique random
/// `publication_id`) in `marker_path`, publishes the new empty Vault under `seed`, and unlocks
/// it — all while holding the Vault write lock. Never overwrites or deletes a Vault whose
/// publication `owner_id` does not own.
pub fn create_or_reopen_vault_from_key_seed_marked(
    path: impl AsRef<Path>,
    marker_path: impl AsRef<Path>,
    owner_id: &str,
    seed: &VaultKeySeed,
    target_kernel_id: &str,
    target_private_key: &str,
    lease: VaultUnlockLease,
) -> Result<SeedVaultImportOutcome, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let marker_path = marker_path.as_ref();
    let target_key_thumbprint = public_key_thumbprint(
        &relay_crypto::public_key_from_private_key_base64(target_private_key)?,
    );
    if seed.target_kernel_id != target_kernel_id
        || seed.target_key_thumbprint != target_key_thumbprint
        || public_key_thumbprint(&seed.sealed_key.sender_public_key) != seed.source_key_thumbprint
    {
        return Err(secret_error(
            "the Vault key was not sealed by that kernel for this one".to_string(),
        ));
    }
    let probe = EncryptedVaultFile {
        version: VAULT_FILE_VERSION,
        kdf: seed.kdf.clone(),
        cipher: VAULT_CIPHER.to_string(),
        nonce: base64_encode(&[0; NONCE_LEN]),
        ciphertext: base64_encode(&[0; AUTH_TAG_LEN]),
        publication_id: None,
        seed_rollback_deletable: None,
    };
    validate_vault_file(&probe)?;
    let aad = seed_aad(
        &seed.source_kernel_id,
        &seed.source_key_thumbprint,
        &seed.target_kernel_id,
        &seed.target_key_thumbprint,
        &seed.kdf,
    )?;
    let decrypted = relay_crypto::decrypt_payload_for_private_key_bound(
        target_private_key,
        &seed.sealed_key,
        SEED_PURPOSE,
        &aad,
    )?;
    let key: [u8; KEY_LEN] = decrypted
        .plaintext
        .as_slice()
        .try_into()
        .map_err(|_| secret_error("the sealed Vault key has an invalid length".to_string()))?;
    let key = Zeroizing::new(key);

    let _write = vault_write_lock()?;
    if path.try_exists().map_err(|error| {
        secret_error(format!(
            "failed to inspect Chariox vault `{}`: {error}",
            path.display()
        ))
    })? {
        if let Some(marker) = read_seed_ownership_marker(marker_path)
            .filter(|marker| marker.owner_id == owner_id && !marker.publication_id.is_empty())
        {
            let existing = read_vault_file(&path)?;
            validate_vault_file(&existing)?;
            if existing.publication_id.as_deref() == Some(marker.publication_id.as_str())
                && existing.kdf == marker.kdf
                && decrypt_vault_payload(&existing, key.as_ref()).is_ok()
            {
                let expires_at_ms = unlock_expiry_ms(lease, crate::session::unix_epoch_ms());
                unlocked_vaults()
                    .lock()
                    .map_err(|error| {
                        secret_error(format!("Chariox vault unlock state poisoned: {error}"))
                    })?
                    .insert(
                        path,
                        UnlockedVault {
                            key,
                            expires_at_ms,
                            single_use: lease == VaultUnlockLease::SingleUse,
                            held_by: None,
                            generation: next_unlock_generation(),
                        },
                    );
                return Ok(SeedVaultImportOutcome::ReusedOwnSeed);
            }
        }
        return Ok(SeedVaultImportOutcome::PreExisting);
    }

    let publication_id = format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>());
    let marker = SeedVaultOwnershipMarker {
        owner_id: owner_id.to_string(),
        publication_id: publication_id.clone(),
        kdf: seed.kdf.clone(),
    };
    write_seed_ownership_marker(marker_path, &marker)?;
    if let Err(error) = write_vault_file(
        &path,
        key.as_ref(),
        &VaultPlaintext::default(),
        seed.kdf.clone(),
        Some(publication_id.clone()),
        Some(true),
    ) {
        // Only drop the ownership marker if the Vault file was NOT published into place. If
        // `write_vault_file` returned an error after `rename` (e.g. parent dir sync failure),
        // keeping the marker preserves ownership so replay can reopen or rollback can remove it.
        if !vault_matches_publication(&path, &publication_id, &seed.kdf) {
            let _ = fs::remove_file(marker_path);
        }
        return Err(error);
    }
    let expires_at_ms = unlock_expiry_ms(lease, crate::session::unix_epoch_ms());
    unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?
        .insert(
            path,
            UnlockedVault {
                key,
                expires_at_ms,
                single_use: lease == VaultUnlockLease::SingleUse,
                held_by: None,
                generation: next_unlock_generation(),
            },
        );
    Ok(SeedVaultImportOutcome::CreatedByThisImport)
}

/// Clears the seed ownership marker under the Vault write lock once the full import has committed.
pub fn finish_seed_vault_ownership(marker_path: impl AsRef<Path>, owner_id: &str) {
    let Ok(_write) = vault_write_lock() else {
        return;
    };
    let marker_path = marker_path.as_ref();
    if read_seed_ownership_marker(marker_path).is_some_and(|marker| marker.owner_id == owner_id) {
        let _ = fs::remove_file(marker_path);
    }
}

/// Rolls back a seed-created Vault under the Vault write lock ONLY when `marker_path` names
/// `owner_id` AND the on-disk Vault file carries the exact `publication_id` this import published.
/// Never touches an owner-created or other-import Vault (even one seeded from the same source
/// after an earlier crash left a stale marker before rename).
pub fn rollback_seed_owned_vault(
    path: impl AsRef<Path>,
    marker_path: impl AsRef<Path>,
    owner_id: &str,
) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let marker_path = marker_path.as_ref();
    let _write = vault_write_lock()?;
    let Some(marker) = read_seed_ownership_marker(marker_path) else {
        return Ok(false);
    };
    if marker.owner_id != owner_id {
        return Ok(false);
    }
    if !path.try_exists().map_err(|error| {
        secret_error(format!(
            "failed to inspect Chariox vault `{}` during rollback: {error}",
            path.display()
        ))
    })? {
        let _ = fs::remove_file(marker_path);
        return Ok(false);
    }
    if !vault_deletable_by_seed(&path, &marker.publication_id, &marker.kdf) {
        // Either another writer (owner secret or separate import) atomically cleared
        // `seed_rollback_deletable` in the Vault file, or the Vault was rekeyed/replaced:
        // clean only the marker and leave the Vault file intact.
        let _ = fs::remove_file(marker_path);
        return Ok(false);
    }
    unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?
        .remove(&path);
    crate::secret::clear_vault_secret_process_cache()?;
    fs::remove_file(&path).map_err(|error| {
        secret_error(format!(
            "failed to remove seed-created Chariox vault `{}`: {error}",
            path.display()
        ))
    })?;
    if marker_path.exists() {
        let _ = fs::remove_file(marker_path);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light_vault(path: &Path, passphrase: &str) {
        create_chariox_encrypted_vault_for_test(path, passphrase).expect("source vault");
        unlock_chariox_encrypted_vault(path, passphrase, VaultUnlockLease::KernelShutdown)
            .expect("unlock source");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chariox-key-seed-{name}-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_new_vault_opens_with_the_passphrase_of_the_source_and_holds_nothing_of_it() {
        let dir = scratch("roundtrip");
        let (source, target) = (dir.join("source.json"), dir.join("target.json"));
        light_vault(&source, "correct horse");
        crate::secret::set_chariox_encrypted_vault_secret_for_test(
            source.clone(),
            "svc",
            "key",
            "source secret",
        )
        .expect("source secret");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();

        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");
        let status = create_vault_from_key_seed(
            &target,
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::KernelShutdown,
        )
        .expect("create");
        assert!(status.unlocked);
        let store = CharioxEncryptedCredentialVaultStore::new(target.clone());
        assert!(store.find_secret("svc", "key").unwrap().is_none());
        store.set_secret("svc", "own", "target secret").unwrap();

        lock_chariox_encrypted_vault(&target).unwrap();
        assert!(unlock_existing_chariox_encrypted_vault(
            &target,
            "wrong",
            VaultUnlockLease::Operation
        )
        .unwrap()
        .is_none());
        assert!(unlock_existing_chariox_encrypted_vault(
            &target,
            "correct horse",
            VaultUnlockLease::Operation
        )
        .unwrap()
        .is_some());
        assert_eq!(store.get_secret("svc", "own").unwrap(), "target secret");
        assert!(CharioxEncryptedCredentialVaultStore::new(source.clone())
            .find_secret("svc", "own")
            .unwrap()
            .is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_locked_source_seals_nothing() {
        let dir = scratch("locked");
        let source = dir.join("source.json");
        light_vault(&source, "correct horse");
        lock_chariox_encrypted_vault(&source).unwrap();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let error = export_vault_key_seed(
            &source,
            "source",
            &relay_crypto::generate_private_key_base64(),
            "target",
            &target_public,
        )
        .expect_err("locked");
        assert!(is_chariox_vault_locked_error(&error));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_seed_for_another_kernel_creates_nothing() {
        let dir = scratch("misdirected");
        let source = dir.join("source.json");
        light_vault(&source, "correct horse");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");
        let other = relay_crypto::generate_private_key_base64();
        for (kernel, private) in [
            ("target", other.as_str()),
            ("other-target", target_private.as_str()),
        ] {
            let path = dir.join(format!("{kernel}.json"));
            create_vault_from_key_seed(&path, &seed, kernel, private, VaultUnlockLease::Operation)
                .expect_err("refused");
            assert!(!path.exists());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_existing_vault_is_not_replaced() {
        let dir = scratch("existing");
        let (source, target) = (dir.join("source.json"), dir.join("target.json"));
        light_vault(&source, "correct horse");
        create_chariox_encrypted_vault_for_test(&target, "another").unwrap();
        let before = fs::read(&target).unwrap();
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");
        create_vault_from_key_seed(
            &target,
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::Operation,
        )
        .expect_err("refused");
        assert_eq!(fs::read(&target).unwrap(), before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn interruption_before_rename_never_deletes_owner_created_vault_during_rollback() {
        let dir = scratch("pre-rename-crash");
        let (source, target, marker) = (
            dir.join("source.json"),
            dir.join("target.json"),
            dir.join("target.json.chariox-seed-import"),
        );
        light_vault(&source, "correct horse");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");

        // Simulate crash right after writing the ownership marker and BEFORE Vault rename.
        write_seed_ownership_marker(
            &marker,
            &SeedVaultOwnershipMarker {
                owner_id: "ctx-interrupted".to_string(),
                publication_id: "pub-interrupted-1".to_string(),
                kdf: seed.kdf.clone(),
            },
        )
        .unwrap();
        assert!(!target.exists());

        // Case 1: Owner later creates their own Vault from a passphrase (fresh salt).
        create_chariox_encrypted_vault_for_test(&target, "correct horse").unwrap();
        let owner_bytes = fs::read(&target).unwrap();

        assert!(
            !vault_owned_by_seed(&target, &marker, "ctx-interrupted"),
            "owner-created Vault with a fresh salt must not match stale seed marker"
        );
        let deleted = rollback_seed_owned_vault(&target, &marker, "ctx-interrupted").unwrap();
        assert!(!deleted, "rollback must not delete owner-created Vault");
        assert_eq!(fs::read(&target).unwrap(), owner_bytes);
        assert!(!marker.exists(), "stale pre-rename marker is cleaned up");

        // Re-running import must see PreExisting, never ReusedOwnSeed.
        let outcome = create_or_reopen_vault_from_key_seed_marked(
            &target,
            &marker,
            "ctx-interrupted",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::Operation,
        )
        .unwrap();
        assert_eq!(outcome, SeedVaultImportOutcome::PreExisting);

        // Case 2: Owner creates their own Vault via `create_vault_from_key_seed` from the EXACT
        // same source seed (identical KDF, salt, and key!) after a pre-rename crash left a stale
        // marker behind, then writes their own secret into it.
        let (same_seed_target, same_seed_marker) = (
            dir.join("same-seed-target.json"),
            dir.join("same-seed-target.json.chariox-seed-import"),
        );
        write_seed_ownership_marker(
            &same_seed_marker,
            &SeedVaultOwnershipMarker {
                owner_id: "ctx-interrupted-same-seed".to_string(),
                publication_id: "pub-interrupted-2".to_string(),
                kdf: seed.kdf.clone(),
            },
        )
        .unwrap();
        create_vault_from_key_seed(
            &same_seed_target,
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let owner_store = CharioxEncryptedCredentialVaultStore::new(same_seed_target.clone());
        owner_store
            .set_secret("svc", "owner_key", "keep-me")
            .unwrap();
        let same_seed_owner_bytes = fs::read(&same_seed_target).unwrap();

        assert!(
            !vault_owned_by_seed(
                &same_seed_target,
                &same_seed_marker,
                "ctx-interrupted-same-seed"
            ),
            "owner-created Vault from the exact same source seed must not match stale import marker"
        );
        let deleted_same_seed = rollback_seed_owned_vault(
            &same_seed_target,
            &same_seed_marker,
            "ctx-interrupted-same-seed",
        )
        .unwrap();
        assert!(
            !deleted_same_seed,
            "rollback must not unlink an owner-created Vault seeded from the same source"
        );
        assert_eq!(fs::read(&same_seed_target).unwrap(), same_seed_owner_bytes);
        assert_eq!(
            owner_store.get_secret("svc", "owner_key").unwrap(),
            "keep-me"
        );
        assert!(
            !same_seed_marker.exists(),
            "stale pre-rename marker is cleaned up"
        );
        let outcome_same_seed = create_or_reopen_vault_from_key_seed_marked(
            &same_seed_target,
            &same_seed_marker,
            "ctx-interrupted-same-seed",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::Operation,
        )
        .unwrap();
        assert_eq!(outcome_same_seed, SeedVaultImportOutcome::PreExisting);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn post_rename_published_vault_keeps_marker_for_reopen_and_rollback() {
        let dir = scratch("post-rename-failure");
        let (source, target, marker) = (
            dir.join("source.json"),
            dir.join("target.json"),
            dir.join("target.json.chariox-seed-import"),
        );
        light_vault(&source, "correct horse");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");

        // Publish marker and seed Vault file, write imported secret into it (must retain
        // publication_id across Vault writes), then simulate a post-rename error + restart.
        let outcome = create_or_reopen_vault_from_key_seed_marked(
            &target,
            &marker,
            "ctx-post-rename",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        assert_eq!(outcome, SeedVaultImportOutcome::CreatedByThisImport);
        with_seed_import_vault_writes(marker.clone(), "ctx-post-rename", || {
            CharioxEncryptedCredentialVaultStore::new(target.clone())
                .set_secret("svc", "imported_login", "secret-val")
        })
        .unwrap();
        lock_chariox_encrypted_vault(&target).unwrap();

        assert!(
            vault_owned_by_seed(&target, &marker, "ctx-post-rename"),
            "published seed Vault matches its marker across restart"
        );
        let reopened = create_or_reopen_vault_from_key_seed_marked(
            &target,
            &marker,
            "ctx-post-rename",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::Operation,
        )
        .unwrap();
        assert_eq!(reopened, SeedVaultImportOutcome::ReusedOwnSeed);

        lock_chariox_encrypted_vault(&target).unwrap();
        let deleted = rollback_seed_owned_vault(&target, &marker, "ctx-post-rename").unwrap();
        assert!(deleted, "rollback deletes verified seed-published Vault");
        assert!(!target.exists());
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn owner_rekey_with_unrelated_secret_preserves_vault_during_terminal_rollback() {
        let dir = scratch("owner-rekey-preserves-vault");
        let (source, target, marker) = (
            dir.join("source.json"),
            dir.join("target.json"),
            dir.join("target.json.chariox-seed-import"),
        );
        light_vault(&source, "correct horse");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");

        let outcome = create_or_reopen_vault_from_key_seed_marked(
            &target,
            &marker,
            "ctx-rekey",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        assert_eq!(outcome, SeedVaultImportOutcome::CreatedByThisImport);

        // Owner changes the passphrase on the seed-created Vault and stores an independent secret
        // while the managed-context import is still pending Cloud completion.
        let rotated = change_chariox_encrypted_vault_passphrase(
            &target,
            "correct horse",
            "brand new owner passphrase",
            |_| Ok(()),
        )
        .expect("owner rekey succeeds");
        assert!(rotated.is_some(), "passphrase rotation matched current passphrase");
        let store = CharioxEncryptedCredentialVaultStore::new(target.clone());
        store
            .set_secret("owner_svc", "independent_token", "keep-owner-secret")
            .unwrap();
        let rekeyed_bytes = fs::read(&target).unwrap();
        lock_chariox_encrypted_vault(&target).unwrap();

        // A later terminal import failure invokes rollback; it must NOT unlink the rekeyed Vault.
        assert!(
            !vault_owned_by_seed(&target, &marker, "ctx-rekey"),
            "owner-rekeyed Vault must no longer be owned by the pending seed import"
        );
        let deleted = rollback_seed_owned_vault(&target, &marker, "ctx-rekey").unwrap();
        assert!(!deleted, "terminal rollback must preserve owner-rekeyed Vault");
        assert_eq!(fs::read(&target).unwrap(), rekeyed_bytes);
        assert!(!marker.exists(), "stale seed marker is cleaned up");

        // Owner can still unlock with the new passphrase and read their independent secret.
        unlock_chariox_encrypted_vault(
            &target,
            "brand new owner passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("unlock with new passphrase");
        assert_eq!(
            store
                .get_secret("owner_svc", "independent_token")
                .unwrap(),
            "keep-owner-secret"
        );
        lock_chariox_encrypted_vault(&target).ok();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unreadable_marker_during_independent_write_still_prevents_whole_file_rollback() {
        let dir = scratch("unreadable-marker-rollback");
        let (source, target, marker) = (
            dir.join("source.json"),
            dir.join("target.json"),
            dir.join("target.json.chariox-seed-import"),
        );
        light_vault(&source, "correct horse");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let seed =
            export_vault_key_seed(&source, "source", &source_private, "target", &target_public)
                .expect("seal");

        let outcome = create_or_reopen_vault_from_key_seed_marked(
            &target,
            &marker,
            "ctx-marker-err",
            &seed,
            "target",
            &target_private,
            VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        assert_eq!(outcome, SeedVaultImportOutcome::CreatedByThisImport);
        assert!(seed_vault_rollback_deletable(&target, &marker, "ctx-marker-err"));

        // Corrupt/hide the marker file to simulate a transient marker read error during an
        // independent Vault write (or separate import write), then restore the original marker
        // before terminal rollback. Because `seed_rollback_deletable` is cleared atomically inside
        // the Vault file itself, rollback MUST still preserve the Vault and the written secret.
        let saved_marker = fs::read(&marker).unwrap();
        fs::write(&marker, b"{not valid json").unwrap();
        let store = CharioxEncryptedCredentialVaultStore::new(target.clone());
        store
            .set_secret("owner_svc", "written_during_marker_err", "keep-secret")
            .expect("independent write commits atomically without relying on marker rewrite");
        fs::write(&marker, &saved_marker).unwrap();

        assert!(
            vault_owned_by_seed(&target, &marker, "ctx-marker-err"),
            "seed creator still retains reopen permission across restart until completion or rekey"
        );
        assert!(
            !seed_vault_rollback_deletable(&target, &marker, "ctx-marker-err"),
            "atomic Vault publication revoked whole-file deletion permission even when marker was unreadable"
        );
        let deleted = rollback_seed_owned_vault(&target, &marker, "ctx-marker-err").unwrap();
        assert!(
            !deleted,
            "terminal rollback must never unlink Vault after an independent write committed"
        );
        assert!(target.exists());
        assert_eq!(
            store
                .get_secret("owner_svc", "written_during_marker_err")
                .unwrap(),
            "keep-secret"
        );
        lock_chariox_encrypted_vault(&target).ok();
        let _ = fs::remove_dir_all(dir);
    }
}
