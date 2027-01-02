// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Explicit account copy admission and the encrypted transport adapter.
use super::runtime_vault_unlock_state::{
    expand_vault_path, vault_unlock_request_lock, VaultUnlockGuard,
};
use super::*;
use crate::provider_account_copy::{
    failure, AccountCopyInstall, ProviderAccountCopyBinding, ProviderAccountCopyCredential,
    ProviderAccountCopyOutcome, ProviderAccountCopyReceipt, ProviderAccountCopyWait,
    MAX_COPY_CREDENTIAL_BYTES, PROVIDER_ACCOUNT_COPY_CAPABILITY,
};

pub fn unlocked(config: &crate::config::DaemonConfig) -> Result<(), DaemonError> {
    if config.user_config.credential_vault.backend
        == crate::config::CredentialVaultBackend::CharioxEncrypted
        && !crate::secret::chariox_encrypted_vault_status(expand_vault_path(
            &config.user_config.credential_vault.path,
        ))
        .map_err(|_| failure("provider_account_copy_vault_unreadable"))?
        .unlocked
    {
        return Err(failure("provider_account_copy_vault_locked"));
    }
    Ok(())
}

/// A kernel enrolled by its owner holds a kernel credential and its pinned identity. A kernel
/// that enrolled with its machine credential alone holds no kernel credential, and the identity
/// Cloud pinned for its machine is the relay key it runs with; the install path below verifies
/// that key against the binding.
pub fn resolve_enrolled_target_key_thumbprint(
    peers: &[crate::managed_context::owner_authority::AccountCopyPeer],
    target_kernel_id: &str,
) -> Result<String, DaemonError> {
    peers
        .iter()
        .find(|peer| peer.target.kernel_id == target_kernel_id)
        .map(|peer| peer.target.key_thumbprint.clone())
        .filter(|thumbprint| !thumbprint.trim().is_empty())
        .ok_or_else(|| failure("provider_account_copy_unauthorized"))
}

pub fn receiver_enrolled(
    profile: &crate::config::PersistedCloudRelayProfile,
    daemon_id: &str,
    target_key_thumbprint: &str,
) -> bool {
    let has = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.is_empty());
    let kernel = has(&profile.kernel_credential)
        && profile.kernel_id.as_deref() == Some(daemon_id)
        && profile.kernel_public_key_thumbprint.as_deref() == Some(target_key_thumbprint);
    let machine_enrolled = profile.kernel_credential.is_none()
        && profile.kernel_id.is_none()
        && profile.kernel_public_key_thumbprint.is_none()
        && has(&profile.machine_credential);
    kernel || machine_enrolled
}

#[derive(Clone, Copy)]
enum CopyCompletion {
    Installed,
    MayWait,
}

impl KernelRuntimeState {
    /// Internal admission callers need a completed install, never a pending copy.
    pub async fn copy_provider_account_to_kernel(
        &self,
        caller: &str,
        request: crate::local::CopyProviderAccountToKernelRequest,
    ) -> Result<ProviderAccountCopyReceipt, DaemonError> {
        match self
            .copy_account(caller, request, CopyCompletion::Installed)
            .await?
        {
            ProviderAccountCopyOutcome::Installed(receipt) => Ok(receipt),
            ProviderAccountCopyOutcome::Waiting(_) => {
                Err(failure("provider_account_copy_target_vault_locked"))
            }
        }
    }

    pub async fn begin_provider_account_copy_to_kernel(
        &self,
        caller: &str,
        request: crate::local::CopyProviderAccountToKernelRequest,
    ) -> Result<ProviderAccountCopyOutcome, DaemonError> {
        self.copy_account(caller, request, CopyCompletion::MayWait)
            .await
    }

    async fn copy_account(
        &self,
        caller: &str,
        request: crate::local::CopyProviderAccountToKernelRequest,
        completion: CopyCompletion,
    ) -> Result<ProviderAccountCopyOutcome, DaemonError> {
        let config = self.config_snapshot().await;
        if caller != crate::session::DEFAULT_LOCAL_USER_ID
            && config
                .cloud_relay
                .as_ref()
                .is_none_or(|profile| profile.user_id != caller)
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        let target_key_thumbprint = if request.target_key_thumbprint.trim().is_empty() {
            if request.target_kernel_id == config.daemon_id {
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
            } else {
                let peers =
                    crate::managed_context::owner_authority::account_copy_peers(&config).await?;
                resolve_enrolled_target_key_thumbprint(&peers, &request.target_kernel_id)?
            }
        } else {
            request.target_key_thumbprint
        };
        let binding = ProviderAccountCopyBinding {
            operation_id: request.operation_id,
            provider: request.provider,
            source_profile_id: request.account_profile,
            source_kernel_id: config.daemon_id.clone(),
            source_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &config.relay_public_key,
            ),
            target_kernel_id: request.target_kernel_id,
            target_key_thumbprint,
            replace: request.replace,
        };
        binding.validate()?;
        let owner = self.provider_account_authority_owner_user_id(caller);
        let profile = self
            .provider_account_profile_registry()
            .ensure_copy_source_profile(&owner, &binding.provider, &binding.source_profile_id)?;
        if binding.target_kernel_id == config.daemon_id {
            if caller != crate::session::DEFAULT_LOCAL_USER_ID
                && config
                    .cloud_relay
                    .as_ref()
                    .is_none_or(|profile| profile.user_id != caller)
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            let profiles = self.provider_account_profile_registry().clone();
            let receipt = tokio::task::spawn_blocking(move || {
                profiles.install_account_link(&owner, &binding)
            })
            .await
            .map_err(|_| failure("provider_account_copy_install_failed"))??;
            self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.record_room_list_change();
            return Ok(ProviderAccountCopyOutcome::Installed(receipt));
        }
        if binding.provider == "claude"
            && !crate::provider::provider_account_credential_uses_vault(
                &owner,
                &binding.provider,
                &self
                    .provider_account_profile_registry()
                    .credential_source_profile_id(&owner, &binding.provider, &profile.profile_id)?,
            )
            .map_err(|_| failure("provider_account_copy_profile"))?
        {
            return Err(failure("provider_account_copy_profile"));
        }
        let slice_target = self.owned_local_docker_slice_for_copy(&config, &binding);
        let is_local_docker_slice = slice_target.is_some();
        let (transport_config, relay_route, peer) = if let Some(slice) = slice_target.as_ref() {
            self.resolve_local_docker_slice_copy_peer(&config, caller, slice, &binding)
                .await?
        } else {
            let enrollment = config
                .cloud_relay
                .as_ref()
                .ok_or_else(|| failure("provider_account_copy_unauthorized"))?;
            if ![
                crate::session::DEFAULT_LOCAL_USER_ID,
                enrollment.user_id.as_str(),
            ]
            .contains(&caller)
                || enrollment.user_id.is_empty()
                || enrollment.realm_id.is_empty()
                || enrollment.kernel_id.as_deref() != Some(config.daemon_id.as_str())
                || enrollment.kernel_public_key_thumbprint.as_deref()
                    != Some(
                        crate::runtime::terminal_pairings::public_key_thumbprint(
                            &config.relay_public_key,
                        )
                        .as_str(),
                    )
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            let enrolled = crate::managed_context::owner_authority::authorize_account_copy_peer(
                &config, &binding,
            )
            .await?;
            // Discovery uses the authenticated owner's fresh visible target set.
            // A path to an admin socket is never peer enrollment or ownership proof.
            if !self.owned.relay_peer_client.is_connected().await {
                return Err(failure("provider_account_copy_unavailable"));
            }
            let peer = crate::transport::relay_discovery::find_live_kernel(
                &config,
                &binding.target_kernel_id,
            )
            .await
            .map_err(|_| failure("provider_account_copy_unavailable"))?;
            if peer.public_key != enrolled.relay_public_key
                || peer.kernel_id != binding.target_kernel_id
                || crate::runtime::terminal_pairings::public_key_thumbprint(&peer.public_key)
                    != binding.target_key_thumbprint
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            (
                config.clone(),
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                peer,
            )
        };
        use super::provider_account_copy_wait::AccountCopyReuse;
        let reuse = match self.existing_account_copy(&owner, &binding) {
            Err(error)
                if !matches!(
                    &error,
                    DaemonError::ProviderAccountCopy {
                        code: "provider_account_copy_cancelled",
                        ..
                    }
                ) =>
            {
                return Err(error)
            }
            other => other,
        };
        if let Ok(AccountCopyReuse::Cached(ProviderAccountCopyOutcome::Installed(receipt))) = &reuse
        {
            return Ok(ProviderAccountCopyOutcome::Installed(receipt.clone()));
        }
        if !peer
            .capabilities
            .iter()
            .any(|c| c == PROVIDER_ACCOUNT_COPY_CAPABILITY)
        {
            return Err(crate::provider_account_copy::failure_with_message(
                "provider_account_copy_unsupported",
                "The target kernel does not advertise provider account copy support; upgrade the target kernel before retrying.",
            ));
        }
        if !crate::provider_account_copy::kernel_handles_copy_of(
            &binding.provider,
            &peer.capabilities,
        ) {
            return Err(crate::provider_account_copy::failure_with_message(
                "provider_account_copy_unsupported",
                format!(
                    "The target kernel does not advertise {} account copy support; upgrade the target kernel before retrying.",
                    binding.provider
                ),
            ));
        }
        let target = ClientTarget {
            daemon_id: Some(peer.kernel_id.clone()),
            daemon_alias: None,
        };
        let probe = self
            .owned
            .relay_peer_client
            .send_peer_request_to_known_kernel(
                relay_route,
                &transport_config,
                target,
                &peer.public_key,
                RelayPeerRequest::Ping {
                    value: "provider-account-copy".into(),
                },
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(Duration::from_secs(10)),
            )
            .await
            .map_err(|error| {
                crate::provider_account_copy::peer_request_failure(
                    &error,
                    None,
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                )
            })?;
        let target_peer_protocol = crate::provider_account_copy::check_target_peer_protocol(
            &binding.target_kernel_id,
            &probe,
            // Not this kernel's own number: a borrowed agent on a machine that was not updated yet
            // needs its account there too, and the copy messages are the same since 481.
            crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION,
        )?;
        let read_receipt = {
            let state = self.clone();
            let original = config.clone();
            let transport = transport_config.clone();
            let binding = binding.clone();
            let key = peer.public_key.clone();
            move || {
                let state = state.clone();
                let original = original.clone();
                let transport = transport.clone();
                let binding = binding.clone();
                let key = key.clone();
                async move {
                    state
                        .read_copy_receipt_from_peer(
                            &original,
                            &transport,
                            relay_route,
                            &binding,
                            &key,
                            Some(target_peer_protocol),
                            is_local_docker_slice,
                        )
                        .await
                }
            }
        };
        if let Some(receipt) = read_receipt().await? {
            self.remember_committed_account_copy_receipt(&owner, &binding, &receipt)?;
            return Ok(ProviderAccountCopyOutcome::Installed(receipt));
        }
        // Re-read the reservation after the network await. A known reservation that
        // expired or was collected cannot fall through to a fresh install.
        let was_reserved = !matches!(&reuse, Ok(AccountCopyReuse::Fresh));
        reuse?;
        match self.existing_account_copy(&owner, &binding)? {
            AccountCopyReuse::Cached(copy) => {
                if matches!(
                    (&completion, &copy),
                    (
                        CopyCompletion::Installed,
                        ProviderAccountCopyOutcome::Waiting(_)
                    )
                ) {
                    return Err(failure("provider_account_copy_target_vault_locked"));
                }
                return Ok(copy);
            }
            AccountCopyReuse::Retry => {}
            AccountCopyReuse::Fresh if was_reserved => {
                return Err(failure("provider_account_copy_cancelled"))
            }
            AccountCopyReuse::Fresh => {}
        }
        let (credential, account_metadata) = {
            let owner = owner.clone();
            let _unlock = vault_unlock_request_lock(&expand_vault_path(
                &config.user_config.credential_vault.path,
            ))
            .lock_owned()
            .await;
            if binding.provider == "claude" {
                unlocked(&config)?;
            }
            let profiles = self.provider_account_profile_registry().clone();
            let source_config = config.clone();
            let source_binding = binding.clone();
            tokio::task::spawn_blocking(move || {
                let credential = profiles.export_account_copy_credential(
                    &source_config,
                    &owner,
                    &source_binding.provider,
                    &source_binding.source_profile_id,
                )?;
                let metadata = profiles
                    .export_account_copy_metadata(
                        &owner,
                        &source_binding.provider,
                        &source_binding.source_profile_id,
                    )
                    .ok();
                Ok::<_, DaemonError>((credential, metadata))
            })
            .await
            .map_err(|_| failure("provider_account_copy_install_failed"))??
        };
        // Only send `account_metadata` when the receiving peer understands peer protocol >= 499.
        let account_metadata = (target_peer_protocol
            >= super::provider_account_rename::RENAME_PROVIDER_ACCOUNT_PEER_PROTOCOL_VERSION)
            .then_some(account_metadata)
            .flatten();
        let target_label = peer
            .kernel_alias
            .or(peer.relay_alias)
            .unwrap_or_else(|| peer.kernel_id.clone());
        let send_copy = {
            let state = self.clone();
            let binding = binding.clone();
            let transport = transport_config.clone();
            move |resume_after_unlock| {
                let state = state.clone();
                let config = config.clone();
                let transport = transport.clone();
                let public_key = peer.public_key.clone();
                let binding = binding.clone();
                let credential = credential.clone();
                let account_metadata = account_metadata.clone();
                async move {
                    if resume_after_unlock {
                        let current = state.config_snapshot().await;
                        if current.relay_public_key != config.relay_public_key
                            || current
                                .cloud_relay
                                .as_ref()
                                .map(|p| (&p.user_id, &p.realm_id))
                                != config
                                    .cloud_relay
                                    .as_ref()
                                    .map(|p| (&p.user_id, &p.realm_id))
                        {
                            return Err(failure("provider_account_copy_unauthorized"));
                        }
                        if is_local_docker_slice {
                            if state
                                .owned_local_docker_slice_for_copy(&current, &binding)
                                .is_none()
                            {
                                return Err(failure("provider_account_copy_unauthorized"));
                            }
                        } else {
                            crate::managed_context::owner_authority::authorize_account_copy_peer(
                                &current, &binding,
                            )
                            .await?;
                        }
                    }
                    state
                        .owned
                        .relay_peer_client
                        .send_peer_request_to_known_kernel(
                            relay_route,
                            &transport,
                            ClientTarget {
                                daemon_id: Some(binding.target_kernel_id.clone()),
                                daemon_alias: None,
                            },
                            &public_key,
                            RelayPeerRequest::InstallProviderAccountCopy {
                                binding,
                                token_issued_at_ms: credential.token_issued_at_ms(),
                                credential,
                                resume_after_unlock,
                                account_metadata,
                            },
                            crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                                Duration::from_secs(90),
                            ),
                        )
                        .await
                        .map_err(|error| {
                            crate::provider_account_copy::peer_request_failure(
                                &error,
                                Some(target_peer_protocol),
                                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                            )
                        })
                }
            }
        };
        let result = match send_copy(false).await? {
            RelayPeerResponse::ProviderAccountCopyInstalled { receipt }
                if receipt == ProviderAccountCopyReceipt::installed(&binding) =>
            {
                Ok(ProviderAccountCopyOutcome::Installed(receipt))
            }
            RelayPeerResponse::ProviderAccountCopyTargetVaultLocked { expires_at_ms } => {
                if matches!(completion, CopyCompletion::Installed) {
                    Err(failure("provider_account_copy_target_vault_locked"))
                } else {
                    let wait = ProviderAccountCopyWait {
                        operation_id: binding.operation_id.clone(),
                        source_kernel_id: binding.source_kernel_id.clone(),
                        target_kernel_id: binding.target_kernel_id.clone(),
                        target_label,
                        expires_at_ms,
                    };
                    let result = self.wait_for_account_copy(
                        owner.clone(),
                        binding.clone(),
                        wait,
                        move || send_copy(true),
                        read_receipt,
                    );
                    self.notify_account_copy_progress();
                    result
                }
            }
            RelayPeerResponse::ProviderAccountCopyFailed { code } => {
                Err(install_peer_failure(&code))
            }
            _ => Err(failure("provider_account_copy_unsupported")),
        };
        self.remember_account_copy_retry(&owner, &binding, &result);
        result
    }

    fn owned_local_docker_slice_for_copy(
        &self,
        config: &crate::config::DaemonConfig,
        binding: &ProviderAccountCopyBinding,
    ) -> Option<crate::slice::SliceRecord> {
        let slice = self
            .owned
            .slice_store
            .resolve_by_worker_kernel_ref(&binding.target_kernel_id)?;
        let matches_worker = slice.worker_kernel_id.as_deref()
            == Some(binding.target_kernel_id.as_str())
            || (slice.worker_kernel_id.is_none()
                && slice.worker_kernel_ref == binding.target_kernel_id);
        (slice.backend == crate::slice::SliceBackendKind::LocalDocker
            && slice.owner_kernel_id == config.daemon_id
            && slice.owner_machine_id == config.host_machine_id
            && matches_worker
            && matches!(
                slice.status,
                crate::slice::SliceStatus::Starting | crate::slice::SliceStatus::Running
            ))
        .then_some(slice)
    }

    async fn resolve_local_docker_slice_copy_peer(
        &self,
        config: &crate::config::DaemonConfig,
        caller: &str,
        slice: &crate::slice::SliceRecord,
        binding: &ProviderAccountCopyBinding,
    ) -> Result<
        (
            crate::config::DaemonConfig,
            crate::transport::relay_ports::PeerRelayRoute,
            chariox_relay::protocol::RelayKernelPresence,
        ),
        DaemonError,
    > {
        let (transport_config, relay_route, discovery) = if let Some(endpoint) = slice
            .relay_endpoint
            .as_ref()
            .filter(|endpoint| endpoint.private)
        {
            let mut transport = config.clone();
            transport.apply_remote_relay_override(
                endpoint.url.clone(),
                crate::slice::local_docker_private_relay_token(slice),
            );
            transport.cloud_relay = None;
            if !self
                .owned
                .relay_peer_client
                .is_connected_for_config(&transport)
                .await
            {
                return Err(failure("provider_account_copy_unavailable"));
            }
            let discovery = transport.clone();
            (
                transport,
                crate::transport::relay_ports::PeerRelayRoute::ConnectedForConfigOnly,
                discovery,
            )
        } else {
            if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(config) {
                let enrollment = config
                    .cloud_relay
                    .as_ref()
                    .ok_or_else(|| failure("provider_account_copy_unauthorized"))?;
                if ![
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    enrollment.user_id.as_str(),
                ]
                .contains(&caller)
                    || enrollment.user_id.is_empty()
                    || enrollment.realm_id.is_empty()
                    || enrollment.kernel_id.as_deref() != Some(config.daemon_id.as_str())
                    || enrollment.machine_id.as_deref() != Some(slice.owner_machine_id.as_str())
                    || enrollment.kernel_public_key_thumbprint.as_deref()
                        != Some(
                            crate::runtime::terminal_pairings::public_key_thumbprint(
                                &config.relay_public_key,
                            )
                            .as_str(),
                        )
                    || crate::slice::require_hosted_slice_worker_ref(
                        &slice.worker_kernel_ref,
                        &slice.owner_machine_id,
                    )
                    .is_err()
                {
                    return Err(failure("provider_account_copy_unauthorized"));
                }
            }
            if !self.owned.relay_peer_client.is_connected().await {
                return Err(failure("provider_account_copy_unavailable"));
            }
            let discovery = if let Some(profile) =
                crate::runtime::cloud_relay_control::active_cloud_profile(config)
            {
                let token = crate::runtime::cloud_api_client::issue_cloud_slice_discovery_token(
                    profile,
                    &config.daemon_id,
                    &slice.worker_kernel_ref,
                )
                .await
                .map_err(|_| failure("provider_account_copy_unavailable"))?;
                crate::transport::relay_discovery::with_metadata_token(config, token.token)
            } else {
                crate::transport::relay_discovery::metadata_discovery_config(config)
                    .await
                    .map_err(|_| failure("provider_account_copy_unavailable"))?
            };
            (
                config.clone(),
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                discovery,
            )
        };
        let peer = crate::transport::relay_discovery::get_live_kernel(
            &discovery,
            &binding.target_kernel_id,
        )
        .await
        .map_err(|_| failure("provider_account_copy_unavailable"))?;
        if peer.kernel_id != binding.target_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(&peer.public_key)
                != binding.target_key_thumbprint
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        Ok((transport_config, relay_route, peer))
    }

    fn pinned_slice_copy_home(
        &self,
        config: &crate::config::DaemonConfig,
    ) -> Option<super::slice_home_pin::ProvisionedHome> {
        if let Some(home) = self.slice_home() {
            return Some(home);
        }
        if config.cloud_relay.is_some() || config.managed_slice_relay_owner_public_key.is_some() {
            return None;
        }
        config
            .room_environment_worker_binding
            .as_ref()
            .map(|binding| super::slice_home_pin::ProvisionedHome {
                kernel_id: binding.home_kernel_id.clone(),
                public_key: binding.home_public_key.clone(),
            })
    }

    fn private_slice_copy_home_kernel_id(config: &crate::config::DaemonConfig) -> Option<String> {
        if config.cloud_relay.is_some()
            || config.managed_slice_relay_owner_public_key.is_some()
            || config.room_environment_worker_binding.is_some()
        {
            return None;
        }
        let relay_url = config.relay_url.as_deref()?;
        let parsed = url::Url::parse(relay_url).ok()?;
        if !matches!(parsed.scheme(), "ws" | "wss")
            || !matches!(parsed.host_str(), Some("127.0.0.1" | "::1" | "localhost"))
        {
            return None;
        }
        let slice_id = std::env::var("CHARIOX_SLICE_ID").ok()?;
        let owner_kernel_id = std::env::var("CHARIOX_SLICE_OWNER_KERNEL_ID").ok()?;
        if slice_id.trim().is_empty() || owner_kernel_id.trim().is_empty() {
            return None;
        }
        let expected_token = format!("slice-local-{owner_kernel_id}-{slice_id}");
        (config.relay_token.as_deref() == Some(expected_token.as_str())).then_some(owner_kernel_id)
    }

    /// True when this kernel is a local Docker slice receiving a tracked account copy over a
    /// private relay from its own home kernel (no Cloud profile, pinned home key or private
    /// slice-local token).
    pub fn is_admitted_private_slice_copy_home(
        &self,
        source_kernel: &str,
        source_key: &str,
    ) -> bool {
        let config = self.owned.config_projection.snapshot();
        if config.cloud_relay.is_some() {
            return false;
        }
        if let Some(home) = self.pinned_slice_copy_home(&config) {
            return home.kernel_id == source_kernel && home.public_key == source_key;
        }
        Self::private_slice_copy_home_kernel_id(&config).as_deref() == Some(source_kernel)
    }

    fn admitted_copy_receiver_owner(
        &self,
        config: &crate::config::DaemonConfig,
        source_kernel: &str,
        source_key: &str,
        identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
        binding: &ProviderAccountCopyBinding,
    ) -> Result<String, DaemonError> {
        binding.validate()?;
        if source_kernel != binding.source_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(source_key)
                != binding.source_key_thumbprint
            || config.daemon_id != binding.target_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
                != binding.target_key_thumbprint
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        if let Some(profile) = config.cloud_relay.as_ref() {
            let identity = identity.ok_or_else(|| failure("provider_account_copy_unauthorized"))?;
            if profile.user_id.is_empty()
                || identity.user_id.as_deref() != Some(profile.user_id.as_str())
                || identity.realm_id != profile.realm_id
                || profile.realm_id.is_empty()
                || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
                || !receiver_enrolled(profile, &config.daemon_id, &binding.target_key_thumbprint)
                || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                    && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                        != Some(source_kernel))
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            return Ok(profile.user_id.clone());
        }
        if let Some(identity) = identity {
            if identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                    != Some(source_kernel)
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
        }
        if let Some(home) = self.pinned_slice_copy_home(config) {
            if home.kernel_id == source_kernel && home.public_key == source_key {
                return Ok(crate::session::DEFAULT_LOCAL_USER_ID.to_string());
            }
            return Err(failure("provider_account_copy_unauthorized"));
        }
        if identity.is_none()
            && Self::private_slice_copy_home_kernel_id(config).as_deref() == Some(source_kernel)
        {
            return Ok(crate::session::DEFAULT_LOCAL_USER_ID.to_string());
        }
        Err(failure("provider_account_copy_unauthorized"))
    }

    pub async fn read_provider_account_copy_receipt(
        &self,
        source_kernel: &str,
        source_key: &str,
        identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
        binding: ProviderAccountCopyBinding,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let config = self.config_snapshot().await;
        let enrolled_owner = self.admitted_copy_receiver_owner(
            &config,
            source_kernel,
            source_key,
            identity,
            &binding,
        )?;
        let owner = self.provider_account_authority_owner_user_id(&enrolled_owner);
        self.check_account_copy_receipt_binding(&owner, &binding)?;
        let receipt = self
            .provider_account_profile_registry()
            .committed_account_copy_receipt(&owner, &binding, None)?;
        Ok(RelayPeerResponse::ProviderAccountCopyReceiptRead { receipt })
    }

    async fn authorize_copy_receipt_source(
        &self,
        original: &crate::config::DaemonConfig,
        binding: &ProviderAccountCopyBinding,
        target_key: &str,
        is_local_docker_slice: bool,
    ) -> Result<(), DaemonError> {
        let same_source = |current: &crate::config::DaemonConfig| {
            current.daemon_id == original.daemon_id
                && current.host_machine_id == original.host_machine_id
                && current.relay_public_key == original.relay_public_key
                && current.cloud_relay.as_ref().map(|p| {
                    (
                        &p.user_id,
                        &p.realm_id,
                        &p.machine_id,
                        &p.kernel_id,
                        &p.kernel_public_key_thumbprint,
                    )
                }) == original.cloud_relay.as_ref().map(|p| {
                    (
                        &p.user_id,
                        &p.realm_id,
                        &p.machine_id,
                        &p.kernel_id,
                        &p.kernel_public_key_thumbprint,
                    )
                })
        };
        let current = self.config_snapshot().await;
        if !same_source(&current) {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        if is_local_docker_slice {
            if self
                .owned_local_docker_slice_for_copy(&current, binding)
                .is_none()
            {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            return Ok(());
        }
        let peer =
            crate::managed_context::owner_authority::authorize_account_copy_peer(&current, binding)
                .await?;
        // The directory lookup awaits: recheck enrollment identity before accepting it.
        let rechecked = self.config_snapshot().await;
        if !same_source(&rechecked) || peer.relay_public_key != target_key {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_copy_receipt_from_peer(
        &self,
        original: &crate::config::DaemonConfig,
        transport_config: &crate::config::DaemonConfig,
        relay_route: crate::transport::relay_ports::PeerRelayRoute,
        binding: &ProviderAccountCopyBinding,
        target_key: &str,
        target_peer_protocol: Option<u32>,
        is_local_docker_slice: bool,
    ) -> Result<Option<ProviderAccountCopyReceipt>, DaemonError> {
        self.authorize_copy_receipt_source(original, binding, target_key, is_local_docker_slice)
            .await?;
        let response = self
            .owned
            .relay_peer_client
            .send_peer_request_to_known_kernel(
                relay_route,
                transport_config,
                ClientTarget {
                    daemon_id: Some(binding.target_kernel_id.clone()),
                    daemon_alias: None,
                },
                target_key,
                RelayPeerRequest::ReadProviderAccountCopyReceipt {
                    binding: binding.clone(),
                },
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(Duration::from_secs(10)),
            )
            .await
            .map_err(|error| {
                crate::provider_account_copy::peer_request_failure(
                    &error,
                    target_peer_protocol,
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                )
            })?;
        self.authorize_copy_receipt_source(original, binding, target_key, is_local_docker_slice)
            .await?;
        match response {
            RelayPeerResponse::ProviderAccountCopyReceiptRead { receipt }
                if receipt
                    .as_ref()
                    .is_none_or(|r| r == &ProviderAccountCopyReceipt::installed(binding)) =>
            {
                Ok(receipt)
            }
            RelayPeerResponse::ProviderAccountCopyFailed { code } => {
                Err(install_peer_failure(&code))
            }
            _ => Err(failure("provider_account_copy_unsupported")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn install_provider_account_copy(
        &self,
        source_kernel: &str,
        source_key: &str,
        identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
        binding: ProviderAccountCopyBinding,
        credential: ProviderAccountCopyCredential,
        resume_after_unlock: bool,
        account_metadata: Option<crate::provider_account_copy::ProviderAccountCopyMetadata>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let config = self.config_snapshot().await;
        let enrolled_owner = self.admitted_copy_receiver_owner(
            &config,
            source_kernel,
            source_key,
            identity,
            &binding,
        )?;
        if !crate::provider_account_copy::provider_supports_account_copy(&binding.provider) {
            return Err(crate::provider_account_copy::unsupported_provider_copy(
                &binding.provider,
            ));
        }
        if credential.value().is_empty() || credential.value().len() > MAX_COPY_CREDENTIAL_BYTES {
            return Err(failure("invalid_request"));
        }
        let owner = self.provider_account_authority_owner_user_id(&enrolled_owner);
        let profiles = self.provider_account_profile_registry().clone();
        let vault_path = expand_vault_path(&config.user_config.credential_vault.path);
        let unlock = vault_unlock_request_lock(&vault_path).lock_owned().await;
        self.check_account_copy_receipt_binding(&owner, &binding)?;
        if let Some(receipt) =
            profiles.committed_account_copy_receipt(&owner, &binding, Some(&credential))?
        {
            return Ok(RelayPeerResponse::ProviderAccountCopyInstalled { receipt });
        }
        // Native Codex, OpenCode and Antigravity logins live only in their own stores:
        // their copies neither need nor change the target Vault.
        let uses_vault = crate::provider_account_copy::copy_uses_target_vault(&binding.provider);
        let lease = if uses_vault {
            let encrypted = config.user_config.credential_vault.backend
                == crate::config::CredentialVaultBackend::CharioxEncrypted;
            let locked = match unlocked(&config) {
                Ok(()) => {
                    encrypted
                        && crate::secret::chariox_vault_held_for_another(&vault_path, None)
                            .map_err(|_| failure("provider_account_copy_vault_unreadable"))?
                }
                Err(DaemonError::ProviderAccountCopy {
                    code: "provider_account_copy_vault_locked",
                    ..
                }) => true,
                Err(error) => return Err(error),
            };
            if let Some(expires_at_ms) = self
                .account_copy_unlock_gate(&enrolled_owner, &binding, locked, resume_after_unlock)
                .await?
            {
                return Ok(RelayPeerResponse::ProviderAccountCopyTargetVaultLocked {
                    expires_at_ms,
                });
            }
            if encrypted {
                VaultUnlockGuard::for_existing_unlock(
                    vault_path,
                    &format!("account-copy:{}", binding.operation_id),
                )
                .map_err(|_| failure("provider_account_copy_vault_unreadable"))?
                .ok_or_else(|| failure("provider_account_copy_vault_locked"))?
            } else {
                VaultUnlockGuard::not_required()
            }
        } else {
            VaultUnlockGuard::not_required()
        };
        if uses_vault {
            self.claim_account_copy_unlock(&binding, resume_after_unlock)
                .await?;
        }
        let source_machine_label = if config.cloud_relay.is_some() {
            crate::managed_context::owner_authority::account_copy_peers(&config)
                .await
                .ok()
                .and_then(|peers| {
                    peers
                        .into_iter()
                        .find(|entry| entry.target.kernel_id == binding.source_kernel_id)
                        .and_then(|entry| {
                            entry
                                .label
                                .map(|value| value.trim().to_string())
                                .filter(|value| !value.is_empty())
                        })
                })
        } else {
            None
        };
        let result = tokio::task::spawn_blocking(move || {
            let _unlock = unlock;
            let _lease = lease;
            if uses_vault {
                unlocked(&config)?;
            }
            let installed = profiles.install_account_copy_with_metadata(
                &config,
                &owner,
                &binding,
                &credential,
                None,
                source_machine_label.as_deref(),
                account_metadata.as_ref(),
            )?;
            if !uses_vault {
                if let AccountCopyInstall::Fresh(receipt) = &installed {
                    // Verified copies record the services the login holds.
                    if crate::provider::provider_descriptor(&receipt.provider).is_some_and(
                        |descriptor| descriptor.capabilities.verifies_account_copy_by_auth_status,
                    ) {
                        let _ = crate::local::provider_requests::observe_provider_auth_status(
                            &profiles,
                            &owner,
                            &receipt.provider,
                            &receipt.account_profile,
                            &config,
                        );
                    }
                }
                return Ok(installed);
            }

            // "Ask every time": the owner's unlock covered this one copy.
            let vault = &config.user_config.credential_vault;
            if vault.backend == crate::config::CredentialVaultBackend::CharioxEncrypted
                && vault.unlock_policy == crate::config::CredentialVaultUnlockPolicy::Always
            {
                crate::secret::lock_chariox_encrypted_vault(expand_vault_path(&vault.path))?;
                crate::secret::clear_vault_secret_process_cache()?;
            }
            Ok::<_, DaemonError>(installed)
        })
        .await
        .map_err(|_| failure("provider_account_copy_install_failed"))?;
        let receipt = match result? {
            AccountCopyInstall::Replay(receipt) => {
                return Ok(RelayPeerResponse::ProviderAccountCopyInstalled { receipt })
            }
            AccountCopyInstall::Fresh(receipt) => receipt,
        };
        if crate::provider::canonical_provider_family(&receipt.provider) == Some("claude") {
            self.mark_claude_account_runs_settings_stale(
                &receipt.account_profile,
                crate::account_profile::ClaudeAccountMode::Standard,
            );
        }
        self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        self.record_room_list_change();
        Ok(RelayPeerResponse::ProviderAccountCopyInstalled { receipt })
    }
}

pub fn install_peer_failure(code: &str) -> DaemonError {
    match code {
        "provider_account_copy_vault_locked" => {
            failure("provider_account_copy_target_vault_locked")
        }
        "provider_account_copy_vault_unreadable" => {
            failure("provider_account_copy_target_vault_unreadable")
        }
        "provider_account_copy_credential_unreadable" => {
            failure("provider_account_copy_target_credential_unreadable")
        }
        _ => super::provider_account_copy_offer::copy_peer_failure(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Vault state a client shows for a kernel is the state the kernel's copy
    /// admission sees: both read the same status of the configured path.
    #[test]
    fn copy_admission_sees_the_vault_state_the_status_reports() {
        let root = crate::test_support::TestWorktree::new("copy-admission-vault-state");
        let vault = root.path().join("vault.json");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault.to_string_lossy().into_owned();
        let status = || {
            crate::secret::chariox_encrypted_vault_status(&config.user_config.credential_vault.path)
                .unwrap()
        };
        let admission = || match unlocked(&config) {
            Ok(()) => true,
            Err(DaemonError::ProviderAccountCopy {
                code: "provider_account_copy_vault_locked",
                ..
            }) => false,
            Err(other) => panic!("a readable Vault must not fail otherwise: {other}"),
        };

        // No Vault yet: waiting for a passphrase, never shown or treated as open.
        assert!(status().awaiting_passphrase);
        assert!(!status().unlocked);
        assert!(!admission());

        crate::secret::create_chariox_encrypted_vault_for_test(&vault, "fixture-pass").unwrap();
        assert!(!status().unlocked);
        assert!(!admission());

        crate::secret::unlock_chariox_encrypted_vault(
            &vault,
            "fixture-pass",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        assert!(status().unlocked);
        assert!(admission());

        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
        assert!(!status().unlocked);
        assert!(!admission());
    }
}

#[cfg(test)]
mod receiver_enrollment_tests {
    use super::receiver_enrolled;
    use crate::config::PersistedCloudRelayProfile;

    const THUMB: &str = "aa";
    fn kernel() -> PersistedCloudRelayProfile {
        PersistedCloudRelayProfile {
            kernel_id: Some("kernel-a".into()),
            kernel_credential: Some("kcred".into()),
            kernel_public_key_thumbprint: Some(THUMB.into()),
            ..Default::default()
        }
    }
    fn rented() -> PersistedCloudRelayProfile {
        PersistedCloudRelayProfile {
            machine_credential: Some("mcred_x".into()),
            ..Default::default()
        }
    }

    #[test]
    fn receiver_enrolled_cases() {
        {
            eprintln!("case: an_owner_enrolled_kernel_is_admitted_only_with_its_own_identity");
            assert!(receiver_enrolled(&kernel(), "kernel-a", THUMB));
            assert!(!receiver_enrolled(&kernel(), "kernel-b", THUMB));
            assert!(!receiver_enrolled(&kernel(), "kernel-a", "bb"));
            let mut empty = kernel();
            empty.kernel_credential = Some(String::new());
            assert!(!receiver_enrolled(&empty, "kernel-a", THUMB));
        }
        {
            eprintln!("case: an_unenrolled_or_half_enrolled_profile_is_refused");
            assert!(!receiver_enrolled(
                &PersistedCloudRelayProfile::default(),
                "k",
                THUMB
            ));
            let mut empty = rented();
            empty.machine_credential = Some(String::new());
            assert!(!receiver_enrolled(&empty, "k", THUMB));
            let mut half = rented();
            half.kernel_id = Some("kernel-r".into());
            assert!(!receiver_enrolled(&half, "kernel-r", THUMB));
        }
    }

    #[test]
    fn a_rented_machine_with_only_its_machine_credential_is_admitted() {
        assert!(receiver_enrolled(&rented(), "kernel-r", THUMB));
    }

    #[test]
    fn row3288_resolve_enrolled_target_key_thumbprint_uses_matching_peer_and_refuses_unknown() {
        use crate::managed_context::{
            outbound_service::ManagedContextTransferTarget, owner_authority::AccountCopyPeer,
        };
        let peers = vec![AccountCopyPeer {
            label: Some("Laptop".into()),
            target: ManagedContextTransferTarget {
                kernel_id: "kernel-laptop".into(),
                machine_id: "machine-laptop".into(),
                relay_realm_id: "realm-1".into(),
                relay_public_key: "pub-laptop".into(),
                key_thumbprint: "b".repeat(64),
            },
        }];
        assert_eq!(
            super::resolve_enrolled_target_key_thumbprint(&peers, "kernel-laptop").unwrap(),
            "b".repeat(64)
        );
        assert!(super::resolve_enrolled_target_key_thumbprint(&peers, "kernel-unknown").is_err());
    }
}
