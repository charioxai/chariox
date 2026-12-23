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
    pub(crate) async fn copy_vault_entry_to_kernel(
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
        if !self.owned.relay_state.read().await.connected() {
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

        let response =
            crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                &config,
                &self.owned.relay_state,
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
                Duration::from_secs(60),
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
    pub(crate) async fn install_vault_entry_copy(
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

fn export_vault_entry_for_copy(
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

fn validate_target_credential(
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

fn install_vault_entry_locally(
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

fn map_peer_failure_code(code: &str) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        CredentialVaultBackend, DaemonConfig, PersistedCloudRelayProfile,
        UserCredentialInjectionConfig, UserCredentialMetadataConfig, UserCredentialUse,
        VaultUseBinding, VaultUseTarget, VaultValueKind,
    };
    use crate::test_support::TestTempDir;
    use chariox_relay::auth::RelaySubjectKind;
    use chariox_relay::protocol::RelayCallerIdentity;

    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var("CHARIOX_HOME", v),
                None => std::env::remove_var("CHARIOX_HOME"),
            }
        }
    }

    fn enrolled_config(home: &std::path::Path, daemon_id: &str, pub_key: &str) -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = daemon_id.to_string();
        config.host_machine_id = format!("machine-{daemon_id}");
        config.relay_public_key = pub_key.to_string();
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = home.join("vault.enc").display().to_string();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            user_id: "user-owner-1".into(),
            realm_id: "realm-1".into(),
            kernel_id: Some(daemon_id.to_string()),
            kernel_credential: Some("kcred-test".into()),
            kernel_public_key_thumbprint: Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(pub_key),
            ),
            machine_id: Some(format!("machine-{daemon_id}")),
            machine_credential: None,
            ..PersistedCloudRelayProfile::default()
        });
        config
    }

    fn sample_credential(id: &str) -> UserCredentialConfig {
        UserCredentialConfig {
            id: id.to_string(),
            description: Some("Google OAuth client secret".into()),
            source: UserCredentialSourceConfig::Vault {
                key: id.to_string(),
            },
            allowed_hosts: vec!["https://accounts.google.com".into()],
            allowed_uses: vec![UserCredentialUse::Env],
            injection: UserCredentialInjectionConfig::Env,
            metadata: Some(UserCredentialMetadataConfig {
                use_binding: Some(VaultUseBinding {
                    extra_targets: Vec::new(),
                    value_kind: VaultValueKind::Secret,
                    target: VaultUseTarget::CommandEnvironment {
                        origin: "https://accounts.google.com".into(),
                        name: "GOOGLE_CLIENT_SECRET".into(),
                    },
                }),
                ..UserCredentialMetadataConfig::default()
            }),
        }
    }

    #[tokio::test]
    async fn install_vault_entry_copy_stores_secret_enforces_owner_and_handles_replace() {
        let _env_lock = crate::env_lock::lock();
        let tmp = TestTempDir::new("vault-entry-copy-test");
        let home = tmp.path().join("target-home");
        std::fs::create_dir_all(&home).unwrap();
        let _restore = RestoreHome(std::env::var_os("CHARIOX_HOME"));
        std::env::set_var("CHARIOX_HOME", &home);

        let source_pub = "source-pubkey-r957";
        let target_pub = "target-pubkey-r957";
        let config = enrolled_config(&home, "kernel-target", target_pub);
        crate::secret::unlock_chariox_encrypted_vault(
            &config.user_config.credential_vault.path,
            "test-passphrase-957",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();

        let app = Arc::new(tokio::sync::Mutex::new(
            crate::app::DaemonApp::bootstrap(config.clone()).unwrap(),
        ));
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 16);
        let state = router.runtime_state().clone();
        let source_thumb = crate::runtime::terminal_pairings::public_key_thumbprint(source_pub);
        let binding = VaultEntryCopyBinding {
            source_kernel_id: "kernel-source".into(),
            source_key_thumbprint: source_thumb.clone(),
            target_kernel_id: "kernel-target".into(),
            target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                target_pub,
            ),
            source_credential_id: "oauth-client-google".into(),
            target_credential_id: "oauth-client-google".into(),
            replace: false,
        };
        let owner_identity = RelayCallerIdentity {
            user_id: Some("user-owner-1".into()),
            realm_id: "realm-1".into(),
            subject: "kernel-source".into(),
            subject_kind: RelaySubjectKind::Kernel,
            expires_at_ms: u64::MAX,
            token_id: Some("r957-fixture".into()),
            public_key_thumbprint: Some(source_thumb),
        };

        // 1. Wrong owner is refused before writing anything.
        let wrong_owner = RelayCallerIdentity {
            user_id: Some("user-intruder".into()),
            ..owner_identity.clone()
        };
        let err = state
            .install_vault_entry_copy(
                "kernel-source",
                source_pub,
                &wrong_owner,
                binding.clone(),
                sample_credential("oauth-client-google"),
                VaultEntryCopySecret::new("secret-v1-957".into()).unwrap(),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("not authorized")
                && err.to_string().contains("this machine")
                && !err.to_string().to_ascii_lowercase().contains("kernel"),
            "{err}"
        );

        // 2. Owner transfer installs secret + metadata; response never contains plaintext.
        let resp = state
            .install_vault_entry_copy(
                "kernel-source",
                source_pub,
                &owner_identity,
                binding.clone(),
                sample_credential("oauth-client-google"),
                VaultEntryCopySecret::new("secret-v1-957".into()).unwrap(),
            )
            .await
            .unwrap();
        let serialized = serde_json::to_string(&resp).unwrap();
        assert!(!serialized.contains("secret-v1-957"));
        match resp {
            RelayPeerResponse::VaultEntryCopyInstalled { receipt } => {
                assert_eq!(receipt.target_credential_id, "oauth-client-google");
                assert!(!receipt.replaced);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let resolver = crate::secret::RuntimeSecretService::with_vault_config(
            Vec::new(),
            &config.user_config.credential_vault,
        )
        .unwrap();
        assert_eq!(
            resolver
                .vault_secret_for_owner_copy("oauth-client-google")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("secret-v1-957")
        );

        // 3. Duplicate without replace=true is refused and preserves existing secret.
        let dup_err = state
            .install_vault_entry_copy(
                "kernel-source",
                source_pub,
                &owner_identity,
                binding.clone(),
                sample_credential("oauth-client-google"),
                VaultEntryCopySecret::new("secret-v2-957".into()).unwrap(),
            )
            .await
            .unwrap_err();
        assert!(
            dup_err.to_string().contains("already exists")
                && dup_err.to_string().contains("target machine")
                && !dup_err.to_string().to_ascii_lowercase().contains("kernel"),
            "{dup_err}"
        );
        assert_eq!(
            resolver
                .vault_secret_for_owner_copy("oauth-client-google")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("secret-v1-957")
        );

        // 4. Duplicate with replace=true overwrites cleanly.
        let replace_binding = VaultEntryCopyBinding {
            replace: true,
            ..binding.clone()
        };
        let resp2 = state
            .install_vault_entry_copy(
                "kernel-source",
                source_pub,
                &owner_identity,
                replace_binding,
                sample_credential("oauth-client-google"),
                VaultEntryCopySecret::new("secret-v2-957".into()).unwrap(),
            )
            .await
            .unwrap();
        match resp2 {
            RelayPeerResponse::VaultEntryCopyInstalled { receipt } => {
                assert!(receipt.replaced);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(
            resolver
                .vault_secret_for_owner_copy("oauth-client-google")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("secret-v2-957")
        );

        // 5. Locked target Vault is refused cleanly.
        crate::secret::lock_chariox_encrypted_vault(&config.user_config.credential_vault.path)
            .unwrap();
        let locked_err = state
            .install_vault_entry_copy(
                "kernel-source",
                source_pub,
                &owner_identity,
                VaultEntryCopyBinding {
                    target_credential_id: "oauth-client-second".into(),
                    ..binding
                },
                sample_credential("oauth-client-second"),
                VaultEntryCopySecret::new("secret-v3-957".into()).unwrap(),
            )
            .await
            .unwrap_err();
        assert!(
            locked_err
                .to_string()
                .contains("Unlock the target machine's Vault")
                && !locked_err
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("kernel"),
            "{locked_err}"
        );
    }
}
