//! Explicit owner-started one-time copy of a named Vault entry to another kernel.
use super::provider_account_copy::{receiver_enrolled, unlocked};
use super::runtime_vault_unlock_state::{expand_vault_path, vault_unlock_request_lock};
use super::*;
use crate::config::{UserCredentialConfig, UserCredentialSourceConfig};
use crate::vault_entry_copy::{
    failure, VaultEntryCopyBinding, VaultEntryCopyReceipt, VaultEntryCopySecret,
    VAULT_ENTRY_COPY_CAPABILITY,
};

impl KernelRuntimeState {
    /// Owner-only: copies one Vault-backed credential entry from this kernel to another
    /// kernel owned by the same user over the encrypted relay peer channel.
    pub async fn copy_vault_entry_to_kernel(
        &self,
        caller: &str,
        request: crate::local::CopyVaultEntryToKernelRequest,
    ) -> Result<VaultEntryCopyReceipt, DaemonError> {
        let config = self.config_snapshot().await;
        let enrollment = config.cloud_relay.as_ref().ok_or_else(|| {
            failure(
                "vault_entry_copy_unauthorized",
                "This machine must be enrolled in Chariox Cloud before copying Vault entries.",
            )
        })?;
        let source_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        if ![
            crate::session::DEFAULT_LOCAL_USER_ID,
            enrollment.user_id.as_str(),
        ]
        .contains(&caller)
            || enrollment.user_id.is_empty()
            || enrollment.realm_id.is_empty()
            || enrollment.kernel_id.as_deref() != Some(config.daemon_id.as_str())
            || enrollment.kernel_public_key_thumbprint.as_deref()
                != Some(source_thumbprint.as_str())
        {
            return Err(failure(
                "vault_entry_copy_unauthorized",
                "Only the owner of an enrolled machine can copy a Vault entry to another machine.",
            ));
        }

        let target_credential_id = request
            .target_credential_id
            .unwrap_or_else(|| request.credential_id.clone());
        let binding = VaultEntryCopyBinding {
            source_kernel_id: config.daemon_id.clone(),
            source_key_thumbprint: source_thumbprint,
            target_kernel_id: request.target_kernel_id,
            target_key_thumbprint: request.target_key_thumbprint,
            source_credential_id: request.credential_id,
            target_credential_id,
            replace: request.replace,
        };
        binding.validate()?;

        let enrolled = crate::managed_context::owner_authority::authorize_vault_copy_peer(
            &config,
            &binding.target_kernel_id,
            &binding.target_key_thumbprint,
        )
        .await?;
        if !self.owned.relay_peer_client.is_connected().await {
            return Err(failure(
                "vault_entry_copy_unavailable",
                "This machine is not connected; reconnect and try again.",
            ));
        }
        let discovery = crate::transport::relay_discovery::metadata_discovery_config(&config)
            .await
            .map_err(|_| {
                failure(
                    "vault_entry_copy_unavailable",
                    "Machine discovery is unavailable over the connection; try again.",
                )
            })?;
        let peer = crate::transport::relay_discovery::get_live_kernel(
            &discovery,
            &binding.target_kernel_id,
        )
        .await
        .map_err(|_| {
            failure(
                "vault_entry_copy_unavailable",
                "The target machine is not currently reachable over the connection.",
            )
        })?;
        if peer.public_key != enrolled.relay_public_key
            || peer.kernel_id != binding.target_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(&peer.public_key)
                != binding.target_key_thumbprint
        {
            return Err(failure(
                "vault_entry_copy_unauthorized",
                "Target machine identity did not match the owner's enrolled key.",
            ));
        }
        if !peer
            .capabilities
            .iter()
            .any(|cap| cap == VAULT_ENTRY_COPY_CAPABILITY)
        {
            return Err(failure(
                "vault_entry_copy_unsupported",
                "The target machine does not support Vault entry copy; upgrade the target machine before retrying.",
            ));
        }

        let (target_credential, secret) = {
            let _unlock = vault_unlock_request_lock(&expand_vault_path(
                &config.user_config.credential_vault.path,
            ))
            .lock_owned()
            .await;
            unlocked(&config).map_err(|_| {
                failure(
                    "vault_entry_copy_vault_locked",
                    "Unlock this machine's Vault before copying an entry to another machine.",
                )
            })?;
            let source_config = config.clone();
            let source_id = binding.source_credential_id.clone();
            let target_id = binding.target_credential_id.clone();
            tokio::task::spawn_blocking(move || {
                export_vault_entry_for_copy(&source_config, &source_id, &target_id)
            })
            .await
            .map_err(|_| {
                failure(
                    "vault_entry_copy_failed",
                    "Failed to read source Vault entry.",
                )
            })??
        };

        let response = self
            .owned
            .relay_peer_client
            .send_peer_request_to_known_kernel(
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                &config,
                ClientTarget {
                    daemon_id: Some(binding.target_kernel_id.clone()),
                    daemon_alias: None,
                },
                &peer.public_key,
                RelayPeerRequest::InstallVaultEntryCopy {
                    binding: binding.clone(),
                    credential: target_credential,
                    secret,
                },
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(Duration::from_secs(60)),
            )
            .await
            .map_err(|_| {
                failure(
                    "vault_entry_copy_unavailable",
                    "Could not reach the target machine to install the Vault entry copy.",
                )
            })?;

        match response {
            RelayPeerResponse::VaultEntryCopyInstalled { receipt }
                if receipt.source_kernel_id == binding.source_kernel_id
                    && receipt.target_kernel_id == binding.target_kernel_id
                    && receipt.source_credential_id == binding.source_credential_id
                    && receipt.target_credential_id == binding.target_credential_id =>
            {
                Ok(receipt)
            }
            RelayPeerResponse::VaultEntryCopyFailed { code, message } => {
                Err(DaemonError::LocalTransport {
                    operation: map_peer_failure_code(&code),
                    message,
                })
            }
            _ => Err(failure(
                "vault_entry_copy_unsupported",
                "The target machine returned an unexpected response to the Vault entry copy.",
            )),
        }
    }

    /// Receiving kernel handler for `RelayPeerRequest::InstallVaultEntryCopy`.
    pub async fn install_vault_entry_copy(
        &self,
        source_kernel: &str,
        source_key: &str,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        binding: VaultEntryCopyBinding,
        credential: UserCredentialConfig,
        secret: VaultEntryCopySecret,
    ) -> Result<RelayPeerResponse, DaemonError> {
        binding.validate()?;
        let config = self.config_snapshot().await;
        let profile = config.cloud_relay.as_ref().ok_or_else(|| {
            failure(
                "vault_entry_copy_unauthorized",
                "Target machine is not enrolled in Chariox Cloud.",
            )
        })?;
        let target_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        if profile.user_id.is_empty()
            || profile.realm_id.is_empty()
            || identity.user_id.as_deref() != Some(profile.user_id.as_str())
            || identity.realm_id != profile.realm_id
            || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
            || !receiver_enrolled(profile, &config.daemon_id, &binding.target_key_thumbprint)
            || source_kernel != binding.source_kernel_id
            || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                    != Some(source_kernel))
            || crate::runtime::terminal_pairings::public_key_thumbprint(source_key)
                != binding.source_key_thumbprint
            || config.daemon_id != binding.target_kernel_id
            || target_thumbprint != binding.target_key_thumbprint
        {
            return Err(failure(
                "vault_entry_copy_unauthorized",
                "Sender is not authorized to install a Vault entry copy on this machine.",
            ));
        }

        validate_target_credential(&binding, &credential)?;

        let _unlock = vault_unlock_request_lock(&expand_vault_path(
            &config.user_config.credential_vault.path,
        ))
        .lock_owned()
        .await;
        unlocked(&config).map_err(|_| {
            failure(
                "vault_entry_copy_target_vault_locked",
                "Unlock the target machine's Vault before copying an entry to it.",
            )
        })?;

        let target_config = config.clone();
        let target_binding = binding.clone();
        let target_credential = credential.clone();
        let replaced = tokio::task::spawn_blocking(move || {
            install_vault_entry_locally(&target_config, &target_binding, target_credential, &secret)
        })
        .await
        .map_err(|_| {
            failure(
                "vault_entry_copy_failed",
                "Failed to store copied Vault entry on target machine.",
            )
        })??;

        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let _ = self
            .upsert_observed_credential_metadata(&registry, credential)
            .await;

        Ok(RelayPeerResponse::VaultEntryCopyInstalled {
            receipt: VaultEntryCopyReceipt {
                source_kernel_id: binding.source_kernel_id,
                target_kernel_id: binding.target_kernel_id,
                source_credential_id: binding.source_credential_id,
                target_credential_id: binding.target_credential_id,
                replaced,
            },
        })
    }
}

pub fn export_vault_entry_for_copy(
    config: &crate::config::DaemonConfig,
    source_id: &str,
    target_id: &str,
) -> Result<(UserCredentialConfig, VaultEntryCopySecret), DaemonError> {
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    let entry = registry.get(source_id)?.ok_or_else(|| {
        failure(
            "vault_entry_copy_not_found",
            format!("Vault entry `{source_id}` was not found on the source machine."),
        )
    })?;
    let vault_key = match &entry.source {
        UserCredentialSourceConfig::Vault { key } => key.trim().to_string(),
        UserCredentialSourceConfig::Env { .. } | UserCredentialSourceConfig::File { .. } => {
            return Err(failure(
                "vault_entry_copy_not_vault",
                format!(
                    "Credential `{source_id}` is not stored in the Vault and cannot be copied."
                ),
            ));
        }
    };
    let resolver = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )?;
    let secret = resolver
        .vault_secret_for_owner_copy(&vault_key)?
        .ok_or_else(|| {
            failure(
                "vault_entry_copy_not_found",
                format!("Vault entry `{source_id}` has no stored secret value."),
            )
        })?;
    let secret = VaultEntryCopySecret::new(secret.to_string())?;
    let mut target_credential = entry;
    target_credential.id = target_id.to_string();
    target_credential.source = UserCredentialSourceConfig::Vault {
        key: target_id.to_string(),
    };
    if let Some(meta) = target_credential.metadata.as_mut() {
        meta.session_id = None;
        meta.provider_run_id = None;
        meta.vault_key = Some(target_id.to_string());
    }
    Ok((target_credential, secret))
}

pub fn validate_target_credential(
    binding: &VaultEntryCopyBinding,
    credential: &UserCredentialConfig,
) -> Result<(), DaemonError> {
    if credential.id != binding.target_credential_id {
        return Err(failure(
            "vault_entry_copy_invalid",
            "Target credential id does not match copy binding.",
        ));
    }
    match &credential.source {
        UserCredentialSourceConfig::Vault { key } if key.trim() == binding.target_credential_id => {
            Ok(())
        }
        _ => Err(failure(
            "vault_entry_copy_invalid",
            "Copied credential must use a matching Vault key.",
        )),
    }
}

pub fn install_vault_entry_locally(
    config: &crate::config::DaemonConfig,
    binding: &VaultEntryCopyBinding,
    credential: UserCredentialConfig,
    secret: &VaultEntryCopySecret,
) -> Result<bool, DaemonError> {
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    let existing = registry.get(&binding.target_credential_id)?;
    if existing.is_some() && !binding.replace {
        return Err(failure(
            "vault_entry_copy_already_exists",
            format!(
                "A Vault entry named `{}` already exists on the target machine; pass replace=true to overwrite it.",
                binding.target_credential_id
            ),
        ));
    }
    let resolver = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )?;
    let slot_existed = resolver.vault_slot_holds_value(&binding.target_credential_id)?;
    if !binding.replace && slot_existed {
        return Err(failure(
            "vault_entry_copy_already_exists",
            format!(
                "A Vault slot named `{}` already holds a secret on the target machine; pass replace=true to overwrite it.",
                binding.target_credential_id
            ),
        ));
    }
    let _upserted = resolver.upsert_vault_backed_credential_with_secret(
        &registry,
        credential,
        secret.as_str(),
        binding.replace,
    )?;
    Ok(existing.is_some() || slot_existed)
}

pub fn map_peer_failure_code(code: &str) -> &'static str {
    match code {
        "vault_entry_copy_unauthorized" => "vault_entry_copy_unauthorized",
        "vault_entry_copy_invalid" => "vault_entry_copy_invalid",
        "vault_entry_copy_not_found" => "vault_entry_copy_not_found",
        "vault_entry_copy_already_exists" => "vault_entry_copy_already_exists",
        "vault_entry_copy_target_vault_locked" => "vault_entry_copy_target_vault_locked",
        "vault_entry_copy_unsupported" => "vault_entry_copy_unsupported",
        _ => "vault_entry_copy_failed",
    }
}
