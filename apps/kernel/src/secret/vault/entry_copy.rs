//! Owner-started one-time sealing of a single Vault entry for another kernel of the same owner.
//!
//! The source kernel seals the secret value to the target kernel's relay key, bound to both
//! kernel identities, both key thumbprints, the source entry id, and the target entry id.
//! Values never appear in Debug output, logs, or unencrypted peer payloads.
use super::*;
use crate::config::{
    PaymentCardSummary, UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialUse,
    VaultUseBinding,
};
use zeroize::Zeroizing;

const ENTRY_COPY_PURPOSE: &[u8] = b"vault-entry-copy-v1";
pub(crate) const MAX_VAULT_ENTRY_COPY_VALUE_BYTES: usize = 65536;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedVaultEntryCopy {
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub source_id: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_uses: Vec<UserCredentialUse>,
    pub injection: UserCredentialInjectionConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_binding: Option<VaultUseBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_card: Option<PaymentCardSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_kind: Option<String>,
    sealed_value: chariox_relay::protocol::EncryptedRelayPayload,
}

impl std::fmt::Debug for SealedVaultEntryCopy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SealedVaultEntryCopy")
            .field("source_kernel_id", &self.source_kernel_id)
            .field("source_id", &self.source_id)
            .field("target_kernel_id", &self.target_kernel_id)
            .field("target_id", &self.target_id)
            .field("sealed_value", &"[redacted sealed vault entry]")
            .finish()
    }
}

fn entry_copy_aad(
    source_kernel_id: &str,
    source_key_thumbprint: &str,
    source_id: &str,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
    target_id: &str,
) -> Vec<u8> {
    [
        b"chariox-vault-entry-copy-v1".as_slice(),
        source_kernel_id.as_bytes(),
        source_key_thumbprint.as_bytes(),
        source_id.as_bytes(),
        target_kernel_id.as_bytes(),
        target_key_thumbprint.as_bytes(),
        target_id.as_bytes(),
    ]
    .join(&0)
}

/// Seals a single Vault entry and its secret value for `target_public_key`.
pub fn seal_vault_entry_copy(
    source_kernel_id: &str,
    source_private_key: &str,
    target_kernel_id: &str,
    target_public_key: &str,
    entry: &UserCredentialConfig,
    target_id: &str,
    value: &str,
) -> Result<SealedVaultEntryCopy, DaemonError> {
    validate_transfer_binding(source_kernel_id, "source kernel id")?;
    validate_transfer_binding(target_kernel_id, "target kernel id")?;
    if value.is_empty() || value.len() > MAX_VAULT_ENTRY_COPY_VALUE_BYTES {
        return Err(secret_error(
            "the Vault entry value must be between 1 byte and 64 KiB".to_string(),
        ));
    }
    let source_key_thumbprint = public_key_thumbprint(
        &relay_crypto::public_key_from_private_key_base64(source_private_key)?,
    );
    let target_key_thumbprint = public_key_thumbprint(target_public_key);
    let aad = entry_copy_aad(
        source_kernel_id,
        &source_key_thumbprint,
        &entry.id,
        target_kernel_id,
        &target_key_thumbprint,
        target_id,
    );
    let sealed_value = relay_crypto::encrypt_payload_for_peer_bound(
        source_private_key,
        target_public_key,
        ENTRY_COPY_PURPOSE,
        &aad,
        value.as_bytes(),
    )?;
    let metadata = entry.metadata.as_ref();
    Ok(SealedVaultEntryCopy {
        source_kernel_id: source_kernel_id.to_string(),
        source_key_thumbprint,
        source_id: entry.id.clone(),
        target_kernel_id: target_kernel_id.to_string(),
        target_key_thumbprint,
        target_id: target_id.to_string(),
        description: entry.description.clone(),
        allowed_hosts: entry.allowed_hosts.clone(),
        allowed_uses: entry.allowed_uses.clone(),
        injection: entry.injection.clone(),
        use_binding: metadata.and_then(|m| m.use_binding.clone()),
        payment_card: metadata.and_then(|m| m.payment_card.clone()),
        created_by_kind: metadata.and_then(|m| m.created_by_kind.clone()),
        sealed_value,
    })
}

/// Verifies sender/target bindings and unseals the Vault entry value into zeroizing memory.
pub fn unseal_vault_entry_copy(
    entry: &SealedVaultEntryCopy,
    expected_source_kernel_id: &str,
    expected_source_public_key: &str,
    target_kernel_id: &str,
    target_private_key: &str,
) -> Result<Zeroizing<String>, DaemonError> {
    let expected_source_thumbprint = public_key_thumbprint(expected_source_public_key);
    let target_key_thumbprint = public_key_thumbprint(
        &relay_crypto::public_key_from_private_key_base64(target_private_key)?,
    );
    if entry.source_kernel_id != expected_source_kernel_id
        || entry.source_key_thumbprint != expected_source_thumbprint
        || entry.target_kernel_id != target_kernel_id
        || entry.target_key_thumbprint != target_key_thumbprint
        || public_key_thumbprint(&entry.sealed_value.sender_public_key)
            != entry.source_key_thumbprint
    {
        return Err(secret_error(
            "the Vault entry was not sealed by that kernel for this one".to_string(),
        ));
    }
    let aad = entry_copy_aad(
        &entry.source_kernel_id,
        &entry.source_key_thumbprint,
        &entry.source_id,
        &entry.target_kernel_id,
        &entry.target_key_thumbprint,
        &entry.target_id,
    );
    let decrypted = relay_crypto::decrypt_payload_for_private_key_bound(
        target_private_key,
        &entry.sealed_value,
        ENTRY_COPY_PURPOSE,
        &aad,
    )?;
    if decrypted.plaintext.is_empty()
        || decrypted.plaintext.len() > MAX_VAULT_ENTRY_COPY_VALUE_BYTES
    {
        return Err(secret_error(
            "the sealed Vault entry value has an invalid length".to_string(),
        ));
    }
    let plaintext = std::str::from_utf8(decrypted.plaintext.as_slice())
        .map(|s| Zeroizing::new(s.to_owned()))
        .map_err(|_| secret_error("the sealed Vault entry value is not valid UTF-8".to_string()))?;
    Ok(plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        UserCredentialMetadataConfig, UserCredentialSourceConfig, VaultUseTarget, VaultValueKind,
    };

    fn sample_entry() -> UserCredentialConfig {
        UserCredentialConfig {
            id: "oauth-client-google".into(),
            description: Some("Google OAuth client".into()),
            source: UserCredentialSourceConfig::Vault {
                key: "oauth-client-google".into(),
            },
            allowed_hosts: vec!["oauth2.googleapis.com".into()],
            allowed_uses: vec![UserCredentialUse::Http],
            injection: UserCredentialInjectionConfig::Header {
                name: "Authorization".into(),
                value: "Bearer ${secret}".into(),
            },
            metadata: Some(UserCredentialMetadataConfig {
                use_binding: Some(VaultUseBinding {
                    value_kind: VaultValueKind::Secret,
                    target: VaultUseTarget::Site {
                        origin: "https://oauth2.googleapis.com".into(),
                    },
                }),
                created_by_kind: Some("api_key".into()),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn sealed_vault_entry_roundtrips_and_redacts_debug() {
        let source_private = relay_crypto::generate_private_key_base64();
        let source_public =
            relay_crypto::public_key_from_private_key_base64(&source_private).unwrap();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let canary = "super-secret-canary-entry-value";

        let sealed = seal_vault_entry_copy(
            "kernel-a",
            &source_private,
            "kernel-b",
            &target_public,
            &sample_entry(),
            "oauth-client-google-copy",
            canary,
        )
        .expect("seal");

        assert!(
            !format!("{sealed:?}").contains(canary),
            "Debug must never expose sealed secret"
        );
        assert!(
            !serde_json::to_string(&sealed).unwrap().contains(canary),
            "serialized sealed payload must hold ciphertext only"
        );

        let opened = unseal_vault_entry_copy(
            &sealed,
            "kernel-a",
            &source_public,
            "kernel-b",
            &target_private,
        )
        .expect("unseal");
        assert_eq!(opened.as_str(), canary);
    }

    #[test]
    fn misdirected_or_tampered_sealed_vault_entry_is_refused() {
        let source_private = relay_crypto::generate_private_key_base64();
        let source_public =
            relay_crypto::public_key_from_private_key_base64(&source_private).unwrap();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        let other_private = relay_crypto::generate_private_key_base64();
        let other_public =
            relay_crypto::public_key_from_private_key_base64(&other_private).unwrap();

        let sealed = seal_vault_entry_copy(
            "kernel-a",
            &source_private,
            "kernel-b",
            &target_public,
            &sample_entry(),
            "target-name",
            "secret-value",
        )
        .expect("seal");

        assert!(unseal_vault_entry_copy(
            &sealed,
            "kernel-a",
            &source_public,
            "kernel-c",
            &target_private,
        )
        .is_err());
        assert!(unseal_vault_entry_copy(
            &sealed,
            "kernel-a",
            &source_public,
            "kernel-b",
            &other_private,
        )
        .is_err());
        assert!(unseal_vault_entry_copy(
            &sealed,
            "kernel-a",
            &other_public,
            "kernel-b",
            &target_private,
        )
        .is_err());
        assert!(unseal_vault_entry_copy(
            &sealed,
            "kernel-other",
            &source_public,
            "kernel-b",
            &target_private,
        )
        .is_err());

        let mut renamed = sealed.clone();
        renamed.target_id = "tampered-name".into();
        assert!(unseal_vault_entry_copy(
            &renamed,
            "kernel-a",
            &source_public,
            "kernel-b",
            &target_private,
        )
        .is_err());
    }

    #[test]
    fn empty_or_oversized_values_are_refused() {
        let source_private = relay_crypto::generate_private_key_base64();
        let target_private = relay_crypto::generate_private_key_base64();
        let target_public =
            relay_crypto::public_key_from_private_key_base64(&target_private).unwrap();
        assert!(seal_vault_entry_copy(
            "kernel-a",
            &source_private,
            "kernel-b",
            &target_public,
            &sample_entry(),
            "target-name",
            "",
        )
        .is_err());
        assert!(seal_vault_entry_copy(
            "kernel-a",
            &source_private,
            "kernel-b",
            &target_public,
            &sample_entry(),
            "target-name",
            &"x".repeat(MAX_VAULT_ENTRY_COPY_VALUE_BYTES + 1),
        )
        .is_err());
    }
}
