// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Cross-machine delivery and reception of `"Change it everywhere"` provider account renames.
//!
//! Delivery is strictly non-blocking and offline-converging:
//! - Renaming locally always succeeds immediately even with offline peers or no relay.
//! - The open rename is persisted in `provider-accounts.json` until every enrolled peer of
//!   the same owner has acknowledged it.
//! - A peer running an older relay peer protocol (< 499) is left out without error; the open
//!   rename remains pending (and visible on `ProviderAccountProfile.pending_rename_peers`)
//!   until that peer upgrades to >= 499 and acknowledges it.

use super::*;
use crate::account_profile::{
    AccountLabelStamp, ProviderAccountIdentityMatch, ProviderAccountProfile,
    RemoteAccountRenameOutcome,
};

/// Minimum relay peer protocol version that implements `RelayPeerRequest::RenameProviderAccount`.
pub const RENAME_PROVIDER_ACCOUNT_PEER_PROTOCOL_VERSION: u32 = 499;

const RENAME_PEER_PING_TIMEOUT: Duration = Duration::from_secs(5);
const RENAME_PEER_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

impl KernelRuntimeState {
    pub async fn rename_provider_account_profile(
        &self,
        owner_user_id: &str,
        request: crate::local::api::RenameProviderAccountProfileRequest,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let config = self.config_snapshot().await;
        let registry = self.provider_account_profile_registry().clone();
        let owner = owner_user_id.to_string();
        let origin_kernel_id = config.daemon_id.clone();
        let (profile, pending) = tokio::task::spawn_blocking(move || {
            registry.rename_with_everywhere(
                &owner,
                &request.provider,
                &request.account_profile,
                &request.label,
                request.everywhere,
                &origin_kernel_id,
                crate::session::unix_epoch_ms(),
            )
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "rename provider account profile",
            message: error.to_string(),
        })??;

        if pending.is_some() {
            // Bounded best-effort push to currently online peers so connected machines update
            // immediately, without ever blocking on offline or older-protocol machines.
            let _ =
                tokio::time::timeout(Duration::from_secs(6), self.flush_pending_account_renames())
                    .await;
            // Re-read the profile so `pending_rename_peers` reflects the post-flush state.
            let updated = self
                .provider_account_profile_registry()
                .get(owner_user_id, &profile.provider, &profile.profile_id)
                .unwrap_or(profile);
            self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.record_room_list_change();
            return Ok(updated);
        }

        self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        self.record_room_list_change();
        Ok(profile)
    }

    /// Attempts to deliver every persisted open `"Change it everywhere"` rename to every
    /// enrolled same-owner peer that has not yet acknowledged it.
    ///
    /// Safe to call repeatedly (after rename, on relay connect/reconnect, and on periodic
    /// inventory refresh). Fast-exits immediately when no pending renames exist. Never fails
    /// or stalls when peers are offline or on an older relay peer protocol (< 499).
    pub async fn flush_pending_account_renames(&self) {
        let pending = match self
            .provider_account_profile_registry()
            .pending_account_renames()
        {
            Ok(list) if !list.is_empty() => list,
            _ => return,
        };
        let config = self.config_snapshot().await;
        if config.cloud_relay.is_none() || !self.owned.relay_peer_client.is_connected().await {
            return;
        }
        let Ok(peers) = crate::managed_context::owner_authority::account_copy_peers(&config).await
        else {
            return;
        };
        let remote_peers: Vec<_> = peers
            .into_iter()
            .filter(|entry| entry.target.kernel_id != config.daemon_id)
            .collect();
        let mut any_changed = false;

        for rename in pending {
            if remote_peers.is_empty() {
                // No other enrolled machines for this owner: nothing left to deliver.
                if self
                    .provider_account_profile_registry()
                    .record_pending_rename_delivery(&rename.stamp.op_id, &[], Vec::new(), true)
                    .unwrap_or(false)
                {
                    any_changed = true;
                }
                continue;
            }

            let mut newly_acked = Vec::new();
            let mut remaining_labels = Vec::new();
            let mut all_acked = true;

            for peer in &remote_peers {
                let peer_kernel_id = &peer.target.kernel_id;
                if rename.acked_kernel_ids.contains(peer_kernel_id) {
                    continue;
                }
                let peer_label = peer
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(peer_kernel_id.as_str())
                    .to_string();

                let live = match crate::transport::relay_discovery::find_live_kernel(
                    &config,
                    peer_kernel_id,
                )
                .await
                {
                    Ok(live) if live.kernel_id == *peer_kernel_id => live,
                    _ => {
                        // Peer is offline or unreachable right now: keep open without error.
                        all_acked = false;
                        remaining_labels.push(peer_label);
                        continue;
                    }
                };
                if crate::runtime::terminal_pairings::public_key_thumbprint(&live.public_key)
                    != peer.target.key_thumbprint
                {
                    all_acked = false;
                    remaining_labels.push(peer_label);
                    continue;
                }

                // Check peer protocol version before sending `RenameProviderAccount`:
                // an older kernel (< 499) keeps working and is left out of the rename
                // (staying open in `pending_rename_peers`) until it updates.
                let ping = self
                    .owned
                    .relay_peer_client
                    .send_peer_request_to_known_kernel(
                        crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                        &config,
                        ClientTarget {
                            daemon_id: Some(live.kernel_id.clone()),
                            daemon_alias: None,
                        },
                        &live.public_key,
                        RelayPeerRequest::Ping {
                            value: "provider-account-rename".into(),
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                            RENAME_PEER_PING_TIMEOUT,
                        ),
                    )
                    .await;
                let peer_protocol = match ping {
                    Ok(RelayPeerResponse::Pong {
                        daemon_id,
                        relay_peer_protocol_version: Some(version),
                        ..
                    }) if daemon_id == live.kernel_id => version,
                    _ => {
                        all_acked = false;
                        remaining_labels.push(peer_label);
                        continue;
                    }
                };
                if peer_protocol < RENAME_PROVIDER_ACCOUNT_PEER_PROTOCOL_VERSION {
                    all_acked = false;
                    remaining_labels.push(peer_label);
                    continue;
                }

                let reply = self
                    .owned
                    .relay_peer_client
                    .send_peer_request_to_known_kernel(
                        crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                        &config,
                        ClientTarget {
                            daemon_id: Some(live.kernel_id.clone()),
                            daemon_alias: None,
                        },
                        &live.public_key,
                        RelayPeerRequest::RenameProviderAccount {
                            identity: rename.identity.clone(),
                            label: rename.label.clone(),
                            stamp: rename.stamp.clone(),
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                            RENAME_PEER_REQUEST_TIMEOUT,
                        ),
                    )
                    .await;
                match reply {
                    Ok(RelayPeerResponse::ProviderAccountRenamed { outcome })
                        if outcome.settles_peer_delivery() =>
                    {
                        newly_acked.push(peer_kernel_id.clone());
                    }
                    _ => {
                        all_acked = false;
                        remaining_labels.push(peer_label);
                    }
                }
            }

            if self
                .provider_account_profile_registry()
                .record_pending_rename_delivery(
                    &rename.stamp.op_id,
                    &newly_acked,
                    remaining_labels,
                    all_acked,
                )
                .unwrap_or(false)
            {
                any_changed = true;
            }
        }

        if any_changed {
            self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.record_room_list_change();
        }
    }

    pub async fn handle_remote_provider_account_rename(
        &self,
        source_kernel: &str,
        source_key: &str,
        caller_identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
        account_identity: ProviderAccountIdentityMatch,
        label: String,
        stamp: AccountLabelStamp,
    ) -> RelayPeerResponse {
        let config = self.config_snapshot().await;
        let Some(enrolled_owner) = self.admitted_account_rename_sender_owner(
            &config,
            source_kernel,
            source_key,
            caller_identity,
        ) else {
            return RelayPeerResponse::ProviderAccountRenamed {
                outcome: RemoteAccountRenameOutcome::Unauthorized,
            };
        };
        let owner = self.provider_account_authority_owner_user_id(&enrolled_owner);
        let local_kernel_id = config.daemon_id.clone();
        let registry = self.provider_account_profile_registry().clone();
        let outcome = match tokio::task::spawn_blocking(move || {
            registry.apply_remote_rename(&owner, &local_kernel_id, &account_identity, &label, stamp)
        })
        .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) | Err(_) => {
                // Keep delivery unsettled on transient storage/task failure so sender retries.
                return RelayPeerResponse::ProviderAccountCopyFailed {
                    code: "provider_account_rename_failed".to_string(),
                };
            }
        };

        if outcome == RemoteAccountRenameOutcome::Applied {
            self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.record_room_list_change();
        }
        RelayPeerResponse::ProviderAccountRenamed { outcome }
    }

    fn admitted_account_rename_sender_owner(
        &self,
        config: &crate::config::DaemonConfig,
        source_kernel: &str,
        source_key: &str,
        identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
    ) -> Option<String> {
        if let Some(profile) = config.cloud_relay.as_ref() {
            let identity = identity?;
            if profile.user_id.is_empty()
                || profile.realm_id.is_empty()
                || identity.user_id.as_deref() != Some(profile.user_id.as_str())
                || identity.realm_id != profile.realm_id
                || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
                || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
                    && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                        != Some(source_kernel))
            {
                return None;
            }
            return Some(profile.user_id.clone());
        }
        if self.is_admitted_private_slice_copy_home(source_kernel, source_key) {
            return Some(crate::session::DEFAULT_LOCAL_USER_ID.to_string());
        }
        None
    }

    /// Marks any existing local Chariox Claude provider runs whose resolved account launch mode
    /// now differs from the run's provider as settings-stale without interrupting a running turn.
    pub fn mark_claude_account_runs_settings_stale(
        &self,
        _profile_id: &str,
        _mode: crate::account_profile::ClaudeAccountMode,
    ) {
        for session in self.owned.session_store.list_sessions() {
            for agent in self.owned.agent_store.get_session_agents(session.id()) {
                if crate::provider::canonical_provider_family(agent.provider()) != Some("claude") {
                    continue;
                }
                if let Some(run) = self
                    .owned
                    .provider_store
                    .get_run_for_agent(session.id(), agent.id())
                {
                    if !run.client_interface().is_chariox() {
                        continue;
                    }
                    let desired_provider = self
                        .owned
                        .provider_account_profiles
                        .resolve_claude_launch_provider(
                            agent.owner_user_id(),
                            run.provider(),
                            run.account_profile(),
                        );
                    if run.provider() != desired_provider {
                        let _ = self.owned.provider_store.mark_run_settings_stale(run.id());
                    }
                }
            }
        }
    }

    pub async fn set_provider_account_claude_mode(
        &self,
        owner_user_id: &str,
        request: crate::local::api::SetProviderAccountClaudeModeRequest,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let config = self.config_snapshot().await;
        let registry = self.provider_account_profile_registry().clone();
        let owner = owner_user_id.to_string();
        let origin_kernel_id = config.daemon_id.clone();
        let mode = request.claude_mode;
        let (profile, pending) = tokio::task::spawn_blocking(move || {
            registry.set_claude_mode_with_propagation(
                &owner,
                &request.provider,
                &request.account_profile,
                mode,
                request.everywhere,
                &origin_kernel_id,
                crate::session::unix_epoch_ms(),
            )
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "set claude account mode",
            message: error.to_string(),
        })??;

        self.mark_claude_account_runs_settings_stale(&profile.profile_id, mode);

        if pending.is_some() {
            let _ = tokio::time::timeout(
                Duration::from_secs(6),
                self.flush_pending_account_claude_modes(),
            )
            .await;
        }

        self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        self.record_room_list_change();
        Ok(profile)
    }

    /// Best-effort non-blocking cross-machine delivery of open Claude mode updates.
    /// Older peers (< `RELAY_PEER_PROTOCOL_VERSION`) are skipped cleanly without error.
    pub async fn flush_pending_account_claude_modes(&self) {
        let pending = match self
            .provider_account_profile_registry()
            .pending_claude_mode_updates()
        {
            Ok(list) if !list.is_empty() => list,
            _ => return,
        };
        let config = self.config_snapshot().await;
        if config.cloud_relay.is_none() || !self.owned.relay_peer_client.is_connected().await {
            return;
        }
        let Ok(peers) = crate::managed_context::owner_authority::account_copy_peers(&config).await
        else {
            return;
        };
        let remote_peers: Vec<_> = peers
            .into_iter()
            .filter(|entry| entry.target.kernel_id != config.daemon_id)
            .collect();
        let min_peer_version = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        let mut any_changed = false;

        for update in pending {
            if remote_peers.is_empty() {
                if self
                    .provider_account_profile_registry()
                    .record_pending_claude_mode_delivery(&update.stamp.op_id, &[], true)
                    .unwrap_or(false)
                {
                    any_changed = true;
                }
                continue;
            }
            let mut newly_acked = Vec::new();
            let mut all_acked = true;
            for peer in &remote_peers {
                let peer_kernel_id = &peer.target.kernel_id;
                if update.acked_kernel_ids.contains(peer_kernel_id) {
                    continue;
                }
                let live = match crate::transport::relay_discovery::find_live_kernel(
                    &config,
                    peer_kernel_id,
                )
                .await
                {
                    Ok(live) if live.kernel_id == *peer_kernel_id => live,
                    _ => {
                        all_acked = false;
                        continue;
                    }
                };
                if crate::runtime::terminal_pairings::public_key_thumbprint(&live.public_key)
                    != peer.target.key_thumbprint
                {
                    all_acked = false;
                    continue;
                }
                let ping = self
                    .owned
                    .relay_peer_client
                    .send_peer_request_to_known_kernel(
                        crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                        &config,
                        ClientTarget {
                            daemon_id: Some(live.kernel_id.clone()),
                            daemon_alias: None,
                        },
                        &live.public_key,
                        RelayPeerRequest::Ping {
                            value: "provider-account-claude-mode".into(),
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                            RENAME_PEER_PING_TIMEOUT,
                        ),
                    )
                    .await;
                let peer_version = match ping {
                    Ok(RelayPeerResponse::Pong {
                        daemon_id,
                        relay_peer_protocol_version: Some(version),
                        ..
                    }) if daemon_id == live.kernel_id => version,
                    _ => {
                        all_acked = false;
                        continue;
                    }
                };
                if peer_version < min_peer_version {
                    all_acked = false;
                    continue;
                }
                let response = self
                    .owned
                    .relay_peer_client
                    .send_peer_request_to_known_kernel(
                        crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                        &config,
                        ClientTarget {
                            daemon_id: Some(live.kernel_id.clone()),
                            daemon_alias: None,
                        },
                        &live.public_key,
                        RelayPeerRequest::SetProviderAccountClaudeMode {
                            identity: update.identity.clone(),
                            claude_mode: update.claude_mode,
                            stamp: update.stamp.clone(),
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                            RENAME_PEER_REQUEST_TIMEOUT,
                        ),
                    )
                    .await;
                match response {
                    Ok(RelayPeerResponse::ProviderAccountClaudeModeUpdated { outcome })
                        if outcome.settles_peer_delivery() =>
                    {
                        newly_acked.push(peer.target.kernel_id.clone());
                    }
                    _ => {
                        all_acked = false;
                    }
                }
            }
            if self
                .provider_account_profile_registry()
                .record_pending_claude_mode_delivery(&update.stamp.op_id, &newly_acked, all_acked)
                .unwrap_or(false)
            {
                any_changed = true;
            }
        }
        if any_changed {
            self.record_room_list_change();
        }
    }

    pub async fn handle_remote_provider_account_claude_mode(
        &self,
        source_kernel: &str,
        source_key: &str,
        caller_identity: Option<&chariox_relay::protocol::RelayCallerIdentity>,
        account_identity: ProviderAccountIdentityMatch,
        claude_mode: crate::account_profile::ClaudeAccountMode,
        stamp: AccountLabelStamp,
    ) -> RelayPeerResponse {
        let config = self.config_snapshot().await;
        let Some(enrolled_owner) = self.admitted_account_rename_sender_owner(
            &config,
            source_kernel,
            source_key,
            caller_identity,
        ) else {
            return RelayPeerResponse::ProviderAccountClaudeModeUpdated {
                outcome: RemoteAccountRenameOutcome::Unauthorized,
            };
        };
        let owner = self.provider_account_authority_owner_user_id(&enrolled_owner);
        let local_kernel_id = config.daemon_id.clone();
        let registry = self.provider_account_profile_registry().clone();
        let owner_for_stale = owner.clone();
        let outcome = match tokio::task::spawn_blocking(move || {
            registry.apply_remote_claude_mode(
                &owner,
                &local_kernel_id,
                &account_identity,
                claude_mode,
                stamp,
            )
        })
        .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) | Err(_) => {
                return RelayPeerResponse::ProviderAccountCopyFailed {
                    code: "provider_account_claude_mode_failed".to_string(),
                };
            }
        };

        if outcome == RemoteAccountRenameOutcome::Applied {
            if let Ok(profiles) = self
                .provider_account_profile_registry()
                .list(&owner_for_stale, Some("claude"))
            {
                for profile in profiles {
                    if profile.claude_mode == Some(claude_mode) {
                        self.mark_claude_account_runs_settings_stale(
                            &profile.profile_id,
                            claude_mode,
                        );
                    }
                }
            }
            self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.record_room_list_change();
        }
        RelayPeerResponse::ProviderAccountClaudeModeUpdated { outcome }
    }
}
