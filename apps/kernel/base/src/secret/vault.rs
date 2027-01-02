// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::error::DaemonError;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::transport::relay_crypto;

mod key_seed;
pub use key_seed::{
    create_or_reopen_vault_from_key_seed_marked, create_vault_from_key_seed, export_vault_key_seed,
    finish_seed_vault_ownership, rollback_seed_owned_vault, seed_vault_rollback_deletable,
    vault_owned_by_seed, SeedVaultImportOutcome, VaultKeySeed,
};
mod unlock_at_start;
pub use unlock_at_start::{
    clear_vault_unlock_at_start, restore_vault_unlock_at_start, seal_vault_unlock_at_start,
    vault_unlock_at_start_enabled,
};

const VAULT_FILE_VERSION: u32 = 1;
const VAULT_CIPHER: &str = "aes-256-gcm";
const VAULT_KDF: &str = "argon2id";
const DEFAULT_ARGON2_MEMORY_KIB: u32 = 64 * 1024;
const DEFAULT_ARGON2_ITERATIONS: u32 = 3;
const DEFAULT_ARGON2_PARALLELISM: u32 = 1;
const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const AUTH_TAG_LEN: usize = 16;
const MAX_VAULT_KDF_MEMORY_KIB: u32 = 256 * 1024;
const MAX_VAULT_KDF_ITERATIONS: u32 = 10;
const MAX_VAULT_KDF_PARALLELISM: u32 = 16;
const TRANSFERRED_VAULT_SCHEMA_VERSION: u32 = 1;
const TRANSFERRED_VAULT_KEY_PURPOSE: &[u8] = b"managed-context-vault-key-v1";
const STORED_VAULT_KEY_PURPOSE: &[u8] = b"managed-context-vault-key-at-rest-v1";
const MAX_TRANSFERRED_VAULT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES: u64 = 1024 * 1024;
const MAX_VAULT_LOCK_STATE_BYTES: u64 = 4 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferredVaultSnapshot {
    pub schema_version: u32,
    pub context_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub vault_sha256: String,
    pub vault_size_bytes: u64,
    pub vault_file_base64: String,
    pub sealed_unlock_key: chariox_relay::protocol::EncryptedRelayPayload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferredVaultSourceBinding {
    pub context_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
}

impl std::fmt::Debug for TransferredVaultSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TransferredVaultSnapshot")
            .field("schema_version", &self.schema_version)
            .field("context_id", &self.context_id)
            .field("source_kernel_id", &self.source_kernel_id)
            .field("source_key_thumbprint", &self.source_key_thumbprint)
            .field("target_kernel_id", &self.target_kernel_id)
            .field("target_key_thumbprint", &self.target_key_thumbprint)
            .field("vault_sha256", &self.vault_sha256)
            .field("vault_size_bytes", &self.vault_size_bytes)
            .field("vault_file_base64", &"[redacted encrypted vault]")
            .field("sealed_unlock_key", &"[redacted sealed key]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TransferredVaultKeyEnvelope {
    schema_version: u32,
    context_id: String,
    source_kernel_id: String,
    source_key_thumbprint: String,
    target_kernel_id: String,
    target_key_thumbprint: String,
    vault_sha256: String,
    target_sealed_unlock_key: chariox_relay::protocol::EncryptedRelayPayload,
}

pub trait CredentialVaultStore: Send + Sync + std::fmt::Debug {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError>;
    /// Only Ok(None) establishes absence; read failures must never authorize replacement.
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        self.get_secret(service, key).map(Some)
    }
    /// Which of `keys` exist under `service`, in order, without handing out a value. A store that has to
    /// decrypt its whole file to answer overrides this to do it once for all the names.
    fn secrets_present(&self, service: &str, keys: &[String]) -> Result<Vec<bool>, DaemonError> {
        keys.iter()
            .map(|key| self.find_secret(service, key).map(|found| found.is_some()))
            .collect()
    }
    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError>;
    /// Stores `value` unless an entry exists; returns whether it was stored. The check and the write are one
    /// step against other writers of the same store, so a value saved meanwhile is never replaced. Stores that
    /// other writers can reach concurrently override this; the default is for single-writer stores.
    fn set_secret_if_absent(
        &self,
        service: &str,
        key: &str,
        value: &str,
    ) -> Result<bool, DaemonError> {
        if self.find_secret(service, key)?.is_some() {
            return Ok(false);
        }
        self.set_secret(service, key, value)?;
        Ok(true)
    }
    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError>;
}

const SINGLE_USE_UNLOCK_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultUnlockLease {
    Operation,
    /// The next operation after an unlock from the owner's client, within a minute.
    SingleUse,
    TtlMinutes(u64),
    KernelShutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharioxVaultUnlockStatus {
    pub path: PathBuf,
    pub unlocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// The owner's "Just this once" unlock, which the next credential operation uses up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single_use: bool,
    /// The kernel has no Vault yet: its owner's client gives it one with
    /// `CreateCredentialVault`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_passphrase: bool,
    /// The Vault key is sealed to this kernel so a cold kernel start unlocks it automatically.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlock_at_start: bool,
    /// Why and since when an existing Vault is locked now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<VaultLockedState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultLockCause {
    ManualLock,
    TtlExpired,
    SingleUseConsumed,
    KernelRestarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultLockedState {
    pub cause: VaultLockCause,
    pub since_ms: u64,
}

#[derive(Debug, Clone)]
pub struct CharioxEncryptedCredentialVaultStore {
    path: PathBuf,
    kdf_profile: VaultKdfProfile,
}

impl CharioxEncryptedCredentialVaultStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: normalize_vault_path(path.into()),
            kdf_profile: VaultKdfProfile::default(),
        }
    }

    #[cfg(test)]
    fn with_kdf_profile(path: impl Into<PathBuf>, kdf_profile: VaultKdfProfile) -> Self {
        Self {
            path: normalize_vault_path(path.into()),
            kdf_profile,
        }
    }
}

impl CharioxEncryptedCredentialVaultStore {
    /// One read-modify-write under the vault write lock; returns whether the value was stored.
    fn write_secret(
        &self,
        service: &str,
        key: &str,
        value: &str,
        replace: bool,
    ) -> Result<bool, DaemonError> {
        let _write = vault_write_lock()?;
        let vault_key = unlocked_vault_key(&self.path)?;
        let mut plaintext = if self.path.exists() {
            read_vault_plaintext(&self.path, vault_key.as_ref())?
        } else {
            VaultPlaintext::default()
        };
        let service_secrets = plaintext.secrets.entry(service.to_string()).or_default();
        if !replace && service_secrets.contains_key(key) {
            return Ok(false);
        }
        service_secrets.insert(key.to_string(), value.to_string());
        write_vault_plaintext(
            &self.path,
            vault_key.as_ref(),
            &plaintext,
            &self.kdf_profile,
        )?;
        Ok(true)
    }
}

impl CredentialVaultStore for CharioxEncryptedCredentialVaultStore {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.find_secret(service, key)?
            .ok_or_else(|| secret_error(format!("credential `{key}` not found in vault")))
    }
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        let _read = vault_read_lock()?;
        let vault_key = unlocked_vault_key(&self.path)?;
        let plaintext = read_vault_plaintext(&self.path, vault_key.as_ref())?;
        Ok(plaintext
            .secrets
            .get(service)
            .and_then(|service_secrets| service_secrets.get(key))
            .cloned())
    }

    fn secrets_present(&self, service: &str, keys: &[String]) -> Result<Vec<bool>, DaemonError> {
        let _read = vault_read_lock()?;
        let vault_key = unlocked_vault_key(&self.path)?;
        let plaintext = read_vault_plaintext(&self.path, vault_key.as_ref())?;
        let service_secrets = plaintext.secrets.get(service);
        Ok(keys
            .iter()
            .map(|key| service_secrets.is_some_and(|secrets| secrets.contains_key(key)))
            .collect())
    }

    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        self.write_secret(service, key, value, true).map(|_| ())
    }

    fn set_secret_if_absent(
        &self,
        service: &str,
        key: &str,
        value: &str,
    ) -> Result<bool, DaemonError> {
        self.write_secret(service, key, value, false)
    }

    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        let _write = vault_write_lock()?;
        let vault_key = unlocked_vault_key(&self.path)?;
        let mut plaintext = if self.path.exists() {
            read_vault_plaintext(&self.path, vault_key.as_ref())?
        } else {
            VaultPlaintext::default()
        };
        if let Some(service_secrets) = plaintext.secrets.get_mut(service) {
            service_secrets.remove(key);
            if service_secrets.is_empty() {
                plaintext.secrets.remove(service);
            }
        }
        write_vault_plaintext(
            &self.path,
            vault_key.as_ref(),
            &plaintext,
            &self.kdf_profile,
        )
    }
}

#[derive(Debug, Default)]
pub struct ProcessMemoryCredentialVaultStore;

impl CredentialVaultStore for ProcessMemoryCredentialVaultStore {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.find_secret(service, key)?
            .ok_or_else(|| secret_error(format!("credential `{key}` not found in vault")))
    }
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        Ok(process_memory_vault()
            .lock()
            .map_err(|error| secret_error(format!("process memory vault lock poisoned: {error}")))?
            .get(&(service.to_string(), key.to_string()))
            .map(|value| value.to_string()))
    }

    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        process_memory_vault()
            .lock()
            .map_err(|error| secret_error(format!("process memory vault lock poisoned: {error}")))?
            .insert(
                (service.to_string(), key.to_string()),
                Zeroizing::new(value.to_string()),
            );
        Ok(())
    }

    fn set_secret_if_absent(
        &self,
        service: &str,
        key: &str,
        value: &str,
    ) -> Result<bool, DaemonError> {
        let mut vault = process_memory_vault().lock().map_err(|error| {
            secret_error(format!("process memory vault lock poisoned: {error}"))
        })?;
        match vault.entry((service.to_string(), key.to_string())) {
            std::collections::btree_map::Entry::Occupied(_) => Ok(false),
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Zeroizing::new(value.to_string()));
                Ok(true)
            }
        }
    }

    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        process_memory_vault()
            .lock()
            .map_err(|error| secret_error(format!("process memory vault lock poisoned: {error}")))?
            .remove(&(service.to_string(), key.to_string()));
        Ok(())
    }
}

pub fn vault_store_for_config(
    config: &UserCredentialVaultConfig,
) -> Result<Arc<dyn CredentialVaultStore>, DaemonError> {
    match config.backend {
        CredentialVaultBackend::CharioxEncrypted => Ok(Arc::new(
            CharioxEncryptedCredentialVaultStore::new(config.path.clone()),
        )),
        CredentialVaultBackend::ProcessMemory => {
            if process_memory_vault_backend_allowed() {
                Ok(Arc::new(ProcessMemoryCredentialVaultStore))
            } else {
                Err(secret_error(
                    "credential_vault.backend=process_memory is volatile and is only allowed inside Chariox slices, offload workers, or with CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT=1".to_string(),
                ))
            }
        }
    }
}

fn unlock_expiry_ms(lease: VaultUnlockLease, now_ms: u64) -> Option<u64> {
    match lease {
        VaultUnlockLease::Operation => Some(now_ms + 5 * 60_000),
        VaultUnlockLease::SingleUse => Some(now_ms + SINGLE_USE_UNLOCK_MS),
        VaultUnlockLease::TtlMinutes(minutes) => Some(now_ms + minutes.saturating_mul(60_000)),
        VaultUnlockLease::KernelShutdown => None,
    }
}

pub fn unlock_chariox_encrypted_vault(
    path: impl AsRef<Path>,
    passphrase: &str,
    lease: VaultUnlockLease,
) -> Result<CharioxVaultUnlockStatus, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    validate_passphrase(passphrase)?;
    let now_ms = crate::session::unix_epoch_ms();
    let expires_at_ms = unlock_expiry_ms(lease, now_ms);
    // Read, verify and remember the key under the write lock, so a concurrent
    // passphrase change cannot leave this unlock holding the replaced key.
    let _write = vault_write_lock()?;
    let key = if path.exists() {
        let file = read_vault_file(&path)?;
        let key = derive_key(passphrase, &file.kdf)?;
        decrypt_vault_payload(&file, key.as_ref())?;
        key
    } else {
        let kdf = VaultKdfProfile::default().new_kdf_config();
        let key = derive_key(passphrase, &kdf)?;
        write_vault_file(
            &path,
            key.as_ref(),
            &VaultPlaintext::default(),
            kdf,
            None,
            None,
        )?;
        key
    };
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let effective_expires_at_ms = install_unlocked_vault(
        &mut unlocked,
        path.clone(),
        key,
        expires_at_ms,
        lease,
        now_ms,
    );
    let unlock_at_start = vault_unlock_at_start_enabled(&path);
    Ok(CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        locked: None,
        path,
        unlocked: true,
        expires_at_ms: effective_expires_at_ms,
        single_use: lease == VaultUnlockLease::SingleUse,
        unlock_at_start,
    })
}

/// Unlocks a Vault that already exists; `Ok(None)` means the passphrase did
/// not open it. Unlike `unlock_chariox_encrypted_vault` it never creates one.
pub fn unlock_existing_chariox_encrypted_vault(
    path: impl AsRef<Path>,
    passphrase: &str,
    lease: VaultUnlockLease,
) -> Result<Option<CharioxVaultUnlockStatus>, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    if passphrase.is_empty() {
        return Ok(None);
    }
    let now_ms = crate::session::unix_epoch_ms();
    let expires_at_ms = unlock_expiry_ms(lease, now_ms);
    let _write = vault_write_lock()?;
    let file = read_vault_file(&path)?;
    let key = derive_key(passphrase, &file.kdf)?;
    if decrypt_vault_payload(&file, key.as_ref()).is_err() {
        return Ok(None);
    }
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let effective_expires_at_ms = install_unlocked_vault(
        &mut unlocked,
        path.clone(),
        key,
        expires_at_ms,
        lease,
        now_ms,
    );
    let unlock_at_start = vault_unlock_at_start_enabled(&path);
    Ok(Some(CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        locked: None,
        path,
        unlocked: true,
        expires_at_ms: effective_expires_at_ms,
        single_use: lease == VaultUnlockLease::SingleUse,
        unlock_at_start,
    }))
}

/// A commitment to the vault key, pinned by the kernel for critical approvals:
/// the vault's KDF parameters and a hash of the derived key, never the key.
/// Verifying a passkey against it needs no vault file, so a later change of
/// the configured vault path or of the file itself cannot redirect it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultPasskeyVerifier {
    kdf: VaultKdfConfig,
    key_check: String,
}

impl VaultPasskeyVerifier {
    fn for_key(kdf: VaultKdfConfig, key: &[u8]) -> Self {
        Self {
            kdf,
            key_check: passkey_key_check(key),
        }
    }

    /// From the vault file at `path` when `passphrase` opens it.
    pub fn from_passphrase(path: &Path, passphrase: &str) -> Result<Option<Self>, DaemonError> {
        let file = read_vault_file(&normalize_vault_path(path.to_path_buf()))?;
        if passphrase.is_empty() {
            return Ok(None);
        }
        let key = derive_key(passphrase, &file.kdf)?;
        Ok(decrypt_vault_payload(&file, key.as_ref())
            .is_ok()
            .then(|| Self::for_key(file.kdf, key.as_ref())))
    }

    /// From the kernel's unlocked key for the vault at `path`, if unlocked.
    pub fn from_unlocked(path: &Path) -> Result<Option<Self>, DaemonError> {
        let path = normalize_vault_path(path.to_path_buf());
        let _read = vault_read_lock()?;
        let Ok(key) = unlocked_vault_key(&path) else {
            return Ok(None);
        };
        let file = read_vault_file(&path)?;
        Ok(decrypt_vault_payload(&file, key.as_ref())
            .is_ok()
            .then(|| Self::for_key(file.kdf, key.as_ref())))
    }

    /// Whether the vault file at `path` was last re-keyed for this verifier:
    /// it carries the verifier's KDF parameters and salt, which only that
    /// passphrase change wrote. An error means the file could not be
    /// inspected, so the answer is unknown. Settles a change that stopped
    /// before its pin was recorded; it never verifies a passkey.
    pub fn matches_vault_file(&self, path: &Path) -> Result<bool, DaemonError> {
        Ok(read_vault_file(&normalize_vault_path(path.to_path_buf()))?.kdf == self.kdf)
    }

    /// Whether `passphrase` derives the pinned key.
    pub fn verify(&self, passphrase: &str) -> Result<bool, DaemonError> {
        if passphrase.is_empty() {
            return Ok(false);
        }
        let key = derive_key(passphrase, &self.kdf)?;
        let check = passkey_key_check(key.as_ref());
        Ok(check.len() == self.key_check.len()
            && check
                .bytes()
                .zip(self.key_check.bytes())
                .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
                == 0)
    }
}

fn passkey_key_check(key: &[u8]) -> String {
    sha256_hex(&[b"chariox critical approval passkey v1\0".as_slice(), key].concat())
}

/// A locked vault with a light KDF, for tests that verify its passphrase.
#[cfg(any(test, feature = "test-support"))]
pub fn create_chariox_encrypted_vault_for_test(
    path: &Path,
    passphrase: &str,
) -> Result<(), DaemonError> {
    let kdf = VaultKdfProfile {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
    }
    .new_kdf_config();
    let key = derive_key(passphrase, &kdf)?;
    write_vault_file(
        path,
        key.as_ref(),
        &VaultPlaintext::default(),
        kdf,
        None,
        None,
    )
}

// MP-11: deterministic expiry while a management interaction is pending.
#[cfg(any(test, feature = "test-support"))]
pub fn expire_chariox_encrypted_vault_for_test(path: &Path) {
    let path = normalize_vault_path(path.to_path_buf());
    unlocked_vaults()
        .lock()
        .expect("unlock map")
        .get_mut(&path)
        .expect("live test lease")
        .expires_at_ms = Some(0);
    write_vault_lock_state(
        &path,
        PersistedVaultLockState::Unlocked {
            unlocked_at_ms: 0,
            expires_at_ms: Some(0),
        },
    );
}

pub fn lock_chariox_encrypted_vault(path: impl AsRef<Path>) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    {
        let mut unlocked = unlocked_vaults().lock().map_err(|error| {
            secret_error(format!("Chariox vault unlock state poisoned: {error}"))
        })?;
        if unlocked.remove(&path).is_some() {
            record_vault_locked(&path, VaultLockReason::ManualLock);
        }
    }
    clear_vault_unlock_at_start(&path)?;
    Ok(())
}

pub fn current_chariox_encrypted_vault_generation(path: impl AsRef<Path>) -> Option<u64> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let now_ms = crate::session::unix_epoch_ms();
    let unlocked = unlocked_vaults().lock().ok()?;
    unlocked
        .get(&path)
        .filter(|vault| !vault.is_expired(now_ms))
        .map(|vault| vault.generation)
}

/// Returns whether a single-use guard's specific claim (`claim_generation`) is still active under
/// the Vault unlock mutex (even if another overlapping operation installed a newer generation).
pub fn chariox_vault_single_use_claim_active(
    path: impl AsRef<Path>,
    claim_generation: u64,
) -> bool {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let now_ms = crate::session::unix_epoch_ms();
    let Ok(unlocked) = unlocked_vaults().lock() else {
        return false;
    };
    unlocked.get(&path).is_some_and(|vault| {
        !vault.is_expired(now_ms) && vault.active_claims.contains_key(&claim_generation)
    })
}

/// Releases a single-use guard's claim (`expected_generation`) and relocks the Vault ONLY when
/// no other active single-use claim or unclaimed/non-single-use lease remains, ensuring neither
/// a superseded guard nor a faster overlapping single-use operation can lock an active reader.
pub fn lock_chariox_encrypted_vault_if_generation(
    path: impl AsRef<Path>,
    expected_generation: u64,
) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    if let Some(vault) = unlocked.get_mut(&path) {
        let removed_claim = vault.active_claims.remove(&expected_generation).is_some();
        if removed_claim {
            vault.held_by = vault.active_claims.values().next().cloned();
            if vault.relock_when_claims_empty && !vault.single_use && vault.active_claims.is_empty()
            {
                unlocked.remove(&path);
                record_vault_locked(&path, VaultLockReason::SingleUseConsumed);
                return Ok(true);
            }
            return Ok(false);
        }
        if vault.generation == expected_generation
            && vault.relock_when_claims_empty
            && !vault.single_use
            && vault.active_claims.is_empty()
        {
            unlocked.remove(&path);
            record_vault_locked(&path, VaultLockReason::SingleUseConsumed);
            return Ok(true);
        }
    }
    Ok(false)
}

/// Releases a single-use guard's claim without relocking (e.g. when a carry hold is disarmed
/// after replacement or upgraded to a longer lease).
pub fn release_chariox_vault_single_use_claim(
    path: impl AsRef<Path>,
    expected_generation: u64,
) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    if let Some(vault) = unlocked.get_mut(&path) {
        if vault.active_claims.remove(&expected_generation).is_some() {
            vault.held_by = vault.active_claims.values().next().cloned();
        }
    }
    Ok(())
}

/// Restores a single-use unlock without relocking when an operation returns before reading or
/// filling any secret (e.g. asking owner payment approval), so the retry still claims and
/// consumes that single-use unlock.
pub fn restore_chariox_vault_single_use_unlock(
    path: impl AsRef<Path>,
    expected_generation: u64,
) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    if let Some(vault) = unlocked.get_mut(&path) {
        if vault.active_claims.remove(&expected_generation).is_some() {
            vault.held_by = vault.active_claims.values().next().cloned();
            if vault.generation == expected_generation
                && vault.relock_when_claims_empty
                && vault.active_claims.is_empty()
            {
                vault.single_use = true;
                vault.relock_when_claims_empty = false;
            }
        }
    }
    Ok(())
}

/// Changes the passphrase of an encrypted Vault.
///
/// The current passphrase must decrypt the Vault: it is checked exactly, with
/// no case folding or other fallback, and `Ok(None)` means it did not, with
/// nothing changed. The contents are re-encrypted under a key derived from
/// the new passphrase, with the Vault's KDF parameters and a fresh salt, and
/// written atomically. `before_write` first receives the new key's passkey
/// verifier; an error from it leaves the Vault unchanged. An unlocked Vault
/// stays unlocked, now under the new key, with its expiry unchanged, also when
/// the write fails after the new file is in place. A Vault
/// transferred from another kernel keeps its passphrase: its stored key
/// envelope would no longer open it.
pub fn change_chariox_encrypted_vault_passphrase(
    path: impl AsRef<Path>,
    current_passphrase: &str,
    new_passphrase: &str,
    before_write: impl FnOnce(&VaultPasskeyVerifier) -> Result<(), DaemonError>,
) -> Result<Option<CharioxVaultUnlockStatus>, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    validate_passphrase(current_passphrase)?;
    validate_passphrase(new_passphrase)?;
    if has_transferred_vault_key_envelope(&path)? {
        return Err(secret_error(
            "this Chariox vault was transferred from another kernel; change its passphrase there"
                .to_string(),
        ));
    }
    let _write = vault_write_lock()?;
    if !path.exists() {
        return Err(secret_error(
            "there is no Chariox vault yet; unlocking it the first time sets its passphrase"
                .to_string(),
        ));
    }
    let file = read_vault_file(&path)?;
    let current_key = derive_key(current_passphrase, &file.kdf)?;
    let Ok(plaintext) = decrypt_vault_payload(&file, current_key.as_ref()) else {
        return Ok(None);
    };
    let kdf = VaultKdfConfig {
        salt: base64_encode(&random_bytes::<SALT_LEN>()),
        ..file.kdf
    };
    let new_key = derive_key(new_passphrase, &kdf)?;
    before_write(&VaultPasskeyVerifier::for_key(
        kdf.clone(),
        new_key.as_ref(),
    ))?;
    let written = write_vault_file(
        &path,
        new_key.as_ref(),
        &plaintext,
        kdf.clone(),
        // Owner passphrase rotation explicitly ends any pending managed-context seed import's
        // reopen and whole-file rollback ownership so a later terminal import rollback never
        // unlinks or reopens the rekeyed Vault.
        None,
        None,
    );
    // A write can fail after its rename, at the directory sync. The new file
    // is in use all the same, so the unlocked key follows it. If the file
    // cannot be read, the vault locks rather than keep a key that may not fit.
    if written.is_err() {
        match read_vault_file(&path) {
            Ok(file) if file.kdf == kdf => {}
            Ok(_) => return written.map(|()| None),
            Err(_) => {
                lock_chariox_encrypted_vault(&path)?;
                return written.map(|()| None);
            }
        }
    }
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    let (expires_at_ms, single_use) = match unlocked.get_mut(&path) {
        Some(vault) if !vault.is_expired(now_ms) => {
            vault.key = new_key;
            (Some(vault.expires_at_ms), vault.single_use)
        }
        Some(vault) => {
            let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
            unlocked.remove(&path);
            record_vault_locked(&path, VaultLockReason::TtlExpired { expired_at_ms });
            (None, false)
        }
        None => (None, false),
    };
    let locked = if expires_at_ms.is_some() {
        None
    } else {
        chariox_vault_locked_state_under_lock(&mut unlocked, &path)
    };
    written.map_err(|error| {
        secret_error(format!(
            "the Chariox vault passphrase was changed, but the change may not survive a crash: {error}"
        ))
    })?;
    clear_vault_unlock_at_start(&path)?;
    Ok(Some(CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        locked,
        path,
        unlocked: expires_at_ms.is_some(),
        expires_at_ms: expires_at_ms.flatten(),
        single_use,
        unlock_at_start: false,
    }))
}

pub fn extend_chariox_encrypted_vault(
    path: impl AsRef<Path>,
    lease: VaultUnlockLease,
) -> Result<CharioxVaultUnlockStatus, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    if let Some(expired_at_ms) = unlocked
        .get(&path)
        .filter(|vault| vault.is_expired(now_ms))
        .map(|vault| vault.expires_at_ms.unwrap_or(now_ms))
    {
        // MP-11 F1: removal drops/zeroizes the cached key under this same mutex.
        unlocked.remove(&path);
        record_vault_locked(&path, VaultLockReason::TtlExpired { expired_at_ms });
        return Err(vault_locked_error(&path));
    }
    let vault = unlocked
        .get_mut(&path)
        .ok_or_else(|| vault_locked_error(&path))?;
    vault.expires_at_ms = match lease {
        VaultUnlockLease::Operation => Some(now_ms),
        VaultUnlockLease::SingleUse => Some(now_ms + SINGLE_USE_UNLOCK_MS),
        VaultUnlockLease::TtlMinutes(minutes) => Some(now_ms + minutes.saturating_mul(60_000)),
        VaultUnlockLease::KernelShutdown => None,
    };
    vault.single_use = lease == VaultUnlockLease::SingleUse;
    vault.held_by = None;
    if vault.single_use {
        vault.relock_when_claims_empty = true;
    } else {
        vault.relock_when_claims_empty = false;
        vault.active_claims.clear();
    }
    let expires_at_ms = vault.expires_at_ms;
    let single_use = vault.single_use;
    record_vault_unlocked(&path, now_ms, expires_at_ms);
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlocked",
        serde_json::json!({
            "transition": "extended",
            "path": path.display().to_string(),
            "expires_at_ms": expires_at_ms,
            "single_use": single_use,
        }),
    );
    let unlock_at_start = vault_unlock_at_start_enabled(&path);
    Ok(CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        locked: None,
        path,
        unlocked: true,
        expires_at_ms,
        single_use,
        unlock_at_start,
    })
}

/// Keeps an open unlock alive until `until_ms` without changing what kind of unlock it is. A
/// shorter or absent expiry is left alone; a locked Vault stays locked.
pub fn hold_chariox_vault_unlock_until(
    path: impl AsRef<Path>,
    until_ms: u64,
) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    if let Some(vault) = unlocked
        .get_mut(&path)
        .filter(|vault| !vault.is_expired(now_ms))
    {
        if let Some(expires_at_ms) = vault.expires_at_ms.as_mut() {
            let extended = (*expires_at_ms).max(until_ms);
            if extended != *expires_at_ms {
                *expires_at_ms = extended;
                record_vault_unlocked(&path, now_ms, Some(extended));
            }
        }
    }
    Ok(())
}

/// Whether the Vault is open on the owner client's single-use unlock, which
/// the next credential operation uses up.
pub fn chariox_vault_single_use_unlocked(path: impl AsRef<Path>) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    Ok(unlocked
        .get(&path)
        .is_some_and(|vault| vault.single_use && !vault.is_expired(now_ms)))
}

/// Result of atomically inspecting/claiming an existing Vault unlock under the unlock mutex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultGuardClaim {
    /// Claimed a single-use unlock with this monotonic generation; dropping the guard must relock
    /// if this generation is still active.
    SingleUse(u64),
    /// Observed a timed or kernel-shutdown unlock with this monotonic generation; dropping the
    /// guard does not relock, but reuse must revalidate that this generation is still active.
    TimedOrPersistent(u64),
    /// Held exclusively by another operation's single-use claim.
    HeldForAnother,
    /// Not currently unlocked (or expired).
    Locked,
}

/// Atomically claims a single-use unlock or observes an existing timed/persistent unlock and its
/// monotonic generation under the unlock mutex.
pub fn claim_chariox_vault_unlock_for_guard(
    path: impl AsRef<Path>,
    holder: &str,
) -> Result<VaultGuardClaim, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    match unlocked.get_mut(&path) {
        Some(vault) if vault.is_expired(now_ms) => {
            let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
            unlocked.remove(&path);
            record_vault_locked(&path, VaultLockReason::TtlExpired { expired_at_ms });
            Ok(VaultGuardClaim::Locked)
        }
        Some(vault) => {
            if std::mem::take(&mut vault.single_use) {
                vault.held_by = Some(holder.to_owned());
                vault
                    .active_claims
                    .insert(vault.generation, holder.to_owned());
                vault.relock_when_claims_empty = true;
                Ok(VaultGuardClaim::SingleUse(vault.generation))
            } else if vault.relock_when_claims_empty && !vault.active_claims.is_empty() {
                if vault
                    .active_claims
                    .values()
                    .any(|held_by| held_by == holder)
                {
                    Ok(VaultGuardClaim::TimedOrPersistent(vault.generation))
                } else {
                    Ok(VaultGuardClaim::HeldForAnother)
                }
            } else if vault
                .held_by
                .as_deref()
                .is_some_and(|held_by| held_by != holder)
            {
                Ok(VaultGuardClaim::HeldForAnother)
            } else {
                Ok(VaultGuardClaim::TimedOrPersistent(vault.generation))
            }
        }
        None => Ok(VaultGuardClaim::Locked),
    }
}

/// Transfer relocking to the operation guard once, returning the claimed unlock generation
/// atomically under the unlock mutex. Nested Vault use within that operation must not close
/// the Vault before the outer operation ends. `holder` names who took it: only its own uses
/// may share the open Vault.
#[cfg(any(test, feature = "test-support"))]
pub fn take_chariox_vault_single_use_unlock(
    path: impl AsRef<Path>,
    holder: &str,
) -> Result<Option<u64>, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    Ok(unlocked.get_mut(&path).and_then(|vault| {
        let taken = !vault.is_expired(now_ms) && std::mem::take(&mut vault.single_use);
        if taken {
            vault.held_by = Some(holder.to_owned());
            vault
                .active_claims
                .insert(vault.generation, holder.to_owned());
            vault.relock_when_claims_empty = true;
            Some(vault.generation)
        } else {
            None
        }
    }))
}

/// Whether the Vault is open only for the operation of another holder than `holder` (any
/// holder when `None`) that took its single-use unlock, so this use may not use it.
pub fn chariox_vault_held_for_another(
    path: impl AsRef<Path>,
    holder: Option<&str>,
) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    Ok(unlocked.get(&path).is_some_and(|vault| {
        !vault.is_expired(now_ms)
            && ((vault.relock_when_claims_empty
                && !vault.active_claims.is_empty()
                && !holder.is_some_and(|h| vault.active_claims.values().any(|v| v == h)))
                || vault
                    .held_by
                    .as_deref()
                    .is_some_and(|held_by| Some(held_by) != holder))
    }))
}

pub fn process_memory_vault_status(_path: impl AsRef<Path>) -> CharioxVaultUnlockStatus {
    CharioxVaultUnlockStatus {
        path: PathBuf::new(),
        unlocked: true,
        awaiting_passphrase: false,
        locked: None,
        expires_at_ms: None,
        single_use: false,
        unlock_at_start: false,
    }
}

/// Atomically inspects the live unlock status and whether the current lease is scoped to a
/// single-use operation (unclaimed or actively claimed by a single-use guard).
pub fn chariox_encrypted_vault_unlock_snapshot(
    path: impl AsRef<Path>,
) -> Result<(CharioxVaultUnlockStatus, bool), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    let (is_unlocked, expires_at_ms, single_use, single_use_scoped) = match unlocked.get(&path) {
        Some(vault) if !vault.is_expired(now_ms) => (
            true,
            vault.expires_at_ms,
            vault.single_use,
            vault.single_use || vault.relock_when_claims_empty || vault.held_by.is_some(),
        ),
        Some(vault) => {
            let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
            unlocked.remove(&path);
            record_vault_locked(&path, VaultLockReason::TtlExpired { expired_at_ms });
            (false, None, false, false)
        }
        None => (false, None, false, false),
    };
    let unlock_at_start = vault_unlock_at_start_enabled(&path);
    let locked = if is_unlocked {
        None
    } else {
        chariox_vault_locked_state_under_lock(&mut unlocked, &path)
    };
    Ok((
        CharioxVaultUnlockStatus {
            awaiting_passphrase: !path.exists(),
            locked,
            path,
            unlocked: is_unlocked,
            expires_at_ms,
            single_use,
            unlock_at_start,
        },
        single_use_scoped,
    ))
}

pub fn chariox_encrypted_vault_status(
    path: impl AsRef<Path>,
) -> Result<CharioxVaultUnlockStatus, DaemonError> {
    chariox_encrypted_vault_unlock_snapshot(path).map(|(status, _)| status)
}

/// The live unlocks as bytes for a hot reload to carry into the next program
/// through memory only: per Vault its path, key, expiry and single-use flag.
/// Expiry is an absolute time, so the lease keeps running instead of starting
/// over. Expired unlocks are left out.
#[cfg(unix)]
pub fn hand_over_vault_unlocks() -> Result<Zeroizing<Vec<u8>>, DaemonError> {
    use std::os::unix::ffi::OsStrExt;
    let now_ms = crate::session::unix_epoch_ms();
    let unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let mut body = Zeroizing::new(Vec::new());
    let mut carried = 0usize;
    let mut expired_dropped = 0usize;
    for (path, vault) in unlocked.iter() {
        if vault.is_expired(now_ms) {
            let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
            record_vault_locked(path, VaultLockReason::TtlExpired { expired_at_ms });
            expired_dropped += 1;
            continue;
        }
        carried += 1;
        let path = path.as_os_str().as_bytes();
        body.extend_from_slice(&(path.len() as u32).to_be_bytes());
        body.extend_from_slice(path);
        body.extend_from_slice(vault.key.as_ref());
        body.extend_from_slice(&vault.expires_at_ms.unwrap_or(u64::MAX).to_be_bytes());
        // Preserve single-use semantics even when an active operation already claimed
        // `vault.single_use` into `active_claims` + `relock_when_claims_empty` (e.g. a waiting
        // blocking secret card handed over across hot reload).
        body.push(u8::from(vault.single_use || vault.relock_when_claims_empty));
    }
    if carried > 0 || expired_dropped > 0 {
        crate::logging::info_with_fields(
            "credential_vault",
            "Chariox vault unlock hand-over for hot reload",
            serde_json::json!({
                "transition": "hand_over",
                "carried": carried,
                "expired_dropped": expired_dropped,
            }),
        );
    }
    Ok(body)
}

/// Restores the unlocks `hand_over_vault_unlocks` wrote; returns how many.
/// A body that does not parse restores none.
#[cfg(unix)]
pub fn adopt_vault_unlocks(body: &[u8]) -> Result<usize, DaemonError> {
    use std::os::unix::ffi::OsStrExt;
    fn take<'a>(rest: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        let (head, tail) = rest.split_at_checked(len)?;
        *rest = tail;
        Some(head)
    }
    let malformed = || secret_error("the handed-over Vault unlocks are malformed".to_string());
    let mut rest = body;
    let mut adopted = Vec::new();
    while !rest.is_empty() {
        let path_len = u32::from_be_bytes(
            take(&mut rest, 4)
                .ok_or_else(malformed)?
                .try_into()
                .map_err(|_| malformed())?,
        ) as usize;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(
            take(&mut rest, path_len).ok_or_else(malformed)?,
        ));
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(take(&mut rest, KEY_LEN).ok_or_else(malformed)?);
        let expires_at_ms = u64::from_be_bytes(
            take(&mut rest, 8)
                .ok_or_else(malformed)?
                .try_into()
                .map_err(|_| malformed())?,
        );
        let single_use = match take(&mut rest, 1).ok_or_else(malformed)? {
            [0] => false,
            [1] => true,
            _ => return Err(malformed()),
        };
        adopted.push((
            path,
            UnlockedVault::new(
                key,
                (expires_at_ms != u64::MAX).then_some(expires_at_ms),
                single_use,
            ),
        ));
    }
    let count = adopted.len();
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let now_ms = crate::session::unix_epoch_ms();
    for (path, vault) in &adopted {
        record_vault_unlocked(path, now_ms, vault.expires_at_ms);
        crate::logging::info_with_fields(
            "credential_vault",
            "Chariox vault unlock restored after hot reload",
            serde_json::json!({
                "transition": "restored",
                "path": path.display().to_string(),
                "expires_at_ms": vault.expires_at_ms,
                "single_use": vault.single_use,
            }),
        );
    }
    unlocked.extend(adopted);
    Ok(count)
}

pub fn clear_chariox_encrypted_vault_unlock(path: impl AsRef<Path>) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    unlocked.remove(&path);
    if let Ok(mut reasons) = vault_lock_reasons().lock() {
        reasons.remove(&path);
    }
    Ok(())
}

pub fn export_transferred_vault_snapshot(
    path: impl AsRef<Path>,
    context_id: &str,
    source_kernel_id: &str,
    source_private_key: &str,
    target_kernel_id: &str,
    target_public_key: &str,
) -> Result<TransferredVaultSnapshot, DaemonError> {
    export_transferred_vault_snapshot_filtered(
        path,
        context_id,
        source_kernel_id,
        source_private_key,
        target_kernel_id,
        target_public_key,
        None,
    )
}

/// Exports a sealed Vault snapshot for a managed-context transfer. Personal
/// App identities always stay on the computer that created them. When
/// `allowed_claude_credential_ids` is `Some(allowed)`, any Claude provider-account
/// setup-token secret (`provider-account-claude-*`) whose key is not in `allowed` is
/// stripped from the transferred Vault plaintext before sealing, so leaving Claude out
/// of a managed machine also keeps Claude tokens out of a whole-Vault copy.
pub fn export_transferred_vault_snapshot_filtered(
    path: impl AsRef<Path>,
    context_id: &str,
    source_kernel_id: &str,
    source_private_key: &str,
    target_kernel_id: &str,
    target_public_key: &str,
    allowed_claude_credential_ids: Option<&std::collections::BTreeSet<String>>,
) -> Result<TransferredVaultSnapshot, DaemonError> {
    validate_transfer_binding(context_id, "context id")?;
    validate_transfer_binding(source_kernel_id, "source kernel id")?;
    validate_transfer_binding(target_kernel_id, "target kernel id")?;
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let _read = vault_read_lock()?;
    let mut vault_bytes = read_bounded_regular_file(&path, MAX_TRANSFERRED_VAULT_BYTES)?;
    let vault_file = serde_json::from_slice::<EncryptedVaultFile>(&vault_bytes)
        .map_err(|error| secret_error(format!("failed to parse Chariox vault: {error}")))?;
    validate_vault_file(&vault_file)?;
    let vault_key = unlocked_vault_key(&path)?;
    let mut plaintext = decrypt_vault_payload(&vault_file, vault_key.as_ref())?;
    if allowed_claude_credential_ids.is_some()
        || plaintext.secrets.contains_key(super::PERSONAL_APP_SERVICE)
    {
        let mut removed = false;
        plaintext.secrets.retain(|service, service_secrets| {
            if service == super::PERSONAL_APP_SERVICE {
                for value in service_secrets.values_mut() {
                    zeroize::Zeroize::zeroize(value);
                }
                removed = true;
                return false;
            }
            let Some(allowed) = allowed_claude_credential_ids else {
                return true;
            };
            let before = service_secrets.len();
            service_secrets.retain(|key, _| {
                !key.starts_with("provider-account-claude-") || allowed.contains(key)
            });
            if service_secrets.len() != before {
                removed = true;
            }
            !service_secrets.is_empty()
        });
        if removed {
            let nonce = random_bytes::<NONCE_LEN>();
            let cipher = Aes256Gcm::new_from_slice(vault_key.as_ref()).map_err(|error| {
                secret_error(format!(
                    "failed to initialize Chariox vault cipher: {error}"
                ))
            })?;
            let plaintext_bytes =
                zeroize::Zeroizing::new(serde_json::to_vec(&plaintext).map_err(|error| {
                    secret_error(format!(
                        "failed to serialize filtered Chariox vault plaintext: {error}"
                    ))
                })?);
            if plaintext_bytes.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES - AUTH_TAG_LEN as u64 {
                return Err(secret_error(
                    "Chariox Vault ciphertext exceeds its size limit".to_string(),
                ));
            }
            let ciphertext = cipher
                .encrypt(Nonce::from_slice(&nonce), plaintext_bytes.as_slice())
                .map_err(|error| {
                    secret_error(format!("failed to encrypt filtered Chariox vault: {error}"))
                })?;
            let filtered_file = EncryptedVaultFile {
                version: vault_file.version,
                kdf: vault_file.kdf,
                cipher: vault_file.cipher,
                nonce: base64_encode(&nonce),
                ciphertext: base64_encode(&ciphertext),
                publication_id: vault_file.publication_id,
                seed_rollback_deletable: vault_file.seed_rollback_deletable,
            };
            vault_bytes = serde_json::to_vec_pretty(&filtered_file).map_err(|error| {
                secret_error(format!(
                    "failed to serialize filtered Chariox vault: {error}"
                ))
            })?;
            if vault_bytes.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES {
                return Err(secret_error(
                    "Chariox Vault file exceeds its size limit".to_string(),
                ));
            }
        }
    }

    let source_public_key = relay_crypto::public_key_from_private_key_base64(source_private_key)?;
    let source_key_thumbprint = public_key_thumbprint(&source_public_key);
    let target_key_thumbprint = public_key_thumbprint(target_public_key);
    let vault_sha256 = sha256_hex(&vault_bytes);
    let aad = transferred_vault_aad(
        context_id,
        source_kernel_id,
        &source_key_thumbprint,
        target_kernel_id,
        &target_key_thumbprint,
        &vault_sha256,
    );
    let sealed_unlock_key = relay_crypto::encrypt_payload_for_peer_bound(
        source_private_key,
        target_public_key,
        TRANSFERRED_VAULT_KEY_PURPOSE,
        &aad,
        vault_key.as_ref(),
    )?;
    Ok(TransferredVaultSnapshot {
        schema_version: TRANSFERRED_VAULT_SCHEMA_VERSION,
        context_id: context_id.to_string(),
        source_kernel_id: source_kernel_id.to_string(),
        source_key_thumbprint,
        target_kernel_id: target_kernel_id.to_string(),
        target_key_thumbprint,
        vault_sha256,
        vault_size_bytes: vault_bytes.len() as u64,
        vault_file_base64: base64_encode(&vault_bytes),
        sealed_unlock_key,
    })
}

pub fn install_transferred_vault_snapshot(
    path: impl AsRef<Path>,
    snapshot: &TransferredVaultSnapshot,
    expected_source: &TransferredVaultSourceBinding,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<(), DaemonError> {
    validate_transferred_vault_snapshot(
        snapshot,
        Some(expected_source),
        target_kernel_id,
        target_private_key,
    )?;
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let vault_bytes = decode_transferred_vault_bytes(snapshot)?;
    let key = unseal_transferred_vault_key(
        snapshot.schema_version,
        &snapshot.context_id,
        &snapshot.source_kernel_id,
        &snapshot.source_key_thumbprint,
        &snapshot.target_kernel_id,
        &snapshot.target_key_thumbprint,
        &snapshot.vault_sha256,
        &snapshot.sealed_unlock_key,
        target_private_key,
        TRANSFERRED_VAULT_KEY_PURPOSE,
    )?;
    validate_transferred_vault_plaintext(&vault_bytes, key.as_ref())?;
    let target_public_key = relay_crypto::public_key_from_private_key_base64(target_private_key)?;
    let target_sealed_unlock_key = relay_crypto::encrypt_payload_for_peer_bound(
        target_private_key,
        &target_public_key,
        STORED_VAULT_KEY_PURPOSE,
        &transferred_vault_aad(
            &snapshot.context_id,
            &snapshot.source_kernel_id,
            &snapshot.source_key_thumbprint,
            &snapshot.target_kernel_id,
            &snapshot.target_key_thumbprint,
            &snapshot.vault_sha256,
        ),
        key.as_ref(),
    )?;
    let envelope = TransferredVaultKeyEnvelope {
        schema_version: snapshot.schema_version,
        context_id: snapshot.context_id.clone(),
        source_kernel_id: snapshot.source_kernel_id.clone(),
        source_key_thumbprint: snapshot.source_key_thumbprint.clone(),
        target_kernel_id: snapshot.target_kernel_id.clone(),
        target_key_thumbprint: snapshot.target_key_thumbprint.clone(),
        vault_sha256: snapshot.vault_sha256.clone(),
        target_sealed_unlock_key,
    };
    let envelope_bytes = serde_json::to_vec(&envelope).map_err(|error| {
        secret_error(format!(
            "failed to serialize transferred Vault key envelope: {error}"
        ))
    })?;
    if envelope_bytes.len() as u64 > MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES {
        return Err(secret_error(
            "transferred Vault key envelope exceeds its size limit".to_string(),
        ));
    }
    let envelope_path = transferred_vault_envelope_path(&path, target_kernel_id);
    cleanup_private_staging(&path, target_kernel_id)?;
    cleanup_private_staging(&envelope_path, target_kernel_id)?;
    ensure_vault_destination_compatible(&path, &vault_bytes, &snapshot.vault_sha256)?;
    ensure_envelope_destination_compatible(&envelope_path, &envelope_bytes)?;
    install_vault_bytes_no_clobber(
        &path,
        &vault_bytes,
        &snapshot.vault_sha256,
        target_kernel_id,
    )?;
    install_envelope_no_clobber(&envelope_path, &envelope_bytes, target_kernel_id)?;
    remember_transferred_vault_key(path, key)
}

pub fn validate_transferred_vault_snapshot_for_export(
    snapshot: &TransferredVaultSnapshot,
    expected_source: &TransferredVaultSourceBinding,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
) -> Result<(), DaemonError> {
    if snapshot.schema_version != TRANSFERRED_VAULT_SCHEMA_VERSION {
        return Err(secret_error(format!(
            "unsupported transferred Vault snapshot version {}",
            snapshot.schema_version
        )));
    }
    validate_transfer_binding(&snapshot.context_id, "context id")?;
    validate_transfer_binding(&snapshot.source_kernel_id, "source kernel id")?;
    validate_transfer_binding(&snapshot.target_kernel_id, "target kernel id")?;
    validate_transfer_binding(&expected_source.context_id, "expected context id")?;
    validate_transfer_binding(
        &expected_source.source_kernel_id,
        "expected source kernel id",
    )?;
    validate_sha256(
        &expected_source.source_key_thumbprint,
        "expected source key thumbprint",
    )?;
    validate_sha256(target_key_thumbprint, "expected target key thumbprint")?;
    if snapshot.context_id != expected_source.context_id
        || snapshot.source_kernel_id != expected_source.source_kernel_id
        || snapshot.source_key_thumbprint != expected_source.source_key_thumbprint
    {
        return Err(secret_error(
            "transferred Vault source or context binding does not match".to_string(),
        ));
    }
    if snapshot.target_kernel_id != target_kernel_id {
        return Err(secret_error(
            "transferred Vault target kernel does not match".to_string(),
        ));
    }
    if snapshot.target_key_thumbprint != target_key_thumbprint {
        return Err(secret_error(
            "transferred Vault target key does not match".to_string(),
        ));
    }
    validate_sha256(&snapshot.source_key_thumbprint, "source key thumbprint")?;
    validate_sha256(&snapshot.target_key_thumbprint, "target key thumbprint")?;
    validate_sha256(&snapshot.vault_sha256, "Vault digest")?;
    relay_crypto::validate_encrypted_payload_shape(
        &snapshot.sealed_unlock_key,
        MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES
            .saturating_mul(3)
            .saturating_div(4) as usize,
    )?;
    let sealed_bytes = serde_json::to_vec(&snapshot.sealed_unlock_key).map_err(|error| {
        secret_error(format!(
            "failed to validate transferred Vault key envelope: {error}"
        ))
    })?;
    if sealed_bytes.len() as u64 > MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES {
        return Err(secret_error(
            "transferred Vault key envelope exceeds its size limit".to_string(),
        ));
    }
    if public_key_thumbprint(&snapshot.sealed_unlock_key.sender_public_key)
        != snapshot.source_key_thumbprint
    {
        return Err(secret_error(
            "transferred Vault source key does not match its sealed key".to_string(),
        ));
    }
    if snapshot.vault_size_bytes == 0 || snapshot.vault_size_bytes > MAX_TRANSFERRED_VAULT_BYTES {
        return Err(secret_error(
            "transferred Vault size is invalid".to_string(),
        ));
    }
    let vault_bytes = decode_transferred_vault_bytes(snapshot)?;
    let vault_file =
        serde_json::from_slice::<EncryptedVaultFile>(&vault_bytes).map_err(|error| {
            secret_error(format!(
                "failed to parse transferred Chariox Vault file: {error}"
            ))
        })?;
    validate_vault_file(&vault_file)
}

pub fn restore_transferred_vault_unlock(
    path: impl AsRef<Path>,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<bool, DaemonError> {
    restore_transferred_vault_unlock_bound(
        path.as_ref(),
        None,
        target_kernel_id,
        target_private_key,
    )
}

pub fn validate_installed_transferred_vault(
    path: impl AsRef<Path>,
    expected_source: &TransferredVaultSourceBinding,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<(), DaemonError> {
    if !restore_transferred_vault_unlock_bound(
        path.as_ref(),
        Some(expected_source),
        target_kernel_id,
        target_private_key,
    )? {
        return Err(secret_error(
            "transferred Vault key envelope is missing".to_string(),
        ));
    }
    Ok(())
}

pub fn remove_installed_transferred_vault(
    path: impl AsRef<Path>,
    expected_source: &TransferredVaultSourceBinding,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<(), DaemonError> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let envelope_path = transferred_vault_envelope_path(&path, target_kernel_id);
    let vault_exists = path.try_exists().map_err(|error| {
        secret_error(format!(
            "failed to inspect transferred Vault during rollback: {error}"
        ))
    })?;
    let envelope_exists = envelope_path.try_exists().map_err(|error| {
        secret_error(format!(
            "failed to inspect transferred Vault envelope during rollback: {error}"
        ))
    })?;
    if !vault_exists && !envelope_exists {
        unlocked_vaults()
            .lock()
            .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?
            .remove(&path);
        return Ok(());
    }
    if !vault_exists || !envelope_exists {
        return Err(secret_error(
            "transferred Vault rollback found incomplete installed material".to_string(),
        ));
    }
    validate_installed_transferred_vault(
        &path,
        expected_source,
        target_kernel_id,
        target_private_key,
    )?;
    remove_transferred_vault_file(&envelope_path, "Vault key envelope")?;
    remove_transferred_vault_file(&path, "Vault")?;
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    unlocked.remove(&path);
    remove_vault_lock_state(&path);
    drop(unlocked);
    sync_vault_parent_dir(&path)
}

fn restore_transferred_vault_unlock_bound(
    path: &Path,
    expected_source: Option<&TransferredVaultSourceBinding>,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<bool, DaemonError> {
    let path = normalize_vault_path(path.to_path_buf());
    let envelope_path = transferred_vault_envelope_path(&path, target_kernel_id);
    cleanup_private_staging(&path, target_kernel_id)?;
    cleanup_private_staging(&envelope_path, target_kernel_id)?;
    if !envelope_path.exists() {
        return Ok(false);
    }
    let envelope_bytes =
        read_bounded_regular_file(&envelope_path, MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES)?;
    let envelope = serde_json::from_slice::<TransferredVaultKeyEnvelope>(&envelope_bytes).map_err(
        |error| {
            secret_error(format!(
                "failed to parse transferred Vault key envelope: {error}"
            ))
        },
    )?;
    if expected_source.is_some_and(|expected| {
        envelope.context_id != expected.context_id
            || envelope.source_kernel_id != expected.source_kernel_id
            || envelope.source_key_thumbprint != expected.source_key_thumbprint
    }) {
        return Err(secret_error(
            "stored transferred Vault source or context binding does not match".to_string(),
        ));
    }
    validate_transfer_envelope(&envelope, target_kernel_id, target_private_key)?;
    let vault_bytes = read_bounded_regular_file(&path, MAX_TRANSFERRED_VAULT_BYTES)?;
    let key = unseal_transferred_vault_key(
        envelope.schema_version,
        &envelope.context_id,
        &envelope.source_kernel_id,
        &envelope.source_key_thumbprint,
        &envelope.target_kernel_id,
        &envelope.target_key_thumbprint,
        &envelope.vault_sha256,
        &envelope.target_sealed_unlock_key,
        target_private_key,
        STORED_VAULT_KEY_PURPOSE,
    )?;
    validate_transferred_vault_plaintext(&vault_bytes, key.as_ref())?;
    remember_transferred_vault_key(path, key)?;
    Ok(true)
}

pub fn is_chariox_vault_locked_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { operation, .. } if *operation == "credential_vault_locked"
    )
}

fn unlocked_vault_key(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>, DaemonError> {
    let path = normalize_vault_path(path.to_path_buf());
    let now_ms = crate::session::unix_epoch_ms();
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    match unlocked.get(&path) {
        Some(vault) if !vault.is_expired(now_ms) => Ok(vault.key.clone()),
        Some(vault) => {
            let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
            unlocked.remove(&path);
            record_vault_locked(&path, VaultLockReason::TtlExpired { expired_at_ms });
            Err(vault_locked_error(&path))
        }
        None => Err(vault_locked_error(&path)),
    }
}

fn read_vault_plaintext(path: &Path, key: &[u8]) -> Result<VaultPlaintext, DaemonError> {
    let file = read_vault_file(path)?;
    decrypt_vault_payload(&file, key)
}

thread_local! {
    static SEED_IMPORT_VAULT_WRITE_OWNER: std::cell::RefCell<Option<(PathBuf, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs managed-context seed-import Vault writes scoped to `(marker_path, owner_id)`.
/// Inside the Vault write lock, `write_vault_plaintext` preserves `seed_rollback_deletable`
/// ONLY when `owner_id` owns the on-disk seed marker matching the Vault file. Any ordinary
/// Vault write, separate import write, or unreadable marker clears `seed_rollback_deletable`
/// atomically in the same Vault file publication while keeping `publication_id` so the seed
/// creator retains reopen permission across restarts until Cloud completion or rekey/replacement.
pub fn with_seed_import_vault_writes<T>(
    marker_path: PathBuf,
    owner_id: &str,
    f: impl FnOnce() -> T,
) -> T {
    struct Reset(Option<(PathBuf, String)>);
    impl Drop for Reset {
        fn drop(&mut self) {
            SEED_IMPORT_VAULT_WRITE_OWNER.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let prev = SEED_IMPORT_VAULT_WRITE_OWNER.with(|slot| {
        slot.borrow_mut()
            .replace((marker_path, owner_id.to_owned()))
    });
    let _reset = Reset(prev);
    f()
}

fn write_vault_plaintext(
    path: &Path,
    key: &[u8],
    plaintext: &VaultPlaintext,
    kdf_profile: &VaultKdfProfile,
) -> Result<(), DaemonError> {
    let seed_owner = SEED_IMPORT_VAULT_WRITE_OWNER.with(|slot| slot.borrow().clone());
    let (kdf, publication_id, seed_rollback_deletable) = if path.exists() {
        let existing = read_vault_file(path)?;
        // Fail-safe: if the marker cannot be read or decoded, or belongs to a different owner,
        // whole-file rollback deletion is atomically revoked inside this Vault publication while
        // `publication_id` stays intact for seed-bound reopen across restarts.
        let preserve_rollback_deletable =
            seed_owner.as_ref().is_some_and(|(marker_path, owner_id)| {
                key_seed::seed_marker_matches_publication(marker_path, owner_id, &existing)
            });
        (
            existing.kdf,
            existing.publication_id,
            if preserve_rollback_deletable {
                existing.seed_rollback_deletable
            } else {
                None
            },
        )
    } else {
        (kdf_profile.new_kdf_config(), None, None)
    };
    write_vault_file(
        path,
        key,
        plaintext,
        kdf,
        publication_id,
        seed_rollback_deletable,
    )
}

fn read_vault_file(path: &Path) -> Result<EncryptedVaultFile, DaemonError> {
    let bytes = fs::read(path).map_err(|error| {
        secret_error(format!(
            "failed to read Chariox vault `{}`: {error}",
            path.display()
        ))
    })?;
    let file = serde_json::from_slice::<EncryptedVaultFile>(&bytes).map_err(|error| {
        secret_error(format!(
            "failed to parse Chariox vault `{}`: {error}",
            path.display()
        ))
    })?;
    validate_vault_file(&file)?;
    Ok(file)
}

fn write_vault_file(
    path: &Path,
    key: &[u8],
    plaintext: &VaultPlaintext,
    kdf: VaultKdfConfig,
    publication_id: Option<String>,
    seed_rollback_deletable: Option<bool>,
) -> Result<(), DaemonError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            secret_error(format!(
                "failed to create Chariox vault directory `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    let nonce = random_bytes::<NONCE_LEN>();
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|error| {
        secret_error(format!(
            "failed to initialize Chariox vault cipher: {error}"
        ))
    })?;
    let plaintext_bytes = serde_json::to_vec(plaintext).map_err(|error| {
        secret_error(format!(
            "failed to serialize Chariox vault plaintext: {error}"
        ))
    })?;
    // MP-08/MP-11: refuse growth before replacing the owner's Vault; a file the
    // readers reject cannot be recovered afterwards. Cheap early check first.
    if plaintext_bytes.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES - AUTH_TAG_LEN as u64 {
        return Err(secret_error(
            "Chariox Vault ciphertext exceeds its size limit".to_string(),
        ));
    }
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext_bytes.as_slice())
        .map_err(|error| secret_error(format!("failed to encrypt Chariox vault: {error}")))?;
    let file = EncryptedVaultFile {
        version: VAULT_FILE_VERSION,
        kdf,
        cipher: VAULT_CIPHER.to_string(),
        nonce: base64_encode(&nonce),
        ciphertext: base64_encode(&ciphertext),
        publication_id,
        seed_rollback_deletable,
    };
    let serialized = serde_json::to_vec_pretty(&file)
        .map_err(|error| secret_error(format!("failed to serialize Chariox vault: {error}")))?;
    // Same bound as Vault transfer reads, including JSON and base64 expansion.
    if serialized.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES {
        return Err(secret_error(
            "Chariox Vault file exceeds its size limit".to_string(),
        ));
    }
    let tmp_path = vault_temp_path(path);
    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|error| {
            secret_error(format!(
                "failed to create Chariox vault temp file `{}`: {error}",
                tmp_path.display()
            ))
        })?;
    set_vault_file_permissions(&tmp_file)?;
    tmp_file.write_all(&serialized).map_err(|error| {
        secret_error(format!(
            "failed to write Chariox vault temp file `{}`: {error}",
            tmp_path.display()
        ))
    })?;
    tmp_file.sync_all().map_err(|error| {
        secret_error(format!(
            "failed to sync Chariox vault temp file `{}`: {error}",
            tmp_path.display()
        ))
    })?;
    drop(tmp_file);
    fs::rename(&tmp_path, path).map_err(|error| {
        secret_error(format!(
            "failed to replace Chariox vault `{}`: {error}",
            path.display()
        ))
    })?;
    sync_vault_parent_dir(path)?;
    Ok(())
}

/// Makes the last replacement of the vault file at `path` durable, by syncing
/// its directory as every vault write does.
pub fn sync_chariox_encrypted_vault(path: impl AsRef<Path>) -> Result<(), DaemonError> {
    sync_vault_parent_dir(&normalize_vault_path(path.as_ref().to_path_buf()))
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAIL_NEXT_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes this thread's next vault directory sync fail; a vault write then
/// fails after its rename.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_vault_dir_sync_for_test() {
    FAIL_NEXT_DIR_SYNC.with(|fail| fail.set(true));
}

fn decrypt_vault_payload(
    file: &EncryptedVaultFile,
    key: &[u8],
) -> Result<VaultPlaintext, DaemonError> {
    validate_vault_file(file)?;
    let nonce = base64_decode_fixed::<NONCE_LEN>(&file.nonce, "nonce")?;
    let ciphertext = base64_decode(&file.ciphertext, "ciphertext")?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|error| {
        secret_error(format!(
            "failed to initialize Chariox vault cipher: {error}"
        ))
    })?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_slice())
        .map_err(|_| secret_error("failed to unlock Chariox vault; passphrase may be incorrect or the vault is corrupted".to_string()))?;
    serde_json::from_slice::<VaultPlaintext>(&plaintext)
        .map_err(|error| secret_error(format!("failed to decode Chariox vault plaintext: {error}")))
}

fn validate_vault_file(file: &EncryptedVaultFile) -> Result<(), DaemonError> {
    if file.version != VAULT_FILE_VERSION {
        return Err(secret_error(format!(
            "unsupported Chariox vault version {}",
            file.version
        )));
    }
    if file.cipher != VAULT_CIPHER {
        return Err(secret_error(format!(
            "unsupported Chariox vault cipher `{}`",
            file.cipher
        )));
    }
    if file.kdf.algorithm != VAULT_KDF {
        return Err(secret_error(format!(
            "unsupported Chariox vault KDF `{}`",
            file.kdf.algorithm
        )));
    }
    base64_decode_fixed::<SALT_LEN>(&file.kdf.salt, "salt")?;
    base64_decode_fixed::<NONCE_LEN>(&file.nonce, "nonce")?;
    if file.kdf.memory_kib == 0
        || file.kdf.memory_kib > MAX_VAULT_KDF_MEMORY_KIB
        || file.kdf.iterations == 0
        || file.kdf.iterations > MAX_VAULT_KDF_ITERATIONS
        || file.kdf.parallelism == 0
        || file.kdf.parallelism > MAX_VAULT_KDF_PARALLELISM
    {
        return Err(secret_error(
            "Chariox Vault KDF parameters exceed their safe profile".to_string(),
        ));
    }
    Params::new(
        file.kdf.memory_kib,
        file.kdf.iterations,
        file.kdf.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|error| secret_error(format!("invalid Chariox Vault KDF params: {error}")))?;
    let maximum_encoded_ciphertext = MAX_TRANSFERRED_VAULT_BYTES
        .saturating_add(2)
        .saturating_div(3)
        .saturating_mul(4);
    if file.ciphertext.len() as u64 > maximum_encoded_ciphertext {
        return Err(secret_error(
            "Chariox Vault ciphertext encoding exceeds its size limit".to_string(),
        ));
    }
    let ciphertext = base64_decode(&file.ciphertext, "ciphertext")?;
    if ciphertext.len() < AUTH_TAG_LEN || ciphertext.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES {
        return Err(secret_error(
            "Chariox Vault ciphertext size is invalid".to_string(),
        ));
    }
    Ok(())
}

fn derive_key(
    passphrase: &str,
    kdf: &VaultKdfConfig,
) -> Result<Zeroizing<[u8; KEY_LEN]>, DaemonError> {
    let salt = base64_decode(&kdf.salt, "salt")?;
    let params = Params::new(
        kdf.memory_kib,
        kdf.iterations,
        kdf.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|error| secret_error(format!("invalid Chariox vault KDF params: {error}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0_u8; KEY_LEN]);
    argon2
        .hash_password_into(passphrase.as_bytes(), &salt, key.as_mut())
        .map_err(|error| secret_error(format!("failed to derive Chariox vault key: {error}")))?;
    Ok(key)
}

fn validate_transferred_vault_snapshot(
    snapshot: &TransferredVaultSnapshot,
    expected_source: Option<&TransferredVaultSourceBinding>,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<(), DaemonError> {
    let target_public_key = relay_crypto::public_key_from_private_key_base64(target_private_key)?;
    let target_key_thumbprint = public_key_thumbprint(&target_public_key);
    let source = expected_source
        .cloned()
        .unwrap_or(TransferredVaultSourceBinding {
            context_id: snapshot.context_id.clone(),
            source_kernel_id: snapshot.source_kernel_id.clone(),
            source_key_thumbprint: snapshot.source_key_thumbprint.clone(),
        });
    validate_transferred_vault_snapshot_for_export(
        snapshot,
        &source,
        target_kernel_id,
        &target_key_thumbprint,
    )
}

fn validate_transfer_envelope(
    envelope: &TransferredVaultKeyEnvelope,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<(), DaemonError> {
    if envelope.schema_version != TRANSFERRED_VAULT_SCHEMA_VERSION {
        return Err(secret_error(format!(
            "unsupported transferred Vault key envelope version {}",
            envelope.schema_version
        )));
    }
    validate_transfer_binding(&envelope.context_id, "context id")?;
    validate_transfer_binding(&envelope.source_kernel_id, "source kernel id")?;
    validate_transfer_binding(&envelope.target_kernel_id, "target kernel id")?;
    validate_sha256(&envelope.source_key_thumbprint, "source key thumbprint")?;
    validate_sha256(&envelope.target_key_thumbprint, "target key thumbprint")?;
    validate_sha256(&envelope.vault_sha256, "Vault digest")?;
    if envelope.target_kernel_id != target_kernel_id {
        return Err(secret_error(
            "stored transferred Vault target kernel does not match".to_string(),
        ));
    }
    let target_public_key = relay_crypto::public_key_from_private_key_base64(target_private_key)?;
    if public_key_thumbprint(&target_public_key) != envelope.target_key_thumbprint
        || public_key_thumbprint(&envelope.target_sealed_unlock_key.sender_public_key)
            != envelope.target_key_thumbprint
    {
        return Err(secret_error(
            "stored transferred Vault target sealing key does not match".to_string(),
        ));
    }
    Ok(())
}

fn decode_transferred_vault_bytes(
    snapshot: &TransferredVaultSnapshot,
) -> Result<Vec<u8>, DaemonError> {
    let maximum_base64_bytes = MAX_TRANSFERRED_VAULT_BYTES
        .saturating_add(2)
        .saturating_div(3)
        .saturating_mul(4);
    if snapshot.vault_file_base64.len() as u64 > maximum_base64_bytes {
        return Err(secret_error(
            "transferred Vault encoding exceeds its size limit".to_string(),
        ));
    }
    let bytes = base64_decode(&snapshot.vault_file_base64, "transferred Vault file")?;
    if bytes.len() as u64 != snapshot.vault_size_bytes
        || bytes.len() as u64 > MAX_TRANSFERRED_VAULT_BYTES
    {
        return Err(secret_error(
            "transferred Vault bytes do not match the declared size".to_string(),
        ));
    }
    if sha256_hex(&bytes) != snapshot.vault_sha256 {
        return Err(secret_error(
            "transferred Vault bytes do not match the declared digest".to_string(),
        ));
    }
    Ok(bytes)
}

#[allow(clippy::too_many_arguments)]
fn unseal_transferred_vault_key(
    schema_version: u32,
    context_id: &str,
    source_kernel_id: &str,
    source_key_thumbprint: &str,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
    vault_sha256: &str,
    sealed_unlock_key: &chariox_relay::protocol::EncryptedRelayPayload,
    target_private_key: &str,
    purpose: &[u8],
) -> Result<Zeroizing<[u8; KEY_LEN]>, DaemonError> {
    if schema_version != TRANSFERRED_VAULT_SCHEMA_VERSION {
        return Err(secret_error(
            "unsupported transferred Vault key envelope version".to_string(),
        ));
    }
    let aad = transferred_vault_aad(
        context_id,
        source_kernel_id,
        source_key_thumbprint,
        target_kernel_id,
        target_key_thumbprint,
        vault_sha256,
    );
    let decrypted = relay_crypto::decrypt_payload_for_private_key_bound(
        target_private_key,
        sealed_unlock_key,
        purpose,
        &aad,
    )?;
    let plaintext = decrypted.plaintext;
    let key: [u8; KEY_LEN] = plaintext.as_slice().try_into().map_err(|_| {
        secret_error("transferred Vault unlock key has an invalid length".to_string())
    })?;
    Ok(Zeroizing::new(key))
}

fn transferred_vault_aad(
    context_id: &str,
    source_kernel_id: &str,
    source_key_thumbprint: &str,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
    vault_sha256: &str,
) -> Vec<u8> {
    [
        b"chariox-managed-context-vault-v1".as_slice(),
        context_id.as_bytes(),
        source_kernel_id.as_bytes(),
        source_key_thumbprint.as_bytes(),
        target_kernel_id.as_bytes(),
        target_key_thumbprint.as_bytes(),
        vault_sha256.as_bytes(),
    ]
    .join(&0)
}

fn validate_transferred_vault_plaintext(vault_bytes: &[u8], key: &[u8]) -> Result<(), DaemonError> {
    let file = serde_json::from_slice::<EncryptedVaultFile>(vault_bytes)
        .map_err(|error| secret_error(format!("failed to parse transferred Vault: {error}")))?;
    decrypt_vault_payload(&file, key).map(|_| ())
}

fn install_vault_bytes_no_clobber(
    path: &Path,
    vault_bytes: &[u8],
    expected_sha256: &str,
    target_kernel_id: &str,
) -> Result<(), DaemonError> {
    if ensure_vault_destination_compatible(path, vault_bytes, expected_sha256)? {
        return Ok(());
    }
    write_private_file_no_clobber(path, vault_bytes, target_kernel_id)
}

fn install_envelope_no_clobber(
    path: &Path,
    envelope_bytes: &[u8],
    target_kernel_id: &str,
) -> Result<(), DaemonError> {
    if ensure_envelope_destination_compatible(path, envelope_bytes)? {
        return Ok(());
    }
    write_private_file_no_clobber(path, envelope_bytes, target_kernel_id)
}

fn ensure_vault_destination_compatible(
    path: &Path,
    vault_bytes: &[u8],
    expected_sha256: &str,
) -> Result<bool, DaemonError> {
    if !path.exists() {
        return Ok(false);
    }
    let existing = read_bounded_regular_file(path, MAX_TRANSFERRED_VAULT_BYTES)?;
    if sha256_hex(&existing) == expected_sha256 && existing == vault_bytes {
        return Ok(true);
    }
    Err(secret_error(
        "refusing to replace an existing target Vault with transferred context".to_string(),
    ))
}

fn ensure_envelope_destination_compatible(
    path: &Path,
    envelope_bytes: &[u8],
) -> Result<bool, DaemonError> {
    if !path.exists() {
        return Ok(false);
    }
    let existing = read_bounded_regular_file(path, MAX_TRANSFERRED_VAULT_ENVELOPE_BYTES)?;
    if existing == envelope_bytes {
        return Ok(true);
    }
    Err(secret_error(
        "refusing to replace an existing transferred Vault key envelope".to_string(),
    ))
}

fn write_private_file_no_clobber(
    path: &Path,
    bytes: &[u8],
    target_kernel_id: &str,
) -> Result<(), DaemonError> {
    let parent = path
        .parent()
        .ok_or_else(|| secret_error("transferred Vault destination has no parent".to_string()))?;
    fs::create_dir_all(parent).map_err(|error| {
        secret_error(format!(
            "failed to create transferred Vault destination: {error}"
        ))
    })?;
    let temporary = private_staging_path(path, target_kernel_id)?;
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|error| {
            secret_error(format!(
                "failed to stage transferred Vault material: {error}"
            ))
        })?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|error| {
                secret_error(format!(
                    "failed to stage transferred Vault material: {error}"
                ))
            })?;
        fs::hard_link(&temporary, path).map_err(|error| {
            secret_error(format!(
                "failed to publish transferred Vault material: {error}"
            ))
        })?;
        #[cfg(unix)]
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| {
                let _ = fs::remove_file(path);
                secret_error(format!(
                    "failed to sync transferred Vault material: {error}"
                ))
            })?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn cleanup_private_staging(path: &Path, target_kernel_id: &str) -> Result<(), DaemonError> {
    let temporary = private_staging_path(path, target_kernel_id)?;
    let metadata = match fs::symlink_metadata(&temporary) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(secret_error(format!(
                "failed to inspect transferred Vault staging: {error}"
            )));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(secret_error(
            "transferred Vault staging must be a regular file".to_string(),
        ));
    }
    fs::remove_file(&temporary).map_err(|error| {
        secret_error(format!(
            "failed to remove transferred Vault staging: {error}"
        ))
    })
}

fn remove_transferred_vault_file(path: &Path, label: &str) -> Result<(), DaemonError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        secret_error(format!(
            "failed to inspect transferred {label} during rollback: {error}"
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(secret_error(format!(
            "transferred {label} rollback target is not a regular file"
        )));
    }
    fs::remove_file(path).map_err(|error| {
        secret_error(format!(
            "failed to remove transferred {label} during rollback: {error}"
        ))
    })
}

fn private_staging_path(path: &Path, target_kernel_id: &str) -> Result<PathBuf, DaemonError> {
    let parent = path
        .parent()
        .ok_or_else(|| secret_error("transferred Vault destination has no parent".to_string()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| secret_error("transferred Vault destination name is invalid".to_string()))?;
    let target_namespace = sha256_hex(target_kernel_id.as_bytes());
    Ok(parent.join(format!(
        ".{file_name}.managed-context-{target_namespace}.tmp"
    )))
}

fn remember_transferred_vault_key(
    path: PathBuf,
    key: Zeroizing<[u8; KEY_LEN]>,
) -> Result<(), DaemonError> {
    install_direct_unlocked_vault(path, key, None, false)
}

pub fn install_direct_unlocked_vault(
    path: PathBuf,
    key: Zeroizing<[u8; KEY_LEN]>,
    expires_at_ms: Option<u64>,
    single_use: bool,
) -> Result<(), DaemonError> {
    let now_ms = crate::session::unix_epoch_ms();
    let mut unlocked = unlocked_vaults()
        .lock()
        .map_err(|error| secret_error(format!("Chariox vault unlock state poisoned: {error}")))?;
    let was_unlocked = unlocked
        .get(&path)
        .is_some_and(|vault| !vault.is_expired(now_ms));
    record_vault_unlocked(&path, now_ms, expires_at_ms);
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlocked",
        serde_json::json!({
            "transition": if was_unlocked { "extended" } else { "unlocked" },
            "path": path.display().to_string(),
            "expires_at_ms": expires_at_ms,
            "single_use": single_use,
        }),
    );
    unlocked.insert(path, UnlockedVault::new(key, expires_at_ms, single_use));
    Ok(())
}

fn transferred_vault_envelope_path(path: &Path, target_kernel_id: &str) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("vault.json");
    let target_namespace = sha256_hex(target_kernel_id.as_bytes());
    path.with_file_name(format!(
        "{file_name}.managed-context-key-{target_namespace}.json"
    ))
}

fn read_bounded_regular_file(path: &Path, maximum_bytes: u64) -> Result<Vec<u8>, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|error| secret_error(format!("failed to open Chariox Vault material: {error}")))?;
    let metadata = file.metadata().map_err(|error| {
        secret_error(format!("failed to inspect Chariox Vault material: {error}"))
    })?;
    if !metadata.is_file() || metadata.len() > maximum_bytes {
        return Err(secret_error(
            "Chariox Vault material must be a bounded regular file".to_string(),
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| secret_error(format!("failed to read Chariox Vault material: {error}")))?;
    if bytes.len() as u64 > maximum_bytes {
        return Err(secret_error(
            "Chariox Vault material exceeds its size limit".to_string(),
        ));
    }
    Ok(bytes)
}

fn validate_transfer_binding(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(secret_error(format!(
            "transferred Vault {label} is invalid"
        )));
    }
    Ok(())
}

fn validate_sha256(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(secret_error(format!(
            "transferred Vault {label} is invalid"
        )));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Whether `name` is a file the Vault named `vault_name` keeps beside itself:
/// a transferred key envelope, a machine-sealed unlock-at-start envelope, its persisted lock state, or a write in progress.
pub fn is_vault_companion(vault_name: &str, name: &str) -> bool {
    let envelope = name
        .strip_prefix(vault_name)
        .and_then(|rest| rest.strip_prefix(".managed-context-key-"))
        .is_some_and(|rest| rest.ends_with(".json"));
    let unlock_at_start = name
        .strip_prefix(vault_name)
        .is_some_and(|rest| rest == unlock_at_start::UNLOCK_AT_START_SUFFIX);
    let lock_state = name
        .strip_prefix(vault_name)
        .is_some_and(|rest| rest == ".lock-state.json");
    let write = name
        .strip_prefix('.')
        .and_then(|rest| rest.strip_prefix(vault_name))
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|rest| rest.ends_with(".tmp"));
    envelope || unlock_at_start || lock_state || write
}

fn vault_temp_path(path: &Path) -> PathBuf {
    let mut suffix = [0_u8; 8];
    rand::thread_rng().fill_bytes(&mut suffix);
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("vault.json");
    path.with_file_name(format!(
        ".{file_name}.{}.tmp",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(suffix)
    ))
}

fn sync_vault_parent_dir(path: &Path) -> Result<(), DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_NEXT_DIR_SYNC.with(std::cell::Cell::take) {
        return Err(secret_error(
            "failed to sync Chariox vault directory (test)".to_string(),
        ));
    }
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| {
            secret_error(format!(
                "failed to sync Chariox vault directory `{}`: {error}",
                parent.display()
            ))
        })
}

#[cfg(unix)]
fn set_vault_file_permissions(file: &File) -> Result<(), DaemonError> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| secret_error(format!("failed to set Chariox vault permissions: {error}")))
}

#[cfg(not(unix))]
fn set_vault_file_permissions(_file: &File) -> Result<(), DaemonError> {
    Ok(())
}

fn base64_decode(value: &str, label: &'static str) -> Result<Vec<u8>, DaemonError> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|error| secret_error(format!("invalid Chariox vault {label}: {error}")))
}

fn base64_decode_fixed<const N: usize>(
    value: &str,
    label: &'static str,
) -> Result<[u8; N], DaemonError> {
    let bytes = base64_decode(value, label)?;
    bytes.try_into().map_err(|bytes: Vec<u8>| {
        secret_error(format!(
            "invalid Chariox vault {label} length: expected {N}, got {}",
            bytes.len()
        ))
    })
}

fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes
}

fn validate_passphrase(passphrase: &str) -> Result<(), DaemonError> {
    if passphrase.is_empty() {
        return Err(secret_error(
            "Chariox vault passphrase must not be empty".to_string(),
        ));
    }
    Ok(())
}

fn process_memory_vault_backend_allowed() -> bool {
    std::env::var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
        || std::env::var_os("CHARIOX_SLICE_MACHINE_ID").is_some()
        || crate::managed_bootstrap::offload_worker_vault_default_enabled()
}

fn process_memory_vault() -> &'static Mutex<BTreeMap<(String, String), Zeroizing<String>>> {
    #[allow(
        clippy::type_complexity,
        reason = "Keep the explicit VAULT state or return type at the existing boundary"
    )]
    static VAULT: OnceLock<Mutex<BTreeMap<(String, String), Zeroizing<String>>>> = OnceLock::new();
    VAULT.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Orders every use of a Vault file in this process. A read that pairs the
/// cached key with the file shares it; a write, an unlock and a passphrase
/// change hold it alone. So no read pairs a key with a file re-keyed under
/// another, and nothing written or unlocked under the old key lands after a
/// passphrase change.
static VAULT_FILE_LOCK: RwLock<()> = RwLock::new(());

fn vault_read_lock() -> Result<RwLockReadGuard<'static, ()>, DaemonError> {
    VAULT_FILE_LOCK
        .read()
        .map_err(|error| secret_error(format!("Chariox vault file lock poisoned: {error}")))
}

fn vault_write_lock() -> Result<RwLockWriteGuard<'static, ()>, DaemonError> {
    VAULT_FILE_LOCK
        .write()
        .map_err(|error| secret_error(format!("Chariox vault file lock poisoned: {error}")))
}

fn has_transferred_vault_key_envelope(path: &Path) -> Result<bool, DaemonError> {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(false);
    };
    let prefix = format!("{file_name}.managed-context-key-");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(secret_error(format!(
                "failed to inspect the Chariox vault directory: {error}"
            )));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| {
            secret_error(format!(
                "failed to inspect the Chariox vault directory: {error}"
            ))
        })?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".json"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unlocked_vaults() -> &'static Mutex<BTreeMap<PathBuf, UnlockedVault>> {
    static VAULTS: OnceLock<Mutex<BTreeMap<PathBuf, UnlockedVault>>> = OnceLock::new();
    VAULTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn normalize_vault_path(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            return home;
        }
    }
    if let Some(suffix) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            return home.join(suffix);
        }
    }
    path
}

fn vault_locked_error(_path: &Path) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "credential_vault_locked",
        message: "Chariox vault is locked".to_string(),
    }
}

fn secret_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "credential_vault",
        message,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EncryptedVaultFile {
    version: u32,
    kdf: VaultKdfConfig,
    cipher: String,
    nonce: String,
    ciphertext: String,
    /// Unique publication token set only when a target Vault is created by a managed-context
    /// seed import, preserved across subsequent writes so rollback/reopen can never confuse
    /// an owner-created Vault (even one seeded from the same source) with the import's Vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_id: Option<String>,
    /// True only on a seed-created Vault file until the first ordinary Vault write or separate
    /// import write. Stored in the same atomic Vault publication so whole-file rollback deletion
    /// permission is revoked atomically with the write itself without a second marker write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed_rollback_deletable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultKdfConfig {
    algorithm: String,
    salt: String,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

#[derive(Debug, Clone)]
struct VaultKdfProfile {
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

impl Default for VaultKdfProfile {
    fn default() -> Self {
        Self {
            memory_kib: DEFAULT_ARGON2_MEMORY_KIB,
            iterations: DEFAULT_ARGON2_ITERATIONS,
            parallelism: DEFAULT_ARGON2_PARALLELISM,
        }
    }
}

impl VaultKdfProfile {
    fn new_kdf_config(&self) -> VaultKdfConfig {
        VaultKdfConfig {
            algorithm: VAULT_KDF.to_string(),
            salt: base64_encode(&random_bytes::<SALT_LEN>()),
            memory_kib: self.memory_kib,
            iterations: self.iterations,
            parallelism: self.parallelism,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct VaultPlaintext {
    #[serde(default)]
    secrets: BTreeMap<String, BTreeMap<String, String>>,
}

static NEXT_VAULT_UNLOCK_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

pub fn next_unlock_generation() -> u64 {
    NEXT_VAULT_UNLOCK_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone)]
struct UnlockedVault {
    key: Zeroizing<[u8; KEY_LEN]>,
    expires_at_ms: Option<u64>,
    single_use: bool,
    /// Who took a single-use unlock: the Vault is open for that holder's operation only.
    held_by: Option<String>,
    /// Active single-use guard claims (`generation -> holder`) still reading from this Vault.
    /// Preserved across overlapping single-use unlocks so a second operation finishing first
    /// never relocks the Vault while an earlier single-use claim is still active.
    active_claims: BTreeMap<u64, String>,
    /// True while the Vault is open solely on single-use lease(s) and must relock once all
    /// active single-use claims finish (and no unclaimed `single_use` unlock remains).
    relock_when_claims_empty: bool,
    /// Monotonic token identifying this specific unlock so superseded guards never lock a newer unlock.
    generation: u64,
}

impl UnlockedVault {
    pub fn new(
        key: Zeroizing<[u8; KEY_LEN]>,
        expires_at_ms: Option<u64>,
        single_use: bool,
    ) -> Self {
        Self {
            key,
            expires_at_ms,
            single_use,
            held_by: None,
            active_claims: BTreeMap::new(),
            relock_when_claims_empty: single_use,
            generation: next_unlock_generation(),
        }
    }

    fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms
            .map(|expires_at_ms| expires_at_ms <= now_ms)
            .unwrap_or(false)
    }
}

fn max_vault_expiry_ms(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultLockReason {
    ManualLock,
    TtlExpired { expired_at_ms: u64 },
    SingleUseConsumed,
    KernelRestarted,
}

impl VaultLockReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::ManualLock => "manual_lock",
            Self::TtlExpired { .. } => "ttl_expired",
            Self::SingleUseConsumed => "single_use_consumed",
            Self::KernelRestarted => "kernel_restarted",
        }
    }

    fn to_cause(self) -> VaultLockCause {
        match self {
            Self::ManualLock => VaultLockCause::ManualLock,
            Self::TtlExpired { .. } => VaultLockCause::TtlExpired,
            Self::SingleUseConsumed => VaultLockCause::SingleUseConsumed,
            Self::KernelRestarted => VaultLockCause::KernelRestarted,
        }
    }

    fn from_cause(cause: VaultLockCause, since_ms: u64) -> Self {
        match cause {
            VaultLockCause::ManualLock => Self::ManualLock,
            VaultLockCause::TtlExpired => Self::TtlExpired {
                expired_at_ms: since_ms,
            },
            VaultLockCause::SingleUseConsumed => Self::SingleUseConsumed,
            VaultLockCause::KernelRestarted => Self::KernelRestarted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum PersistedVaultLockState {
    Locked {
        cause: VaultLockCause,
        since_ms: u64,
    },
    Unlocked {
        unlocked_at_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<u64>,
    },
}

/// Captures the process start timestamp once so cold restarts report the
/// kernel startup moment instead of drifting across later status reads.
pub fn init_vault_process_started_at_ms() -> u64 {
    static STARTED_AT_MS: OnceLock<u64> = OnceLock::new();
    *STARTED_AT_MS.get_or_init(crate::session::unix_epoch_ms)
}

fn vault_lock_state_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("vault.json");
    path.with_file_name(format!("{file_name}.lock-state.json"))
}

fn write_vault_lock_state(path: &Path, state: PersistedVaultLockState) {
    if !path.exists() {
        return;
    }
    let state_path = vault_lock_state_path(path);
    let Ok(bytes) = serde_json::to_vec(&state) else {
        return;
    };
    let temp_path = vault_temp_path(&state_path);
    let result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)
            .map_err(|error| error.to_string())?;
        set_vault_file_permissions(&file).map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&temp_path, &state_path).map_err(|error| error.to_string())?;
        if let Some(parent) = state_path.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp_path);
        crate::logging::warn_with_fields(
            "credential_vault",
            "Failed to persist Chariox vault lock state",
            serde_json::json!({
                "path": path.display().to_string(),
                "error": error,
            }),
        );
    }
}

fn read_vault_lock_state(path: &Path) -> Option<PersistedVaultLockState> {
    let state_path = vault_lock_state_path(path);
    let bytes = read_bounded_regular_file(&state_path, MAX_VAULT_LOCK_STATE_BYTES).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn remove_vault_lock_state(path: &Path) {
    clear_vault_lock_reason(path);
    let _ = fs::remove_file(vault_lock_state_path(path));
}

fn vault_lock_reasons() -> &'static Mutex<BTreeMap<PathBuf, (VaultLockReason, u64)>> {
    static LOCK_REASONS: OnceLock<Mutex<BTreeMap<PathBuf, (VaultLockReason, u64)>>> =
        OnceLock::new();
    LOCK_REASONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn record_vault_unlocked(path: &Path, now_ms: u64, expires_at_ms: Option<u64>) {
    clear_vault_lock_reason(path);
    write_vault_lock_state(
        path,
        PersistedVaultLockState::Unlocked {
            unlocked_at_ms: now_ms,
            expires_at_ms,
        },
    );
}

fn record_vault_locked(path: &Path, reason: VaultLockReason) {
    let since_ms = match reason {
        VaultLockReason::TtlExpired { expired_at_ms } => expired_at_ms,
        VaultLockReason::ManualLock | VaultLockReason::SingleUseConsumed => {
            crate::session::unix_epoch_ms()
        }
        VaultLockReason::KernelRestarted => init_vault_process_started_at_ms(),
    };
    if let Ok(mut reasons) = vault_lock_reasons().lock() {
        reasons.insert(path.to_path_buf(), (reason, since_ms));
    }
    write_vault_lock_state(
        path,
        PersistedVaultLockState::Locked {
            cause: reason.to_cause(),
            since_ms,
        },
    );
    let expired_at_ms = match reason {
        VaultLockReason::TtlExpired { expired_at_ms } => Some(expired_at_ms),
        VaultLockReason::ManualLock
        | VaultLockReason::SingleUseConsumed
        | VaultLockReason::KernelRestarted => None,
    };
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault locked",
        serde_json::json!({
            "transition": "locked",
            "path": path.display().to_string(),
            "reason": reason.as_str(),
            "expired_at_ms": expired_at_ms,
        }),
    );
}

fn clear_vault_lock_reason(path: &Path) {
    if let Ok(mut reasons) = vault_lock_reasons().lock() {
        reasons.remove(path);
    }
}

/// Resolves the persisted or in-memory lock record while holding the `unlocked_vaults()` mutex.
/// Holding that mutex guarantees no concurrent unlock can be mistaken for a cold restart.
fn resolve_vault_lock_record_under_lock(
    unlocked: &mut BTreeMap<PathBuf, UnlockedVault>,
    path: &Path,
) -> Option<(VaultLockReason, u64)> {
    let now_ms = crate::session::unix_epoch_ms();
    if let Some(vault) = unlocked.get(path) {
        if !vault.is_expired(now_ms) {
            return None;
        }
        let expired_at_ms = vault.expires_at_ms.unwrap_or(now_ms);
        unlocked.remove(path);
        record_vault_locked(path, VaultLockReason::TtlExpired { expired_at_ms });
        return Some((VaultLockReason::TtlExpired { expired_at_ms }, expired_at_ms));
    }
    if !path.exists() {
        clear_vault_lock_reason(path);
        return None;
    }
    if let Some(cached) = vault_lock_reasons()
        .lock()
        .ok()
        .and_then(|reasons| reasons.get(path).copied())
    {
        return Some(cached);
    }
    let (reason, since_ms, persist_locked) = match read_vault_lock_state(path)? {
        PersistedVaultLockState::Locked { cause, since_ms } => (
            VaultLockReason::from_cause(cause, since_ms),
            since_ms,
            false,
        ),
        PersistedVaultLockState::Unlocked {
            unlocked_at_ms,
            expires_at_ms,
        } => {
            let restart_ms = init_vault_process_started_at_ms().max(unlocked_at_ms);
            if let Some(expired_at_ms) = expires_at_ms.filter(|&exp| exp <= restart_ms) {
                (
                    VaultLockReason::TtlExpired { expired_at_ms },
                    expired_at_ms,
                    true,
                )
            } else {
                (VaultLockReason::KernelRestarted, restart_ms, true)
            }
        }
    };
    if let Ok(mut reasons) = vault_lock_reasons().lock() {
        reasons.insert(path.to_path_buf(), (reason, since_ms));
    }
    if persist_locked {
        write_vault_lock_state(
            path,
            PersistedVaultLockState::Locked {
                cause: reason.to_cause(),
                since_ms,
            },
        );
    }
    Some((reason, since_ms))
}

fn chariox_vault_locked_state_under_lock(
    unlocked: &mut BTreeMap<PathBuf, UnlockedVault>,
    path: &Path,
) -> Option<VaultLockedState> {
    if let Some((reason, since_ms)) = resolve_vault_lock_record_under_lock(unlocked, path) {
        return Some(VaultLockedState {
            cause: reason.to_cause(),
            since_ms,
        });
    }
    if !unlocked.contains_key(path) && path.exists() {
        return Some(VaultLockedState {
            cause: VaultLockCause::KernelRestarted,
            since_ms: init_vault_process_started_at_ms(),
        });
    }
    None
}

/// Returns why the Vault at `path` last locked, including across cold restarts when persisted.
pub fn chariox_vault_lock_reason(path: impl AsRef<Path>) -> Option<VaultLockReason> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults().lock().ok()?;
    resolve_vault_lock_record_under_lock(&mut unlocked, &path).map(|(reason, _)| reason)
}

/// Why and since when the Vault at `path` is locked, for its status.
#[cfg(any(test, feature = "test-support"))]
pub fn chariox_vault_locked_state(path: impl AsRef<Path>) -> Option<VaultLockedState> {
    let path = normalize_vault_path(path.as_ref().to_path_buf());
    let mut unlocked = unlocked_vaults().lock().ok()?;
    chariox_vault_locked_state_under_lock(&mut unlocked, &path)
}

fn install_unlocked_vault(
    unlocked: &mut BTreeMap<PathBuf, UnlockedVault>,
    path: PathBuf,
    key: Zeroizing<[u8; KEY_LEN]>,
    expires_at_ms: Option<u64>,
    lease: VaultUnlockLease,
    now_ms: u64,
) -> Option<u64> {
    let single_use = lease == VaultUnlockLease::SingleUse;
    let existing = unlocked
        .get(&path)
        .filter(|vault| !vault.is_expired(now_ms));
    let was_unlocked = existing.is_some();
    let (active_claims, effective_expires_at_ms, held_by) = if single_use {
        let active_claims = existing
            .map(|vault| vault.active_claims.clone())
            .unwrap_or_default();
        let effective_expires_at_ms = if active_claims.is_empty() {
            expires_at_ms
        } else {
            max_vault_expiry_ms(existing.and_then(|v| v.expires_at_ms), expires_at_ms)
        };
        let held_by = active_claims.values().next().cloned();
        (active_claims, effective_expires_at_ms, held_by)
    } else {
        (BTreeMap::new(), expires_at_ms, None)
    };
    record_vault_unlocked(&path, now_ms, effective_expires_at_ms);
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlocked",
        serde_json::json!({
            "transition": if was_unlocked { "extended" } else { "unlocked" },
            "path": path.display().to_string(),
            "expires_at_ms": effective_expires_at_ms,
            "single_use": single_use,
        }),
    );
    unlocked.insert(
        path,
        UnlockedVault {
            key,
            expires_at_ms: effective_expires_at_ms,
            single_use,
            held_by,
            active_claims,
            relock_when_claims_empty: single_use,
            generation: next_unlock_generation(),
        },
    );
    effective_expires_at_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(path: PathBuf) -> CharioxEncryptedCredentialVaultStore {
        CharioxEncryptedCredentialVaultStore::with_kdf_profile(
            path,
            VaultKdfProfile {
                memory_kib: 1024,
                iterations: 1,
                parallelism: 1,
            },
        )
    }

    fn source_binding(snapshot: &TransferredVaultSnapshot) -> TransferredVaultSourceBinding {
        TransferredVaultSourceBinding {
            context_id: snapshot.context_id.clone(),
            source_kernel_id: snapshot.source_kernel_id.clone(),
            source_key_thumbprint: snapshot.source_key_thumbprint.clone(),
        }
    }

    fn boot_config(
        root: &Path,
        vault_path: &Path,
        daemon_id: &str,
        relay_private_key: &str,
    ) -> crate::config::DaemonConfig {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.daemon_id = daemon_id.to_string();
        config.relay_private_key = relay_private_key.to_string();
        config.relay_public_key =
            relay_crypto::public_key_from_private_key_base64(relay_private_key)
                .expect("test relay public key should derive");
        config = config.with_session_history_root(root.join(format!("{daemon_id}-sessions")));
        config.user_config.history.operational.path = Some(
            root.join(format!("{daemon_id}-operational.db"))
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.root = Some(
            root.join(format!("{daemon_id}-artifacts"))
                .display()
                .to_string(),
        );
        config.user_config.artifacts.operational.index_path = Some(
            root.join(format!("{daemon_id}-artifacts.db"))
                .display()
                .to_string(),
        );
        config.user_config.state.path = Some(
            root.join(format!("{daemon_id}-state"))
                .join("state.db")
                .display()
                .to_string(),
        );
        config.user_config.credential_vault.path = vault_path.display().to_string();
        config
    }

    // MP-11 F1: an expired cached key cannot acquire any new lease.
    #[test]
    fn expired_cached_vault_lease_cannot_be_extended() {
        let path = std::env::temp_dir().join(format!(
            "chariox-expired-lease-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        for lease in [
            VaultUnlockLease::Operation,
            VaultUnlockLease::TtlMinutes(30),
            VaultUnlockLease::KernelShutdown,
        ] {
            unlocked_vaults().lock().unwrap().insert(
                path.clone(),
                UnlockedVault::new(Zeroizing::new([42; KEY_LEN]), Some(0), false),
            );
            let result = extend_chariox_encrypted_vault(&path, lease);
            // Clear even on the fail-first run; this fixture owns only its path.
            let removed = unlocked_vaults().lock().unwrap().remove(&path);
            assert!(
                result.is_err(),
                "expired key must require passphrase re-entry"
            );
            assert!(is_chariox_vault_locked_error(&result.unwrap_err()));
            assert!(removed.is_none(), "expired Zeroizing key must be removed");
        }
    }

    fn unlocked_test_vault(
        name: &str,
        lease: VaultUnlockLease,
    ) -> (crate::test_support::TestTempDir, PathBuf) {
        let dir = crate::test_support::TestTempDir::new(name);
        let path = dir.join("vault.json");
        create_chariox_encrypted_vault_for_test(&path, "correct horse battery").unwrap();
        unlock_existing_chariox_encrypted_vault(&path, "correct horse battery", lease)
            .unwrap()
            .expect("the passphrase opens the test Vault");
        (dir, path)
    }

    // A hot reload keeps the Vault unlocked with the same lease: what the new
    // program restores opens the Vault and expires when the old one would have.
    #[cfg(unix)]
    #[test]
    fn handed_over_unlock_opens_the_vault_with_its_lease() {
        crate::test_support::isolated_env_test!();
        let (_dir_path, path) =
            unlocked_test_vault("handover-ttl", VaultUnlockLease::TtlMinutes(30));
        let store = CharioxEncryptedCredentialVaultStore::new(&path);
        store.set_secret("svc", "key", "value").unwrap();
        let before = chariox_encrypted_vault_status(&path).unwrap();
        let body = hand_over_vault_unlocks().unwrap();

        lock_chariox_encrypted_vault(&path).unwrap();
        assert!(!chariox_encrypted_vault_status(&path).unwrap().unlocked);
        assert!(is_chariox_vault_locked_error(
            &store.get_secret("svc", "key").unwrap_err()
        ));

        adopt_vault_unlocks(&body).unwrap();
        assert_eq!(chariox_encrypted_vault_status(&path).unwrap(), before);
        assert_eq!(store.get_secret("svc", "key").unwrap(), "value");
        lock_chariox_encrypted_vault(&path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn handed_over_unlock_keeps_single_use_and_no_expiry() {
        crate::test_support::isolated_env_test!();
        let (_dir_single, single) =
            unlocked_test_vault("handover-single", VaultUnlockLease::SingleUse);
        let (_dir_shutdown, shutdown) =
            unlocked_test_vault("handover-shutdown", VaultUnlockLease::KernelShutdown);
        let body = hand_over_vault_unlocks().unwrap();
        clear_chariox_encrypted_vault_unlock(&single).unwrap();
        clear_chariox_encrypted_vault_unlock(&shutdown).unwrap();
        adopt_vault_unlocks(&body).unwrap();
        assert!(chariox_vault_single_use_unlocked(&single).unwrap());
        let status = chariox_encrypted_vault_status(&shutdown).unwrap();
        assert!(status.unlocked && status.expires_at_ms.is_none());
        lock_chariox_encrypted_vault(&single).unwrap();
        lock_chariox_encrypted_vault(&shutdown).unwrap();
    }

    // MP-08 / MP-09 / MP-10 / MP-11: the Vault window says "Just this once".
    #[cfg(unix)]
    #[test]
    fn status_says_when_the_unlock_is_just_this_once() {
        let (_dir_single, single) =
            unlocked_test_vault("status-single", VaultUnlockLease::SingleUse);
        let (_dir_minutes, minutes) =
            unlocked_test_vault("status-minutes", VaultUnlockLease::TtlMinutes(30));
        let wire = |path: &PathBuf| {
            serde_json::to_value(chariox_encrypted_vault_status(path).unwrap()).unwrap()
        };
        assert_eq!(wire(&single)["single_use"], true);
        assert!(wire(&minutes).get("single_use").is_none());
        let extended =
            extend_chariox_encrypted_vault(&minutes, VaultUnlockLease::SingleUse).unwrap();
        assert_eq!(serde_json::to_value(extended).unwrap()["single_use"], true);
        assert!(take_chariox_vault_single_use_unlock(&single, "test")
            .unwrap()
            .is_some());
        assert!(wire(&single).get("single_use").is_none());
        lock_chariox_encrypted_vault(&single).unwrap();
        lock_chariox_encrypted_vault(&minutes).unwrap();
        assert!(wire(&single).get("single_use").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn expired_unlock_is_not_handed_over() {
        crate::test_support::isolated_env_test!();
        let (_dir_path, path) =
            unlocked_test_vault("handover-expired", VaultUnlockLease::TtlMinutes(30));
        expire_chariox_encrypted_vault_for_test(&path);
        let body = hand_over_vault_unlocks().unwrap();
        lock_chariox_encrypted_vault(&path).unwrap();
        adopt_vault_unlocks(&body).unwrap();
        assert!(!chariox_encrypted_vault_status(&path).unwrap().unlocked);
    }

    #[cfg(unix)]
    #[test]
    fn malformed_handed_over_unlocks_restore_nothing() {
        crate::test_support::isolated_env_test!();
        let (_dir_path, path) =
            unlocked_test_vault("handover-malformed", VaultUnlockLease::TtlMinutes(30));
        let body = hand_over_vault_unlocks().unwrap();
        lock_chariox_encrypted_vault(&path).unwrap();
        let cut = &body[..body.len() - 1];
        assert!(adopt_vault_unlocks(cut).is_err());
        assert!(!chariox_encrypted_vault_status(&path).unwrap().unlocked);
    }

    #[test]
    fn live_cached_vault_lease_can_be_extended() {
        let path = std::env::temp_dir().join(format!(
            "chariox-live-lease-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        unlocked_vaults().lock().unwrap().insert(
            path.clone(),
            UnlockedVault::new(Zeroizing::new([42; KEY_LEN]), None, false),
        );
        let result = extend_chariox_encrypted_vault(&path, VaultUnlockLease::TtlMinutes(30));
        lock_chariox_encrypted_vault(&path).unwrap();
        let status = result.unwrap();
        assert!(status.unlocked);
        assert!(status.expires_at_ms.unwrap() > crate::session::unix_epoch_ms());
    }

    #[test]
    fn secrets_present_answers_every_name_from_one_read_and_never_returns_a_value() {
        let root = std::env::temp_dir().join(format!(
            "chariox-secrets-present-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        unlock_chariox_encrypted_vault(
            &path,
            "correct horse battery staple",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("vault should unlock");
        for index in (0..60).step_by(2) {
            store
                .set_secret("project-a", &format!("NAME_{index:02}"), "value")
                .expect("secret should store");
        }
        store
            .set_secret("project-b", "NAME_01", "value")
            .expect("other service should store");
        let names: Vec<String> = (0..60).map(|index| format!("NAME_{index:02}")).collect();
        let found = store
            .secrets_present("project-a", &names)
            .expect("presence should read");
        let single: Vec<bool> = names
            .iter()
            .map(|name| store.find_secret("project-a", name).unwrap().is_some())
            .collect();
        assert_eq!(
            found, single,
            "one read must answer exactly as one read per name"
        );
        assert_eq!(found.iter().filter(|present| **present).count(), 30);
        assert_eq!(
            store.secrets_present("no-such-service", &names).unwrap(),
            vec![false; 60]
        );
        assert!(store.secrets_present("project-a", &[]).unwrap().is_empty());
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let locked = store
            .secrets_present("project-a", &names)
            .expect_err("a locked vault cannot answer");
        assert!(is_chariox_vault_locked_error(&locked));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn encrypted_vault_round_trips_after_unlock() {
        let root = std::env::temp_dir().join(format!(
            "chariox-encrypted-vault-test-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        unlock_chariox_encrypted_vault(
            &path,
            "correct horse battery staple",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("vault should unlock");

        store
            .set_secret("chariox-test", "github-token", "secret-value")
            .expect("secret should store");
        assert_eq!(
            store
                .get_secret("chariox-test", "github-token")
                .expect("secret should read"),
            "secret-value"
        );
        let raw = fs::read_to_string(&path).expect("vault file should exist");
        assert!(!raw.contains("secret-value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .expect("vault metadata should read")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let locked_error = store
            .get_secret("chariox-test", "github-token")
            .expect_err("locked vault should not read");
        assert!(is_chariox_vault_locked_error(&locked_error));
        assert!(!locked_error
            .to_string()
            .contains(&path.display().to_string()));

        unlock_chariox_encrypted_vault(
            &path,
            "correct horse battery staple",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("vault should unlock again");
        assert_eq!(
            store
                .get_secret("chariox-test", "github-token")
                .expect("secret should read after unlock"),
            "secret-value"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn set_secret_if_absent_keeps_a_value_that_is_already_there() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-if-absent-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        create_chariox_encrypted_vault_for_test(&path, "pass").expect("vault should create");
        unlock_chariox_encrypted_vault(&path, "pass", VaultUnlockLease::KernelShutdown)
            .expect("vault should unlock");
        assert!(store
            .set_secret_if_absent("chariox-test", "token", "first")
            .expect("absent value stores"));
        assert!(!store
            .set_secret_if_absent("chariox-test", "token", "second")
            .expect("present value is kept"));
        assert_eq!(
            store.get_secret("chariox-test", "token").expect("reads"),
            "first"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn passphrase_change_re_encrypts_and_never_accepts_a_folded_passphrase() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-passphrase-change-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        // The passphrase a case-folding terminal stored for "Mixed Case!@#".
        let folded = "mixedcase!@#";
        let intended = "Mixed Case!@# \u{c9}\u{1D11E}";
        create_chariox_encrypted_vault_for_test(&path, folded).expect("vault should create");
        unlock_chariox_encrypted_vault(&path, folded, VaultUnlockLease::KernelShutdown)
            .expect("vault should unlock");
        store
            .set_secret("chariox-test", "token", "secret-value")
            .expect("secret should store");
        let kdf_before = read_vault_file(&path).expect("vault should read").kdf;

        let wrong =
            change_chariox_encrypted_vault_passphrase(&path, "Mixed Case!@#", intended, |_| {
                panic!("a refused change writes nothing")
            })
            .expect("a wrong current passphrase is an answer, not an error");
        assert!(
            wrong.is_none(),
            "the unfolded passphrase is not the current one"
        );
        assert_eq!(
            read_vault_file(&path).expect("vault should read").kdf,
            kdf_before
        );

        // A failing hook (the pin journal) leaves the vault as it was.
        let stopped = change_chariox_encrypted_vault_passphrase(&path, folded, intended, |_| {
            Err(secret_error("journal unavailable".to_string()))
        });
        assert!(stopped.is_err());
        assert_eq!(
            read_vault_file(&path).expect("vault should read").kdf,
            kdf_before
        );

        let mut next = None;
        let status =
            change_chariox_encrypted_vault_passphrase(&path, folded, intended, |verifier| {
                next = Some(verifier.clone());
                Ok(())
            })
            .expect("the change should apply")
            .expect("the current passphrase should allow the change");
        assert!(status.unlocked, "an unlocked vault stays unlocked");
        assert_eq!(status.expires_at_ms, None);
        let next = next.expect("the hook sees the new key's verifier");
        assert!(next.verify(intended).expect("verify"));
        assert!(!next.verify(folded).expect("verify"));
        assert!(
            next.matches_vault_file(&path).expect("vault should read"),
            "the file carries the new salt"
        );
        let kdf_after = read_vault_file(&path).expect("vault should read").kdf;
        assert_ne!(kdf_after.salt, kdf_before.salt);
        assert_eq!(
            (
                kdf_after.memory_kib,
                kdf_after.iterations,
                kdf_after.parallelism
            ),
            (
                kdf_before.memory_kib,
                kdf_before.iterations,
                kdf_before.parallelism
            ),
            "the KDF parameters are kept"
        );
        assert_eq!(
            store
                .get_secret("chariox-test", "token")
                .expect("the unlocked vault reads under the new key"),
            "secret-value"
        );
        store
            .set_secret("chariox-test", "second", "after-change")
            .expect("a write after the change uses the new key");
        assert!(
            next.matches_vault_file(&path).expect("vault should read"),
            "a secret write keeps the salt"
        );

        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        for rejected in [folded, "mixed case!@# \u{e9}\u{1D11E}"] {
            assert!(
                unlock_chariox_encrypted_vault(&path, rejected, VaultUnlockLease::KernelShutdown)
                    .is_err(),
                "{rejected:?} must not unlock the vault"
            );
        }
        unlock_chariox_encrypted_vault(&path, intended, VaultUnlockLease::KernelShutdown)
            .expect("the new passphrase unlocks the vault exactly as typed");
        assert_eq!(
            store
                .get_secret("chariox-test", "token")
                .expect("secret should survive the change"),
            "secret-value"
        );
        assert_eq!(
            store
                .get_secret("chariox-test", "second")
                .expect("the post-change write should read back"),
            "after-change"
        );
        lock_chariox_encrypted_vault(&path).expect("vault should lock");

        let locked =
            change_chariox_encrypted_vault_passphrase(&path, intended, "Another One", |_| Ok(()))
                .expect("the change should apply")
                .expect("a locked vault can change with its current passphrase");
        assert!(!locked.unlocked, "a locked vault stays locked");
        assert!(
            !next.matches_vault_file(&path).expect("vault should read"),
            "a later change writes another salt"
        );
        unlock_chariox_encrypted_vault(&path, "Another One", VaultUnlockLease::KernelShutdown)
            .expect("the second change applies");
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_change_whose_write_fails_after_the_rename_keeps_the_vault_usable() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-passphrase-sync-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        create_chariox_encrypted_vault_for_test(&path, "old").expect("vault should create");
        unlock_chariox_encrypted_vault(&path, "old", VaultUnlockLease::KernelShutdown)
            .expect("vault should unlock");
        store
            .set_secret("chariox-test", "token", "secret-value")
            .expect("secret should store");

        fail_next_vault_dir_sync_for_test();
        let error = change_chariox_encrypted_vault_passphrase(&path, "old", "new", |_| Ok(()))
            .expect_err("the failed directory sync is reported");
        assert!(error.to_string().contains("was changed"), "{error}");
        // The new file is in place, and the unlocked key follows it.
        assert!(
            chariox_encrypted_vault_status(&path)
                .expect("status")
                .unlocked
        );
        assert_eq!(
            store
                .get_secret("chariox-test", "token")
                .expect("the vault reads under the new key"),
            "secret-value"
        );
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        unlock_chariox_encrypted_vault(&path, "new", VaultUnlockLease::KernelShutdown)
            .expect("the new passphrase unlocks");
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn secret_reads_overlapping_passphrase_changes_never_fail() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-passphrase-readers-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        create_chariox_encrypted_vault_for_test(&path, "first").expect("vault should create");
        unlock_chariox_encrypted_vault(&path, "first", VaultUnlockLease::KernelShutdown)
            .expect("vault should unlock");
        test_store(path.clone())
            .set_secret("chariox-test", "token", "secret-value")
            .expect("secret should store");
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers = (0..4)
            .map(|_| {
                let store = test_store(path.clone());
                let done = Arc::clone(&done);
                std::thread::spawn(move || {
                    let mut reads = 0_u32;
                    while !done.load(std::sync::atomic::Ordering::Relaxed) || reads == 0 {
                        assert_eq!(
                            store
                                .get_secret("chariox-test", "token")
                                .expect("a read overlapping a change still decrypts"),
                            "secret-value"
                        );
                        reads += 1;
                    }
                })
            })
            .collect::<Vec<_>>();
        for (current, new) in [("first", "second"), ("second", "first")].repeat(5) {
            change_chariox_encrypted_vault_passphrase(&path, current, new, |_| Ok(()))
                .expect("the change should apply")
                .expect("the current passphrase should allow the change");
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        for reader in readers {
            reader.join().expect("no read failed");
        }
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn passphrase_change_refuses_a_missing_or_transferred_vault() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-passphrase-refusals-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("vault.json");
        let missing = change_chariox_encrypted_vault_passphrase(&path, "old", "new", |_| Ok(()))
            .expect_err("there is no vault to change");
        assert!(missing.to_string().contains("no Chariox vault yet"));
        assert!(!path.exists(), "a refused change creates nothing");

        create_chariox_encrypted_vault_for_test(&path, "old").expect("vault should create");
        assert!(change_chariox_encrypted_vault_passphrase(&path, "old", "", |_| Ok(())).is_err());
        fs::write(
            transferred_vault_envelope_path(&path, "target-kernel"),
            b"{}",
        )
        .expect("envelope marker should write");
        let transferred =
            change_chariox_encrypted_vault_passphrase(&path, "old", "new", |_| Ok(()))
                .expect_err("a transferred vault keeps its passphrase");
        assert!(transferred
            .to_string()
            .contains("transferred from another kernel"));
        unlock_chariox_encrypted_vault(&path, "old", VaultUnlockLease::KernelShutdown)
            .expect("the refused vault still opens with its passphrase");
        lock_chariox_encrypted_vault(&path).expect("vault should lock");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn encrypted_vault_rejects_wrong_passphrase() {
        let root = std::env::temp_dir().join(format!(
            "chariox-encrypted-vault-wrong-pass-test-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let path = root.join("vault.json");
        let store = test_store(path.clone());
        unlock_chariox_encrypted_vault(&path, "right-passphrase", VaultUnlockLease::KernelShutdown)
            .expect("vault should unlock");
        store
            .set_secret("chariox-test", "github-token", "secret-value")
            .expect("secret should store");
        lock_chariox_encrypted_vault(&path).expect("vault should lock");

        let error = unlock_chariox_encrypted_vault(
            &path,
            "wrong-passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect_err("wrong passphrase should fail");
        assert!(format!("{error}").contains("failed to unlock Chariox vault"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn transferred_vault_is_target_bound_and_reopens_after_restart() {
        let root = std::env::temp_dir().join(format!(
            "chariox-transferred-vault-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let source_path = root.join("source-vault.json");
        let target_path = root.join("target").join("target-vault.json");
        let source_store = test_store(source_path.clone());
        unlock_chariox_encrypted_vault(
            &source_path,
            "source-passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("source vault should unlock");
        source_store
            .set_secret("chariox-test", "token", "vault-secret-canary")
            .expect("source secret should store");

        source_store
            .set_secret(crate::secret::PERSONAL_APP_SERVICE, "fixture", "local-only")
            .expect("local identity fixture");

        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public = relay_crypto::public_key_from_private_key_base64(&target_private)
            .expect("target public key should derive");
        let snapshot = export_transferred_vault_snapshot(
            &source_path,
            "context-one",
            "source-kernel",
            &source_private,
            "target-kernel",
            &target_public,
        )
        .expect("vault should export");
        let serialized = serde_json::to_string(&snapshot).expect("snapshot should serialize");
        assert!(!serialized.contains("vault-secret-canary"));
        assert!(!format!("{snapshot:?}").contains(&snapshot.vault_file_base64));

        let wrong_target_private = relay_crypto::generate_private_key_base64();
        let wrong_target_error = install_transferred_vault_snapshot(
            root.join("wrong-target-vault.json"),
            &snapshot,
            &source_binding(&snapshot),
            "target-kernel",
            &wrong_target_private,
        )
        .expect_err("wrong target key should reject");
        assert!(wrong_target_error
            .to_string()
            .contains("target key does not match"));

        lock_chariox_encrypted_vault(&source_path).expect("source unlock should clear");
        install_transferred_vault_snapshot(
            &target_path,
            &snapshot,
            &source_binding(&snapshot),
            "target-kernel",
            &target_private,
        )
        .expect("target vault should install");
        let target_store = test_store(target_path.clone());
        assert!(
            target_store
                .find_secret(crate::secret::PERSONAL_APP_SERVICE, "fixture")
                .unwrap()
                .is_none(),
            "personal App identities must stay on the source machine"
        );
        assert_eq!(
            target_store
                .get_secret("chariox-test", "token")
                .expect("installed target vault should read"),
            "vault-secret-canary"
        );

        target_store
            .set_secret("chariox-test", "rotated", "new-secret")
            .expect("transferred Vault should remain mutable");
        let vault_staging =
            private_staging_path(&target_path, "target-kernel").expect("vault staging path");
        let envelope_staging = private_staging_path(
            &transferred_vault_envelope_path(&target_path, "target-kernel"),
            "target-kernel",
        )
        .expect("envelope staging path");
        fs::write(&vault_staging, b"stale vault staging").expect("seed vault staging");
        fs::write(&envelope_staging, b"stale envelope staging").expect("seed envelope staging");
        lock_chariox_encrypted_vault(&target_path).expect("simulate kernel shutdown");
        let target_config = boot_config(
            &root.join("target-boot"),
            &target_path,
            "target-kernel",
            &target_private,
        );
        crate::app::DaemonApp::bootstrap(target_config)
            .expect("target kernel should bootstrap from the persisted envelope");
        assert!(!vault_staging.exists());
        assert!(!envelope_staging.exists());
        assert_eq!(
            target_store
                .get_secret("chariox-test", "token")
                .expect("restored target vault should read"),
            "vault-secret-canary"
        );
        assert_eq!(
            target_store
                .get_secret("chariox-test", "rotated")
                .expect("mutated target Vault should survive bootstrap"),
            "new-secret"
        );

        lock_chariox_encrypted_vault(&target_path).expect("clear target unlock");
        let other_private = relay_crypto::generate_private_key_base64();
        let other_config = boot_config(
            &root.join("other-boot"),
            &target_path,
            "other-kernel",
            &other_private,
        );
        crate::app::DaemonApp::bootstrap(other_config)
            .expect("another kernel sharing the Vault path should ignore another target envelope");
        let _ = lock_chariox_encrypted_vault(&target_path);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn transferred_vault_rejects_tampered_binding_and_existing_target() {
        let root = std::env::temp_dir().join(format!(
            "chariox-transferred-vault-tamper-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let source_path = root.join("source-vault.json");
        let source_store = test_store(source_path.clone());
        unlock_chariox_encrypted_vault(
            &source_path,
            "source-passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("source vault should unlock");
        source_store
            .set_secret("chariox-test", "token", "secret")
            .expect("source secret should store");
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public = relay_crypto::public_key_from_private_key_base64(&target_private)
            .expect("target public key should derive");
        let snapshot = export_transferred_vault_snapshot(
            &source_path,
            "context-one",
            "source-kernel",
            &source_private,
            "target-kernel",
            &target_public,
        )
        .expect("vault should export");

        let mut unknown_field = snapshot.clone();
        let mut vault_json = serde_json::from_slice::<serde_json::Value>(
            &decode_transferred_vault_bytes(&unknown_field)
                .expect("transferred Vault bytes should decode"),
        )
        .expect("transferred Vault should be JSON");
        vault_json
            .as_object_mut()
            .expect("transferred Vault should be an object")
            .insert(
                "plaintext_secret".to_string(),
                serde_json::Value::String("unknown-field-canary".to_string()),
            );
        let unknown_bytes = serde_json::to_vec(&vault_json).expect("unknown Vault should encode");
        unknown_field.vault_size_bytes = unknown_bytes.len() as u64;
        unknown_field.vault_sha256 = sha256_hex(&unknown_bytes);
        unknown_field.vault_file_base64 =
            base64::engine::general_purpose::STANDARD.encode(&unknown_bytes);
        let unknown_error = validate_transferred_vault_snapshot_for_export(
            &unknown_field,
            &source_binding(&snapshot),
            "target-kernel",
            &snapshot.target_key_thumbprint,
        )
        .expect_err("unknown plaintext Vault field should reject");
        assert!(!format!("{unknown_error:?}").contains("unknown-field-canary"));

        let mut tampered = snapshot.clone();
        tampered.context_id = "context-two".to_string();
        assert!(install_transferred_vault_snapshot(
            root.join("tampered-vault.json"),
            &tampered,
            &source_binding(&snapshot),
            "target-kernel",
            &target_private,
        )
        .is_err());

        let attacker_private = relay_crypto::generate_private_key_base64();
        let attacker_snapshot = export_transferred_vault_snapshot(
            &source_path,
            "attacker-context",
            "attacker-kernel",
            &attacker_private,
            "target-kernel",
            &target_public,
        )
        .expect("self-consistent attacker snapshot should export");
        assert!(install_transferred_vault_snapshot(
            root.join("attacker-vault.json"),
            &attacker_snapshot,
            &source_binding(&snapshot),
            "target-kernel",
            &target_private,
        )
        .expect_err("authenticated source binding should reject another source")
        .to_string()
        .contains("source or context binding does not match"));

        // The kernel accepts a Vault outside its home only in a folder of its own.
        let forged_path = root.join("forged").join("forged-on-disk-vault.json");
        fs::create_dir_all(forged_path.parent().unwrap()).expect("forged Vault folder");
        fs::write(
            &forged_path,
            decode_transferred_vault_bytes(&attacker_snapshot)
                .expect("attacker Vault bytes should decode"),
        )
        .expect("forged Vault should write");
        let forged_envelope = TransferredVaultKeyEnvelope {
            schema_version: attacker_snapshot.schema_version,
            context_id: attacker_snapshot.context_id.clone(),
            source_kernel_id: attacker_snapshot.source_kernel_id.clone(),
            source_key_thumbprint: attacker_snapshot.source_key_thumbprint.clone(),
            target_kernel_id: attacker_snapshot.target_kernel_id.clone(),
            target_key_thumbprint: attacker_snapshot.target_key_thumbprint.clone(),
            vault_sha256: attacker_snapshot.vault_sha256.clone(),
            target_sealed_unlock_key: attacker_snapshot.sealed_unlock_key.clone(),
        };
        fs::write(
            transferred_vault_envelope_path(&forged_path, "target-kernel"),
            serde_json::to_vec(&forged_envelope).expect("forged envelope should serialize"),
        )
        .expect("forged envelope should write");
        let forged_boot = crate::app::DaemonApp::bootstrap(boot_config(
            &root.join("forged-boot"),
            &forged_path,
            "target-kernel",
            &target_private,
        ));
        let forged_error = match forged_boot {
            Ok(_) => panic!("forged on-disk Vault envelope should not bootstrap"),
            Err(error) => error,
        };
        assert!(forged_error
            .to_string()
            .contains("target sealing key does not match"));

        let occupied = root.join("occupied-vault.json");
        fs::create_dir_all(&root).expect("test root should create");
        fs::write(&occupied, b"not the transferred vault").expect("occupied vault should write");
        assert!(install_transferred_vault_snapshot(
            &occupied,
            &snapshot,
            &source_binding(&snapshot),
            "target-kernel",
            &target_private,
        )
        .expect_err("occupied target should reject")
        .to_string()
        .contains("refusing to replace"));
        let _ = lock_chariox_encrypted_vault(&source_path);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn filtered_vault_snapshot_strips_unselected_claude_tokens_and_keeps_other_secrets() {
        let root = std::env::temp_dir().join(format!(
            "chariox-vault-filter-claude-{:016x}",
            rand::random::<u64>()
        ));
        let source_path = root.join("source/vault.json");
        unlock_chariox_encrypted_vault(
            &source_path,
            "synthetic-filter-passphrase",
            VaultUnlockLease::KernelShutdown,
        )
        .expect("source vault should unlock");
        let source_store = CharioxEncryptedCredentialVaultStore::new(&source_path);
        let claude_a = crate::provider::provider_account_credential_id("owner", "claude", "work");
        let claude_b =
            crate::provider::provider_account_credential_id("owner", "claude", "personal");
        source_store
            .set_secret("chariox", &claude_a, "sk-ant-oat01-FAKE-A-0123456789")
            .unwrap();
        source_store
            .set_secret("chariox", &claude_b, "sk-ant-oat01-FAKE-B-0123456789")
            .unwrap();
        source_store
            .set_secret("chariox", "github-pat", "synthetic-github-secret")
            .unwrap();

        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public = relay_crypto::public_key_from_private_key_base64(&target_private)
            .expect("target public key");

        // Leave Claude out completely: no Claude tokens travel, other secrets remain.
        let empty_allowed = std::collections::BTreeSet::new();
        let none_snapshot = export_transferred_vault_snapshot_filtered(
            &source_path,
            "context-no-claude",
            "source-kernel",
            &source_private,
            "target-kernel",
            &target_public,
            Some(&empty_allowed),
        )
        .expect("filtered vault export should succeed");
        let none_target = root.join("target-none/vault.json");
        install_transferred_vault_snapshot(
            &none_target,
            &none_snapshot,
            &source_binding(&none_snapshot),
            "target-kernel",
            &target_private,
        )
        .expect("filtered vault should install");
        restore_transferred_vault_unlock(&none_target, "target-kernel", &target_private)
            .expect("target vault should unlock");
        let none_store = CharioxEncryptedCredentialVaultStore::new(&none_target);
        assert_eq!(none_store.find_secret("chariox", &claude_a).unwrap(), None);
        assert_eq!(none_store.find_secret("chariox", &claude_b).unwrap(), None);
        assert_eq!(
            none_store
                .find_secret("chariox", "github-pat")
                .unwrap()
                .as_deref(),
            Some("synthetic-github-secret")
        );

        // Select only Claude A: Claude A travels, Claude B is stripped, other secrets remain.
        let only_a: std::collections::BTreeSet<String> = [claude_a.clone()].into_iter().collect();
        let a_snapshot = export_transferred_vault_snapshot_filtered(
            &source_path,
            "context-only-a",
            "source-kernel",
            &source_private,
            "target-kernel",
            &target_public,
            Some(&only_a),
        )
        .expect("filtered vault export with selected Claude should succeed");
        let a_target = root.join("target-a/vault.json");
        install_transferred_vault_snapshot(
            &a_target,
            &a_snapshot,
            &source_binding(&a_snapshot),
            "target-kernel",
            &target_private,
        )
        .expect("filtered vault should install");
        restore_transferred_vault_unlock(&a_target, "target-kernel", &target_private)
            .expect("target vault should unlock");
        let a_store = CharioxEncryptedCredentialVaultStore::new(&a_target);
        assert_eq!(
            a_store
                .find_secret("chariox", &claude_a)
                .unwrap()
                .as_deref(),
            Some("sk-ant-oat01-FAKE-A-0123456789")
        );
        assert_eq!(a_store.find_secret("chariox", &claude_b).unwrap(), None);
        assert_eq!(
            a_store
                .find_secret("chariox", "github-pat")
                .unwrap()
                .as_deref(),
            Some("synthetic-github-secret")
        );

        // Source Vault itself is untouched.
        assert_eq!(
            source_store
                .find_secret("chariox", &claude_b)
                .unwrap()
                .as_deref(),
            Some("sk-ant-oat01-FAKE-B-0123456789")
        );

        let _ = lock_chariox_encrypted_vault(&source_path);
        let _ = lock_chariox_encrypted_vault(&none_target);
        let _ = lock_chariox_encrypted_vault(&a_target);
        let _ = fs::remove_dir_all(root);
    }
}
