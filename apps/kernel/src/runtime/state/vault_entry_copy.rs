//! Row 957: owner-started one-time push of a single Vault entry to another enrolled kernel of the
//! same owner. The receiving kernel stores and uses its own copy independently (Rule 8).
use super::owner_vault::{commit_entry, BindingChange};
use super::provider_account_copy::receiver_enrolled;
use super::runtime_vault_unlock_state::{expand_vault_path, vault_unlock_request_lock};
use super::vault_unlock_request::refusal;
use super::*;
use crate::config::{
    CredentialVaultBackend, CredentialVaultUnlockPolicy, UserCredentialConfig,
    UserCredentialInjectionConfig, UserCredentialMetadataConfig, UserCredentialSourceConfig,
    UserCredentialUse,
};
use crate::local::OwnerVaultResult;
use crate::mcp::validate_registry_name;
use crate::secret::{seal_vault_entry_copy, unseal_vault_entry_copy, SealedVaultEntryCopy};
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};

const MAX_ENTRY_ID_LEN: usize = 128;

fn copy_refusal(code: &'static str, message: impl Into<String>, retryable: bool) -> DaemonError {
    refusal(code, message, retryable)
}

fn peer_refusal(code: &str, message: String) -> DaemonError {
    match code {
        "vault_target_locked" => copy_refusal("vault_target_locked", message, true),
        "vault_entry_exists" => copy_refusal("vault_entry_exists", message, false),
        "vault_slot_in_use" => copy_refusal("vault_slot_in_use", message, false),
        "vault_copy_unauthorized" => copy_refusal("vault_copy_unauthorized", message, false),
        "vault_copy_invalid" => copy_refusal("vault_copy_invalid", message, false),
        "vault_copy_unavailable" => copy_refusal("vault_copy_unavailable", message, true),
        "vault_copy_unsupported" => copy_refusal("vault_copy_unsupported", message, false),
        _ => DaemonError::MachineRequest {
            code: code.to_string(),
            message,
        },
    }
}

fn validate_entry_id(raw: &str, label: &'static str) -> Result<String, DaemonError> {
    let id = raw.trim();
    if id.is_empty() || id.len() > MAX_ENTRY_ID_LEN {
        return Err(copy_refusal(
            "vault_copy_invalid",
            format!("{label} must be 1-{MAX_ENTRY_ID_LEN} characters."),
            false,
        ));
    }
    validate_registry_name(id, label).map_err(|_| {
        copy_refusal(
            "vault_copy_invalid",
            format!("{label} `{id}` is not a valid Vault entry name."),
            false,
        )
    })?;
    Ok(id.to_owned())
}

fn validate_optional_thumbprint(raw: Option<&str>) -> Result<Option<String>, DaemonError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.len() != 64 || !normalized.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(copy_refusal(
            "vault_copy_invalid",
            "target_key_thumbprint must be a 64-character hex SHA-256 thumbprint.",
            false,
        ));
    }
    Ok(Some(normalized))
}

fn is_provider_credential(entry: &UserCredentialConfig) -> bool {
    entry.allowed_uses.contains(&UserCredentialUse::Provider)
        || matches!(entry.injection, UserCredentialInjectionConfig::Provider)
}

fn ensure_copyable_vault_entry(entry: &UserCredentialConfig) -> Result<&str, DaemonError> {
    if is_provider_credential(entry) {
        return Err(copy_refusal(
            "vault_copy_invalid",
            "Provider account logins are copied through Provider Accounts, not Vault entry copy.",
            false,
        ));
    }
    match &entry.source {
        UserCredentialSourceConfig::Vault { key } => Ok(key.as_str()),
        _ => Err(copy_refusal(
            "vault_copy_invalid",
            "This entry does not store its value in the Vault.",
            false,
        )),
    }
}

fn admitted_vault_copy_receiver_owner(
    config: &crate::config::DaemonConfig,
    source_kernel: &str,
    source_key: &str,
    identity: &chariox_relay::protocol::RelayCallerIdentity,
    entry: &SealedVaultEntryCopy,
) -> Result<String, DaemonError> {
    let unauthorized = || {
        copy_refusal(
            "vault_copy_unauthorized",
            "Only the same authenticated owner's kernels can receive a Vault entry copy.",
            false,
        )
    };
    if config.daemon_id.starts_with("slice:")
        || source_kernel.is_empty()
        || source_kernel.starts_with("slice:")
        || source_kernel == config.daemon_id
    {
        return Err(unauthorized());
    }
    let profile = crate::runtime::cloud_relay_control::active_cloud_profile(config)
        .ok_or_else(unauthorized)?;
    let local_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    if profile.user_id.is_empty()
        || profile.realm_id.is_empty()
        || identity.user_id.as_deref() != Some(profile.user_id.as_str())
        || identity.realm_id != profile.realm_id
        || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
        || !receiver_enrolled(profile, &config.daemon_id, &local_thumbprint)
        || source_kernel != entry.source_kernel_id
        || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
            && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                != Some(source_kernel))
        || crate::runtime::terminal_pairings::public_key_thumbprint(source_key)
            != entry.source_key_thumbprint
        || config.daemon_id != entry.target_kernel_id
        || local_thumbprint != entry.target_key_thumbprint
    {
        return Err(unauthorized());
    }
    Ok(profile.user_id.clone())
}

impl KernelRuntimeState {
    /// Owner-started one-time push of a named Vault entry from this kernel to another enrolled
    /// kernel of the same owner.
    pub(super) async fn copy_vault_entry_to_kernel(
        &self,
        caller: &str,
        id: String,
        target_kernel_id: String,
        target_key_thumbprint: Option<String>,
        target_name: Option<String>,
        overwrite: bool,
    ) -> Result<OwnerVaultResult, DaemonError> {
        let source_id = validate_entry_id(&id, "source credential id")?;
        let target_kernel_id = target_kernel_id.trim().to_string();
        if target_kernel_id.is_empty() || target_kernel_id.starts_with("slice:") {
            return Err(copy_refusal(
                "vault_copy_invalid",
                "Choose a valid target kernel id.",
                false,
            ));
        }
        let target_id = match target_name.as_deref() {
            Some(name) => validate_entry_id(name, "target credential name")?,
            None => source_id.clone(),
        };
        let pinned_thumbprint = validate_optional_thumbprint(target_key_thumbprint.as_deref())?;

        let config = self.config_snapshot().await;
        if config.daemon_id.starts_with("slice:")
            || config.kernel_runtime_role != crate::config::KernelRuntimeRole::General
        {
            return Err(copy_refusal(
                "vault_copy_unauthorized",
                "Only a home kernel can start a Vault entry copy.",
                false,
            ));
        }
        if target_kernel_id == config.daemon_id {
            return Err(copy_refusal(
                "vault_copy_invalid",
                "Choose another kernel of yours; this entry is already on this kernel.",
                false,
            ));
        }
        let enrollment = crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            .ok_or_else(|| {
                copy_refusal(
                    "vault_copy_unauthorized",
                    "Sign in and connect both kernels to your account before copying a Vault entry.",
                    false,
                )
            })?;
        let source_thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        if (caller != crate::session::DEFAULT_LOCAL_USER_ID && caller != enrollment.user_id)
            || enrollment.user_id.is_empty()
            || enrollment.realm_id.is_empty()
            || !receiver_enrolled(enrollment, &config.daemon_id, &source_thumbprint)
        {
            return Err(copy_refusal(
                "vault_copy_unauthorized",
                "Only the owner of this enrolled kernel can copy a Vault entry to another kernel.",
                false,
            ));
        }

        // Validate source entry metadata before contacting Cloud or the relay.
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let source_entry = registry.get(&source_id)?.ok_or_else(|| {
            copy_refusal(
                "vault_copy_invalid",
                "This entry is no longer in the Vault.",
                false,
            )
        })?;
        let _ = ensure_copyable_vault_entry(&source_entry)?;

        if !self.owned.relay_state.read().await.connected() {
            return Err(copy_refusal(
                "vault_copy_unavailable",
                "This kernel is not connected to the relay. Reconnect and try again.",
                true,
            ));
        }

        // Authorize the target through the authenticated same-owner peer directory before reading
        // or sealing any secret value.
        let enrolled_peers = crate::managed_context::owner_authority::account_copy_peers(&config)
            .await
            .map_err(|_| {
                copy_refusal(
                    "vault_copy_unauthorized",
                    "Could not verify the target kernel in the owner's enrolled machine directory.",
                    false,
                )
            })?;
        let enrolled_target = enrolled_peers
            .into_iter()
            .find(|peer| {
                peer.kernel_id == target_kernel_id
                    && peer.relay_realm_id == enrollment.realm_id
                    && crate::runtime::terminal_pairings::public_key_thumbprint(
                        &peer.relay_public_key,
                    ) == peer.key_thumbprint
                    && pinned_thumbprint
                        .as_deref()
                        .is_none_or(|expected| peer.key_thumbprint == expected)
            })
            .ok_or_else(|| {
                copy_refusal(
                    "vault_copy_unauthorized",
                    "The target kernel is not an enrolled kernel of this owner or its key thumbprint does not match.",
                    false,
                )
            })?;

        let discovery = crate::transport::relay_discovery::metadata_discovery_config(&config)
            .await
            .map_err(|_| {
                copy_refusal(
                    "vault_copy_unavailable",
                    "Could not reach relay discovery for the target kernel.",
                    true,
                )
            })?;
        let live_peer =
            crate::transport::relay_discovery::get_live_kernel(&discovery, &target_kernel_id)
                .await
                .map_err(|_| {
                    copy_refusal(
                        "vault_copy_unavailable",
                        "The target kernel is offline or unreachable on the relay.",
                        true,
                    )
                })?;
        if live_peer.kernel_id != target_kernel_id
            || live_peer.public_key != enrolled_target.relay_public_key
            || crate::runtime::terminal_pairings::public_key_thumbprint(&live_peer.public_key)
                != enrolled_target.key_thumbprint
        {
            return Err(copy_refusal(
                "vault_copy_unauthorized",
                "The target kernel's live relay key does not match the owner's enrolled key.",
                false,
            ));
        }

        // Confirm the target supports this relay peer protocol before exporting the secret.
        let target = ClientTarget {
            daemon_id: Some(target_kernel_id.clone()),
            daemon_alias: None,
        };
        let probe =
            crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                &config,
                &self.owned.relay_state,
                target.clone(),
                &live_peer.public_key,
                RelayPeerRequest::Ping {
                    value: "vault-entry-copy".into(),
                },
                Duration::from_secs(10),
            )
            .await
            .map_err(|_| {
                copy_refusal(
                    "vault_copy_unavailable",
                    "The target kernel did not answer on the relay. Check that it is online and try again.",
                    true,
                )
            })?;
        match probe {
            RelayPeerResponse::Pong {
                daemon_id,
                relay_peer_protocol_version: Some(version),
                ..
            } if daemon_id == target_kernel_id && version >= RELAY_PEER_PROTOCOL_VERSION => {}
            RelayPeerResponse::Pong {
                daemon_id,
                relay_peer_protocol_version: Some(version),
                ..
            } if daemon_id == target_kernel_id => {
                return Err(copy_refusal(
                    "vault_copy_unsupported",
                    format!(
                        "The target kernel uses relay peer protocol {version}, which is older than the required {RELAY_PEER_PROTOCOL_VERSION}; upgrade the target kernel before retrying."
                    ),
                    false,
                ));
            }
            _ => {
                return Err(copy_refusal(
                    "vault_copy_unsupported",
                    "The target kernel does not support Vault entry copy; upgrade it before retrying.",
                    false,
                ));
            }
        }

        // Read and seal the value strictly for the authenticated target kernel.
        let sealed = {
            let _unlock = vault_unlock_request_lock(&expand_vault_path(
                &config.user_config.credential_vault.path,
            ))
            .lock_owned()
            .await;
            self.require_unlocked_vault()?;
            let entry = registry.get(&source_id)?.ok_or_else(|| {
                copy_refusal(
                    "vault_copy_invalid",
                    "This entry is no longer in the Vault.",
                    false,
                )
            })?;
            let vault_key = ensure_copyable_vault_entry(&entry)?;
            let service = self.home_runtime_secret_service()?;
            let value = service
                .vault_secret_for_dictation(vault_key)?
                .ok_or_else(|| {
                    copy_refusal(
                        "vault_copy_invalid",
                        "This entry has no saved value. Replace it first.",
                        false,
                    )
                })?;
            seal_vault_entry_copy(
                &config.daemon_id,
                &config.relay_private_key,
                &target_kernel_id,
                &live_peer.public_key,
                &entry,
                &target_id,
                value.as_str(),
            )?
        };

        let response =
            crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                &config,
                &self.owned.relay_state,
                target,
                &live_peer.public_key,
                RelayPeerRequest::InstallVaultEntryCopy {
                    entry: sealed,
                    overwrite,
                },
                Duration::from_secs(30),
            )
            .await
            .map_err(|error| {
                if crate::transport::relay_client::peer_reply_unreadable(&error) {
                    copy_refusal(
                        "vault_copy_unsupported",
                        "The target kernel answered in an incompatible protocol format; upgrade both kernels and retry.",
                        false,
                    )
                } else {
                    copy_refusal(
                        "vault_copy_unavailable",
                        "The target kernel did not finish saving the Vault entry. Check it and retry.",
                        true,
                    )
                }
            })?;

        match response {
            RelayPeerResponse::VaultEntryCopyInstalled {
                target_id: stored_id,
            } if stored_id == target_id => {
                if let Ok(service) = self.home_runtime_secret_service() {
                    let _ = service.record_vault_activity(
                        &source_id,
                        &format!("Copied to kernel {target_kernel_id} as {stored_id}"),
                    );
                }
                Ok(OwnerVaultResult::CopiedToKernel {
                    source_id,
                    target_kernel_id,
                    target_id: stored_id,
                })
            }
            RelayPeerResponse::VaultEntryCopyFailed { code, message } => {
                Err(peer_refusal(&code, message))
            }
            _ => Err(copy_refusal(
                "vault_copy_unsupported",
                "The target kernel did not confirm storing the Vault entry.",
                false,
            )),
        }
    }

    /// Receives an owner-started `InstallVaultEntryCopy` peer push on the target kernel,
    /// verifies same-owner enrollment and cryptographic seal, and stores the entry in this
    /// kernel's own Vault without ever echoing the value.
    pub(crate) async fn install_vault_entry_copy(
        &self,
        source_kernel: &str,
        source_key: &str,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        entry: SealedVaultEntryCopy,
        overwrite: bool,
    ) -> RelayPeerResponse {
        match self
            .install_vault_entry_copy_inner(source_kernel, source_key, identity, entry, overwrite)
            .await
        {
            Ok(target_id) => RelayPeerResponse::VaultEntryCopyInstalled { target_id },
            Err(error) => {
                let public = crate::transport::kernel_protocol::map_kernel_error(&error);
                RelayPeerResponse::VaultEntryCopyFailed {
                    code: public.code,
                    message: public.message,
                }
            }
        }
    }

    async fn install_vault_entry_copy_inner(
        &self,
        source_kernel: &str,
        source_key: &str,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        entry: SealedVaultEntryCopy,
        overwrite: bool,
    ) -> Result<String, DaemonError> {
        let config = self.config_snapshot().await;
        let enrolled_owner = admitted_vault_copy_receiver_owner(
            &config,
            source_kernel,
            source_key,
            identity,
            &entry,
        )?;
        let target_id = validate_entry_id(&entry.target_id, "target credential name")?;
        if entry.allowed_uses.contains(&UserCredentialUse::Provider)
            || matches!(entry.injection, UserCredentialInjectionConfig::Provider)
        {
            return Err(copy_refusal(
                "vault_copy_invalid",
                "Provider account logins are copied through Provider Accounts, not Vault entry copy.",
                false,
            ));
        }

        let _guard = self.vault_observation_mutation_guard().await;
        let _unlock = vault_unlock_request_lock(&expand_vault_path(
            &config.user_config.credential_vault.path,
        ))
        .lock_owned()
        .await;
        if let Err(error) = self.require_unlocked_vault() {
            if crate::secret::is_chariox_vault_locked_error(&error)
                || matches!(
                    &error,
                    DaemonError::VaultUnlock {
                        code: "vault_locked",
                        ..
                    }
                )
            {
                return Err(copy_refusal(
                    "vault_target_locked",
                    "The target kernel's Vault is locked. Unlock it on that machine, then try again.",
                    true,
                ));
            }
            return Err(error);
        }

        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let existing = registry.get(&target_id)?;
        if let Some(previous) = &existing {
            if !overwrite {
                return Err(copy_refusal(
                    "vault_entry_exists",
                    format!(
                        "A Vault entry named `{target_id}` already exists on the target kernel. Pass overwrite: true to replace it, or choose another name."
                    ),
                    false,
                ));
            }
            if is_provider_credential(previous) {
                return Err(copy_refusal(
                    "vault_copy_invalid",
                    "Provider account logins cannot be overwritten through Vault entry copy.",
                    false,
                ));
            }
        }
        if registry
            .other_handle_using_vault_key(&target_id, &target_id)?
            .is_some()
        {
            return Err(copy_refusal(
                "vault_slot_in_use",
                "Another Vault entry on the target kernel already uses that Vault slot. Choose another name.",
                false,
            ));
        }

        let plaintext = unseal_vault_entry_copy(
            &entry,
            source_kernel,
            source_key,
            &config.daemon_id,
            &config.relay_private_key,
        )
        .map_err(|_| {
            copy_refusal(
                "vault_copy_unauthorized",
                "The Vault entry seal could not be verified for this kernel.",
                false,
            )
        })?;

        let now = crate::session::unix_epoch_ms();
        let credential = UserCredentialConfig {
            id: target_id.clone(),
            description: entry.description.clone(),
            source: UserCredentialSourceConfig::Vault {
                key: target_id.clone(),
            },
            allowed_hosts: entry.allowed_hosts.clone(),
            allowed_uses: entry.allowed_uses.clone(),
            injection: entry.injection.clone(),
            metadata: Some(UserCredentialMetadataConfig {
                use_binding: entry.use_binding.clone(),
                payment_card: entry.payment_card.clone(),
                created_by_kind: entry
                    .created_by_kind
                    .clone()
                    .or_else(|| Some("vault_copy".into())),
                created_by_id: Some(enrolled_owner),
                session_id: None,
                provider: None,
                provider_run_id: None,
                vault_key: Some(target_id.clone()),
                copied_from: Some(format!("{}:{}", entry.source_kernel_id, entry.source_id)),
                created_at_ms: Some(now),
                updated_at_ms: Some(now),
            }),
        };

        if let Some(previous) = &existing {
            if let UserCredentialSourceConfig::Vault { key } = &previous.source {
                self.revoke_vault_observation_values(key).await?;
            }
        }
        let service = self.home_runtime_secret_service()?;
        let binding_change = if existing.is_some() {
            BindingChange::Rebind
        } else {
            BindingChange::Keep
        };
        commit_entry(
            &service,
            &registry,
            existing.clone(),
            credential,
            Some(plaintext.as_str()),
            &format!("Copied from kernel {}", entry.source_kernel_id),
            binding_change,
        )?;
        if existing.is_some() {
            self.forget_vault_payment_grants(&target_id);
            self.refill_linked_environment_secrets(&target_id)?;
        }

        // Under "ask every time", lock the Vault again after this single install completes.
        let vault = &config.user_config.credential_vault;
        if vault.backend == CredentialVaultBackend::CharioxEncrypted
            && vault.unlock_policy == CredentialVaultUnlockPolicy::Always
        {
            crate::secret::lock_chariox_encrypted_vault(expand_vault_path(&vault.path))?;
            crate::secret::clear_vault_secret_process_cache()?;
        }

        Ok(target_id)
    }
}
