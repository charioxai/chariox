//! Owner-started one-time copy of a Vault entry from one kernel to another.
//!
//! Runtime rule 8: the owner initiates a single transfer over the encrypted
//! relay peer channel; the receiving kernel stores its own copy in its own
//! Vault and uses it independently from then on. Secret values are zeroized on
//! drop and never appear in debug output, logs, or responses.
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::error::DaemonError;

pub const VAULT_ENTRY_COPY_CAPABILITY: &str = "vault_entry_copy_v1";

/// Maximum Vault entry secret payload carried by one owner-started copy.
pub(crate) const MAX_VAULT_ENTRY_COPY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultEntryCopyBinding {
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub source_credential_id: String,
    pub target_credential_id: String,
    #[serde(default)]
    pub replace: bool,
}

impl VaultEntryCopyBinding {
    pub(crate) fn validate(&self) -> Result<(), DaemonError> {
        if ![
            self.source_kernel_id.as_str(),
            self.target_kernel_id.as_str(),
        ]
        .into_iter()
        .all(valid_kernel_id)
            || ![
                self.source_credential_id.as_str(),
                self.target_credential_id.as_str(),
            ]
            .into_iter()
            .all(valid_credential_id)
            || ![&self.source_key_thumbprint, &self.target_key_thumbprint]
                .into_iter()
                .all(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
            || self.source_kernel_id == self.target_kernel_id
        {
            return Err(failure(
                "vault_entry_copy_invalid",
                "Invalid Vault entry copy parameters",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultEntryCopyReceipt {
    pub source_kernel_id: String,
    pub target_kernel_id: String,
    pub source_credential_id: String,
    pub target_credential_id: String,
    pub replaced: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VaultEntryCopySecret(String);

impl VaultEntryCopySecret {
    pub(crate) fn new(value: String) -> Result<Self, DaemonError> {
        if value.is_empty() || value.len() > MAX_VAULT_ENTRY_COPY_BYTES {
            return Err(failure(
                "vault_entry_copy_invalid",
                "Vault entry secret must be between 1 byte and 64 KiB",
            ));
        }
        Ok(Self(value))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for VaultEntryCopySecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Drop for VaultEntryCopySecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

pub(crate) fn failure(code: &'static str, message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: code,
        message: message.into(),
    }
}

fn valid_kernel_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn valid_credential_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_output_never_prints_value() {
        let secret = VaultEntryCopySecret::new("super-secret-token-957".into()).unwrap();
        let formatted = format!("{secret:?}");
        assert_eq!(formatted, "<redacted>");
        assert!(!formatted.contains("super-secret-token-957"));
    }

    #[test]
    fn binding_rejects_same_kernel_and_bad_thumbprint() {
        let thumb = "a".repeat(64);
        let same = VaultEntryCopyBinding {
            source_kernel_id: "k1".into(),
            source_key_thumbprint: thumb.clone(),
            target_kernel_id: "k1".into(),
            target_key_thumbprint: thumb.clone(),
            source_credential_id: "oauth-client-google".into(),
            target_credential_id: "oauth-client-google".into(),
            replace: false,
        };
        assert!(same.validate().is_err());

        let bad_thumb = VaultEntryCopyBinding {
            target_kernel_id: "k2".into(),
            target_key_thumbprint: "short".into(),
            ..same.clone()
        };
        assert!(bad_thumb.validate().is_err());

        let valid = VaultEntryCopyBinding {
            target_kernel_id: "k2".into(),
            ..same
        };
        assert!(valid.validate().is_ok());
    }
}
