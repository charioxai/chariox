//! Row 1802: texts only the person may read, locked with parts the Vault already has. One key pair for this kernel:
//! the closed half is an entry of the Vault, the open half lies beside the texts, so a text can be written while the
//! Vault is closed and read only while it is open. Every write takes a fresh key whose closed half is thrown away.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::vault::{
    chariox_encrypted_vault_status, chariox_vault_held_for_another, vault_store_for_config,
};
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::error::DaemonError;
use crate::transport::relay_crypto;

const SERVICE: &str = "chariox-private-texts";
const PURPOSE: &[u8] = b"chariox-private-text-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealedText {
    /// Which key pair it is written to, by [`key_name`].
    key: String,
    sealed: chariox_relay::protocol::EncryptedRelayPayload,
}

/// The closed half as far as it can be had now.
#[derive(Clone)]
pub(crate) enum TextKey {
    Open(Zeroizing<String>),
    VaultClosed,
    /// The Vault is open and does not have it: it was made in another Vault.
    Missing,
}

pub(crate) fn key_name(public_key: &str) -> String {
    let digest = Sha256::digest(public_key.as_bytes());
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl SealedText {
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Whether it was made from a text as long as this one. Every reader of the file can see that much.
    pub(crate) fn has_length_of(&self, text: &str) -> bool {
        relay_crypto::plaintext_length(&self.sealed) == Some(text.len())
    }

    /// `about` names what the text belongs to; it opens for nothing else.
    pub(crate) fn seal(public_key: &str, about: &str, text: &str) -> Result<Self, DaemonError> {
        let once = Zeroizing::new(relay_crypto::generate_private_key_base64());
        Ok(Self {
            key: key_name(public_key),
            sealed: relay_crypto::encrypt_payload_for_peer_bound(
                &once,
                public_key,
                PURPOSE,
                about.as_bytes(),
                text.as_bytes(),
            )?,
        })
    }

    pub(crate) fn open(&self, private_key: &str, about: &str) -> Result<String, DaemonError> {
        let opened = relay_crypto::decrypt_payload_for_private_key_bound(
            private_key,
            &self.sealed,
            PURPOSE,
            about.as_bytes(),
        )?;
        String::from_utf8(opened.plaintext.to_vec()).map_err(|_| error("A locked text is damaged."))
    }
}

/// A volatile Vault has no lock and is gone with the next start, so nothing is locked with it.
fn open_vault(config: &UserCredentialVaultConfig) -> Result<bool, DaemonError> {
    if config.backend != CredentialVaultBackend::CharioxEncrypted {
        return Ok(false);
    }
    // An unlock for one operation of an agent is not the person's.
    Ok(chariox_encrypted_vault_status(&config.path)?.unlocked
        && !chariox_vault_held_for_another(&config.path, None)?)
}

/// Whether the person's Vault is open, so that a text can be read.
pub(crate) fn vault_is_open(config: &UserCredentialVaultConfig) -> bool {
    open_vault(config).unwrap_or(false)
}

pub(crate) fn read_key(config: &UserCredentialVaultConfig, name: &str) -> TextKey {
    let read = || -> Result<TextKey, DaemonError> {
        if !open_vault(config)? {
            return Ok(TextKey::VaultClosed);
        }
        let found = vault_store_for_config(config)?.find_secret(SERVICE, name)?;
        Ok(found.map_or(TextKey::Missing, |key| TextKey::Open(Zeroizing::new(key))))
    };
    // It can close in between, or its file cannot be read now: not a reason to call a text lost.
    read().unwrap_or(TextKey::VaultClosed)
}

/// The open half to write with from now on, once the Vault is open: `current` while the Vault has its other half,
/// else a new pair. `None` while the Vault is closed.
pub(crate) fn key_to_write_with(
    config: &UserCredentialVaultConfig,
    current: Option<&str>,
) -> Result<Option<String>, DaemonError> {
    if !open_vault(config)? {
        return Ok(None);
    }
    let vault = vault_store_for_config(config)?;
    if let Some(current) = current {
        if vault.find_secret(SERVICE, &key_name(current))?.is_some() {
            return Ok(Some(current.to_owned()));
        }
    }
    let private_key = Zeroizing::new(relay_crypto::generate_private_key_base64());
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key)?;
    vault.set_secret(SERVICE, &key_name(&public_key), &private_key)?;
    Ok(Some(public_key))
}

fn error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "private_text",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::{
        lock_chariox_encrypted_vault, unlock_chariox_encrypted_vault, VaultUnlockLease,
    };

    fn vault_at(path: &std::path::Path) -> UserCredentialVaultConfig {
        let mut config = crate::DaemonConfig::for_tests()
            .user_config
            .credential_vault;
        config.backend = CredentialVaultBackend::CharioxEncrypted;
        config.path = path.display().to_string();
        config
    }

    fn open(path: &std::path::Path) {
        unlock_chariox_encrypted_vault(path, "words for a test", VaultUnlockLease::KernelShutdown)
            .unwrap();
    }

    #[test]
    fn row_1802_a_text_opens_only_with_its_key_and_for_what_it_belongs_to() {
        let private_key = relay_crypto::generate_private_key_base64();
        let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
        let sealed = SealedText::seal(&public_key, "call:1:lines", "She comes on Friday.").unwrap();
        let stored = serde_json::to_string(&sealed).unwrap();
        assert!(!stored.contains("Friday"));
        let sealed: SealedText = serde_json::from_str(&stored).unwrap();
        assert_eq!(sealed.key(), key_name(&public_key));
        assert!(sealed.has_length_of("She comes on Monday."));
        assert!(!sealed.has_length_of("She comes on Tuesday."));
        assert_eq!(
            sealed.open(&private_key, "call:1:lines").unwrap(),
            "She comes on Friday."
        );
        assert!(sealed.open(&private_key, "call:2:lines").is_err());
        let other = relay_crypto::generate_private_key_base64();
        assert!(sealed.open(&other, "call:1:lines").is_err());
        // The same text is never written the same way twice.
        let again = SealedText::seal(&public_key, "call:1:lines", "She comes on Friday.").unwrap();
        assert_ne!(again, sealed);
    }

    #[test]
    fn row_1802_the_key_lies_in_the_vault_and_is_there_only_while_it_is_open() {
        let dir = crate::test_support::TestTempDir::new("private-text-vault");
        let path = dir.path().join("vault.json");
        let config = vault_at(&path);
        assert!(!vault_is_open(&config));
        assert_eq!(key_to_write_with(&config, None).unwrap(), None);

        open(&path);
        let public_key = key_to_write_with(&config, None).unwrap().unwrap();
        let name = key_name(&public_key);
        assert_eq!(
            key_to_write_with(&config, Some(&public_key))
                .unwrap()
                .as_ref(),
            Some(&public_key),
            "it is made once"
        );
        let TextKey::Open(private_key) = read_key(&config, &name) else {
            panic!("the open Vault has the key");
        };
        assert_eq!(
            relay_crypto::public_key_from_private_key_base64(&private_key).unwrap(),
            public_key
        );

        lock_chariox_encrypted_vault(&path).unwrap();
        assert!(matches!(read_key(&config, &name), TextKey::VaultClosed));
        assert_eq!(key_to_write_with(&config, Some(&public_key)).unwrap(), None);

        // Another Vault in its place does not have it, and gets one of its own.
        let second = vault_at(&dir.path().join("second.json"));
        open(&dir.path().join("second.json"));
        assert!(matches!(read_key(&second, &name), TextKey::Missing));
        let new_key = key_to_write_with(&second, Some(&public_key)).unwrap();
        assert!(new_key.is_some_and(|key| key != public_key));
        lock_chariox_encrypted_vault(dir.path().join("second.json")).unwrap();
    }

    #[test]
    fn row_1802_a_volatile_vault_locks_nothing() {
        let mut config = crate::DaemonConfig::for_tests()
            .user_config
            .credential_vault;
        config.backend = CredentialVaultBackend::ProcessMemory;
        assert!(!vault_is_open(&config));
        assert_eq!(key_to_write_with(&config, None).unwrap(), None);
    }
}
