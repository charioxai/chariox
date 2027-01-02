//! Exact selected-account transfer before an existing worker profile changes.

use super::*;
use crate::account_profile::{
    ProviderAccountMaterializationState, ProviderAccountMaterializationStatus,
    ProviderAccountMaterializationTargetKind,
};
use crate::transport::relay_peer::RemoteProviderAccountSyncContext;

impl KernelRuntimeState {
    /// Returns the worker's profile id for the account: the home's when the worker made its copy, its own when it already held a login from that account.
    pub async fn ensure_remote_profile_account(
        &self,
        agent_id: &str,
        update: &owned::OwnedRemoteAgentProfileUpdate,
        config: &crate::config::DaemonConfig,
    ) -> Result<String, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if let Some(binding) = agent.remote_execution() {
            super::worker_lease_trust::ensure_worker_machine_trusted(binding)?;
        }
        let Some(provider) = crate::provider::canonical_provider_family(&update.provider) else {
            return Ok(update.account_profile.clone());
        };
        if provider == "claude" {
            // Row 577 / Row 636: reuse any already-installed transferred copy on the worker
            // (explicit `CopyProviderAccountToKernel`, managed-context transfer, or earlier
            // lease copy) before starting a new copy; never create a duplicate home-id replica.
            return self
                .ensure_claude_profile_for_remote_update(agent_id, update, config)
                .await;
        }
        if let Some(provider) =
            self.tracked_worker_copy_provider(provider, &update.worker_kernel_id)
        {
            // Row 713: a Codex worker lease gets its login only as the tracked account copy; the
            // metadata-only request below then resolves to that copy on the worker.
            self.ensure_tracked_worker_account_copy(
                agent_id,
                provider,
                &update.account_profile,
                &update.worker_kernel_id,
                config,
            )
            .await?;
        }
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let registry = &self.owned.provider_account_profiles;
        let target_kind = if self
            .owned
            .slice_store
            .resolve_by_worker_kernel_ref(&update.worker_kernel_id)
            .is_some()
        {
            ProviderAccountMaterializationTargetKind::Slice
        } else {
            ProviderAccountMaterializationTargetKind::Worker
        };
        let result = async {
            let mut materialization =
                registry.export_materialization(&owner, provider, &update.account_profile)?;
            // A resolved stable ID must cross both account and profile requests.
            if materialization.profile.profile_id != update.account_profile {
                return Err(DaemonError::LocalTransport {
                    operation: "materialize remote profile account",
                    message: "selected account identity changed; select the account again".into(),
                });
            }
            // Cloud-owner aliases are local registry details, not lease owners.
            materialization.profile.owner_user_id = agent.owner_user_id().to_string();
            crate::app::strip_worker_lease_credentials(target_kind, provider, &mut materialization);
            let credentialless = materialization.is_credentialless_opencode();
            let response = self
                .send_remote_profile_request(
                    config,
                    &update.worker_kernel_id,
                    RelayPeerRequest::EnsureRemoteProviderAccount {
                        context: RemoteProviderAccountSyncContext {
                            home_kernel_id: config.daemon_id.clone(),
                            home_session_id: agent.session_id().to_string(),
                            home_agent_id: agent_id.to_string(),
                            execution_lease_id: update.execution_lease_id.clone(),
                        },
                        materialization,
                    },
                )
                .await?;
            match response {
                RelayPeerResponse::RemoteProviderAccountEnsured {
                    provider: confirmed_provider,
                    account_profile,
                } if confirmed_provider == provider
                    && !account_profile.trim().is_empty()
                    && account_profile != "default" =>
                {
                    Ok((account_profile, credentialless))
                }
                _ => Err(DaemonError::LocalTransport {
                    operation: "materialize remote profile account",
                    message:
                        "worker did not confirm the selected provider account; profile unchanged"
                            .into(),
                }),
            }
        }
        .await;
        // The home's record says "installed" only for the copy it made; a login the worker already held is asked about again.
        let status = if result.as_ref().is_ok_and(|(confirmed, credentialless)| {
            *credentialless || confirmed != &update.account_profile
        }) {
            Ok(())
        } else {
            registry
                .update_materialization_status(
                    &owner,
                    provider,
                    &update.account_profile,
                    ProviderAccountMaterializationStatus {
                        target_kind,
                        target_ref: update.worker_kernel_id.clone(),
                        state: if result.is_ok() {
                            ProviderAccountMaterializationState::Materialized
                        } else {
                            ProviderAccountMaterializationState::Error
                        },
                        observed_at_ms: crate::session::unix_epoch_ms(),
                        last_error: result.as_ref().err().map(|_| {
                            "selected account transfer failed; profile unchanged".to_string()
                        }),
                    },
                )
                .map(|_| ())
        };
        // Never destroy an existing lease or discard queued work on failure.
        let (confirmed, _) = result?;
        status?;
        Ok(confirmed)
    }

    /// The worker answered that it no longer holds the account the home recorded
    /// as installed there. Hand it over again under the same lease, so the same
    /// prompt can be submitted once more.
    pub async fn reinstall_remote_prompt_account(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(&dispatch.agent_id)?;
        if let Some(binding) = agent.remote_execution() {
            super::worker_lease_trust::ensure_worker_machine_trusted(binding)?;
        }
        if self.uses_tracked_worker_account_copy(&agent) {
            return self
                .reinstall_remote_native_account(&dispatch.agent_id)
                .await;
        }
        let binding =
            agent
                .remote_execution()
                .cloned()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "reinstall remote provider account",
                    message: "the agent no longer runs on a worker".into(),
                })?;
        let config = self.config_snapshot().await;
        let update = owned::OwnedRemoteAgentProfileUpdate {
            worker_kernel_id: binding.worker_kernel_id.clone(),
            execution_lease_id: binding.execution_lease_id.clone(),
            leased_agent_id: binding.leased_agent_id.clone(),
            relay_url: binding.relay_url.clone(),
            relay_token: binding.relay_token.clone(),
            provider: agent.provider().to_string(),
            account_profile: agent.provider_account_profile().to_string(),
            model: None,
            effort: None,
            service_tier: None,
        };
        let mut config = config;
        if let (Some(url), Some(token)) = (update.relay_url.clone(), update.relay_token.clone()) {
            config.apply_remote_relay_override(url, token);
        }
        let installed = self
            .ensure_remote_profile_account(&dispatch.agent_id, &update, &config)
            .await?;
        if installed != update.account_profile {
            // The worker keeps its own login for this account; the leased agent
            // still names the profile it was placed with.
            return Err(DaemonError::LocalTransport {
                operation: "reinstall remote provider account",
                message: format!(
                    "the worker holds this account as `{installed}`, not `{}`; place the agent again",
                    update.account_profile
                ),
            });
        }
        Ok(())
    }

    /// Row 577 + Row 713: the account family whose lease on `worker_kernel_id` gets its login only
    /// as the home's tracked `CopyProviderAccountToKernel` copy, never inside
    /// `EnsureRemoteProviderAccount` (the provider table's `lease_account_handoff`).
    pub fn tracked_worker_copy_provider(
        &self,
        provider: &str,
        worker_kernel_id: &str,
    ) -> Option<&'static str> {
        let family = crate::provider::canonical_provider_family(provider)?;
        let managed_slice = self
            .owned
            .slice_store
            .resolve_by_worker_kernel_ref(worker_kernel_id)
            .is_some();
        crate::provider::lease_account_uses_tracked_copy(family, managed_slice).then_some(family)
    }

    fn uses_tracked_worker_account_copy(&self, agent: &crate::agent::AgentInstance) -> bool {
        agent.remote_execution().is_some_and(|binding| {
            self.tracked_worker_copy_provider(agent.provider(), &binding.worker_kernel_id)
                .is_some()
        })
    }

    /// Restore a lost tracked worker copy for either a native launch or a prompt retry.
    pub async fn reinstall_remote_native_account(&self, agent_id: &str) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let Some(binding) = agent.remote_execution().cloned() else {
            return Ok(());
        };
        super::worker_lease_trust::ensure_worker_machine_trusted(&binding)?;
        let Some(provider) =
            self.tracked_worker_copy_provider(agent.provider(), &binding.worker_kernel_id)
        else {
            return Ok(());
        };
        // Row 577 + Row 713: the worker lost its copy. Forget the tracked copy and make it again.
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        self.mark_worker_copy_lost(
            &owner,
            provider,
            agent.provider_account_profile(),
            &binding.worker_kernel_id,
        )?;
        let config = self.config_snapshot().await;
        self.ensure_tracked_worker_account_copy(
            agent_id,
            provider,
            agent.provider_account_profile(),
            &binding.worker_kernel_id,
            &config,
        )
        .await
        .map(|_| ())
    }

    pub fn mark_worker_copy_lost(
        &self,
        owner: &str,
        provider: &str,
        home_profile_selection: &str,
        worker_kernel_id: &str,
    ) -> Result<(), DaemonError> {
        self.owned
            .provider_account_profiles
            .update_materialization_status(
                owner,
                provider,
                home_profile_selection,
                ProviderAccountMaterializationStatus {
                    target_kind: ProviderAccountMaterializationTargetKind::Copy,
                    target_ref: worker_kernel_id.to_string(),
                    state: ProviderAccountMaterializationState::Error,
                    observed_at_ms: crate::session::unix_epoch_ms(),
                    last_error: Some(WORKER_LOST_COPY.into()),
                },
            )
            .map(|_| ())
    }

    /// Probes the worker for an already-installed transferred copy of `home_profile_selection`
    /// without transmitting any credential files (Rule 8 / Row 274). When the worker confirms an
    /// existing copy (e.g. from explicit `CopyProviderAccountToKernel` or managed-context
    /// transfer), records `Copy = Materialized` on home so subsequent launches/prompts reuse it
    /// without hitting `provider_account_copy_conflict`.
    async fn probe_worker_claude_account(
        &self,
        agent_id: &str,
        worker_kernel_id: &str,
        execution_lease_id: &str,
        home_profile_selection: &str,
        config: &crate::config::DaemonConfig,
    ) -> Result<Option<String>, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let registry = &self.owned.provider_account_profiles;
        let profile = registry.get(&owner, "claude", home_profile_selection)?;
        let resolved_profile_id = profile.profile_id.clone();
        if resolved_profile_id != home_profile_selection && home_profile_selection != "default" {
            return Err(DaemonError::LocalTransport {
                operation: "materialize remote profile account",
                message: "selected account identity changed; select the account again".into(),
            });
        }
        // Rule 8 / Row 274: build metadata-only materialization (empty `files`) directly from
        // `registry.get` without reading local credential files or macOS Keychain.
        // The worker checks only its already-installed transferred copies and replies with
        // `REMOTE_PROVIDER_ACCOUNT_MISSING_OPERATION` if none exists yet.
        let materialization = crate::account_profile::ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                // Cloud-owner aliases are local registry details, not lease owners.
                owner_user_id: agent.owner_user_id().to_string(),
                provider: profile.provider.clone(),
                profile_id: resolved_profile_id.clone(),
                label: profile.label.clone(),
                origin: profile.origin,
                is_default: profile.is_default,
            },
            files: Vec::new(),
            generated_at_ms: crate::session::unix_epoch_ms(),
        };
        let probe = self
            .send_remote_profile_request(
                config,
                worker_kernel_id,
                RelayPeerRequest::EnsureRemoteProviderAccount {
                    context: RemoteProviderAccountSyncContext {
                        home_kernel_id: config.daemon_id.clone(),
                        home_session_id: agent.session_id().to_string(),
                        home_agent_id: agent_id.to_string(),
                        execution_lease_id: execution_lease_id.to_string(),
                    },
                    materialization,
                },
            )
            .await;
        match probe {
            Ok(RelayPeerResponse::RemoteProviderAccountEnsured {
                provider: confirmed_provider,
                account_profile,
            }) if confirmed_provider == "claude"
                && !account_profile.trim().is_empty()
                && account_profile != "default" =>
            {
                let _ = registry.update_materialization_status(
                    &owner,
                    "claude",
                    &resolved_profile_id,
                    ProviderAccountMaterializationStatus {
                        target_kind: ProviderAccountMaterializationTargetKind::Copy,
                        target_ref: worker_kernel_id.to_string(),
                        state: ProviderAccountMaterializationState::Materialized,
                        observed_at_ms: crate::session::unix_epoch_ms(),
                        last_error: None,
                    },
                );
                Ok(Some(account_profile))
            }
            Ok(_) => Err(DaemonError::LocalTransport {
                operation: "materialize remote profile account",
                message: "worker did not confirm the selected provider account; profile unchanged"
                    .into(),
            }),
            Err(error)
                if super::remote_prompt_worker_submission_runtime::remote_prompt_error_is_account_missing(
                    &error,
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn ensure_claude_profile_for_remote_update(
        &self,
        agent_id: &str,
        update: &owned::OwnedRemoteAgentProfileUpdate,
        config: &crate::config::DaemonConfig,
    ) -> Result<String, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let registry = &self.owned.provider_account_profiles;
        if let Some(account_profile) = self
            .probe_worker_claude_account(
                agent_id,
                &update.worker_kernel_id,
                &update.execution_lease_id,
                &update.account_profile,
                config,
            )
            .await?
        {
            return Ok(account_profile);
        }
        // The worker has no transferred copy for this Claude account right now.
        // If home still held a stale `Copy` status for that worker, mark it lost so
        // `ensure_tracked_worker_account_copy` allocates a fresh recovery copy instead
        // of returning a stale synthesized `copy-...` id.
        if let Ok(profile) = registry.get(&owner, "claude", &update.account_profile) {
            if profile.is_installed_at(
                ProviderAccountMaterializationTargetKind::Copy,
                &update.worker_kernel_id,
            ) {
                self.mark_worker_copy_lost(
                    &owner,
                    "claude",
                    &profile.profile_id,
                    &update.worker_kernel_id,
                )?;
            }
        }
        self.ensure_tracked_worker_account_copy(
            agent_id,
            "claude",
            &update.account_profile,
            &update.worker_kernel_id,
            config,
        )
        .await
    }

    /// Row 577 + Row 713: a leased Claude or Codex worker agent runs from the worker's OWN copy
    /// of the account. The first time the worker needs it, the home makes one tracked account copy
    /// to that worker (the product account copy over the encrypted peer channel, tracked here as a
    /// `Copy` materialization and on the worker as its transferred profile) and never sends
    /// credentials inside `EnsureRemoteProviderAccount` or launches. Every later launch, prompt
    /// and relaunch finds the copy already there. Other providers keep their existing placement.
    pub async fn ensure_agent_account_on_worker(&self, agent_id: &str) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let Some(binding) = agent.remote_execution().cloned() else {
            return Ok(());
        };
        super::worker_lease_trust::ensure_worker_machine_trusted(&binding)?;
        let Some(provider) =
            self.tracked_worker_copy_provider(agent.provider(), &binding.worker_kernel_id)
        else {
            return Ok(());
        };
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let profile = self.owned.provider_account_profiles.get(
            &owner,
            provider,
            agent.provider_account_profile(),
        )?;
        if profile.is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            &binding.worker_kernel_id,
        ) {
            return Ok(());
        }
        let mut config = self.config_snapshot().await;
        if let (Some(url), Some(token)) = (binding.relay_url.clone(), binding.relay_token.clone()) {
            config.apply_remote_relay_override(url, token);
        }
        // Row 636: before starting a new copy (which conflicts if the owner already ran
        // `CopyProviderAccountToKernel` or a managed-context transfer), ask the worker whether it
        // already holds a transferred copy of this account. Only a Claude worker answers a
        // metadata-only request without a copy as missing; a Codex worker registers a metadata
        // replica for it, so Codex makes its tracked copy directly.
        if provider == "claude" {
            match self
                .probe_worker_claude_account(
                    agent_id,
                    &binding.worker_kernel_id,
                    &binding.execution_lease_id,
                    &profile.profile_id,
                    &config,
                )
                .await
            {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(error) if remote_probe_error_may_be_stale_lease(&error) => {
                    // Defer to the immediately following SubmitLeasedPrompt / LaunchLeasedNativeProviderRun
                    // call, which authoritatively proves lease loss via `retained_leased_agent_caller`,
                    // refreshes the stale remote binding, and re-runs `ensure_agent_account_on_worker`
                    // on the fresh live lease (while still failing closed if genuinely unauthorized).
                    return Ok(());
                }
                // The probe only saves a copy the worker already holds. When the worker cannot
                // answer it, the copy path decides: the official sign-in without a token (row 577),
                // the copy, or its own refusal.
                Err(_) => {}
            }
        }
        self.ensure_tracked_worker_account_copy(
            agent_id,
            provider,
            &profile.profile_id,
            &binding.worker_kernel_id,
            &config,
        )
        .await
        .map(|_| ())
    }

    /// Returns the worker's profile id for the tracked copy of `provider`'s account, making the
    /// copy when the home has none recorded for that worker.
    async fn ensure_tracked_worker_account_copy(
        &self,
        agent_id: &str,
        provider: &'static str,
        home_profile_selection: &str,
        worker_kernel_id: &str,
        config: &crate::config::DaemonConfig,
    ) -> Result<String, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if let Some(binding) = agent.remote_execution() {
            super::worker_lease_trust::ensure_worker_machine_trusted(binding)?;
        }
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let registry = self.owned.provider_account_profiles.clone();
        let profile = registry.get(&owner, provider, home_profile_selection)?;
        if profile.is_installed_at(
            crate::account_profile::ProviderAccountMaterializationTargetKind::Copy,
            worker_kernel_id,
        ) {
            return Ok(crate::provider_account_copy::copy_profile_id(
                &config.daemon_id,
                &crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
                provider,
                &profile.profile_id,
                worker_kernel_id,
            ));
        }
        // A copy replacing one the worker lost is its own operation; until it finishes the
        // recorded loss stays, so its retries keep that operation.
        let recovery = lost_copy_generation(&profile.materializations, worker_kernel_id);
        let result = self
            .copy_account_to_worker(
                provider,
                agent_id,
                &profile.profile_id,
                worker_kernel_id,
                recovery,
            )
            .await;
        let installed = result.is_ok();
        if !installed && recovery.is_some() {
            return result;
        }
        registry.update_materialization_status(
            &owner,
            provider,
            &profile.profile_id,
            ProviderAccountMaterializationStatus {
                target_kind: ProviderAccountMaterializationTargetKind::Copy,
                target_ref: worker_kernel_id.to_string(),
                state: if installed {
                    ProviderAccountMaterializationState::Materialized
                } else {
                    ProviderAccountMaterializationState::Error
                },
                observed_at_ms: crate::session::unix_epoch_ms(),
                last_error: result
                    .as_ref()
                    .err()
                    .map(|_| "the account copy to the worker did not finish".to_string()),
            },
        )?;
        result
    }

    async fn copy_account_to_worker(
        &self,
        provider: &str,
        agent_id: &str,
        home_profile_id: &str,
        worker_kernel_id: &str,
        recovery: Option<u64>,
    ) -> Result<String, DaemonError> {
        use crate::provider_account_copy::{TRANSFER_SIGN_IN_REQUIRED, TRANSFER_TARGET_NOT_OWNED};
        let config = self.config_snapshot().await;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let mut unlock = None;
        if provider == "claude" {
            // The existing Vault unlock card, held until the owner answers it; the guard closes the
            // Vault again after the copy when the unlock policy is "ask every time".
            unlock = Some(
                self.ensure_vault_unlocked_for_agent(
                    agent.session_id(),
                    agent_id,
                    "copy the Claude account to the worker",
                )
                .await?,
            );
            let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
            // The owner's token comes first: no token, no copy. Without one the kernel runs the
            // official sign-in in the existing card and the copy goes on when the person finishes it.
            let mut signed_in = false;
            loop {
                let has_token = crate::provider::resolve_provider_account_credentials(
                    &config,
                    &owner,
                    "claude",
                    home_profile_id,
                )
                .ok()
                .and_then(|mut environment| {
                    environment.remove(crate::provider::CLAUDE_OAUTH_TOKEN_ENV)
                })
                .is_some_and(|token| !token.trim().is_empty());
                if has_token {
                    break;
                }
                if signed_in {
                    return Err(lease_copy_failure(TRANSFER_SIGN_IN_REQUIRED, provider));
                }
                // Release the unlock before the sign-in: its guard closes the Vault when it ends, and a
                // guard still held after the next unlock would close that one too.
                drop(unlock.take());
                if !self
                    .sign_in_claude_for_agent(agent_id, home_profile_id)
                    .await?
                {
                    return Err(lease_copy_failure(TRANSFER_SIGN_IN_REQUIRED, provider));
                }
                signed_in = true;
                // Storing the new token can close the Vault again (the "ask every time" policy), so
                // the unlock is taken again, with its own card, before the token is read.
                unlock = Some(
                    self.ensure_vault_unlocked_for_agent(
                        agent.session_id(),
                        agent_id,
                        "copy the Claude account to the worker",
                    )
                    .await?,
                );
            }
        }
        // Held until the copy returns.
        let _unlock = unlock;
        if let Some(binding) = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
        {
            super::worker_lease_trust::ensure_worker_machine_trusted(binding)?;
        }
        let peer = crate::transport::relay_discovery::get_live_kernel(&config, worker_kernel_id)
            .await
            .map_err(|_| lease_copy_failure(TRANSFER_TARGET_NOT_OWNED, provider))?;
        // One operation per (account, worker): a retry returns the saved receipt, so a copy the
        // worker already holds is never sent twice.
        let operation_id = lease_copy_operation_id(
            &config.daemon_id,
            provider,
            home_profile_id,
            worker_kernel_id,
            recovery,
        );
        let request = crate::local::CopyProviderAccountToKernelRequest {
            provider: provider.to_string(),
            account_profile: home_profile_id.to_string(),
            operation_id,
            target_kernel_id: worker_kernel_id.to_string(),
            target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &peer.public_key,
            ),
            replace: false,
        };
        self.copy_provider_account_to_kernel(crate::session::DEFAULT_LOCAL_USER_ID, request)
            .await
            .map(|receipt| receipt.account_profile)
            .map_err(|error| map_worker_copy_error(error, provider))
    }

    /// The official Claude sign-in as the existing provider-login card, started on this kernel
    /// for the agent's Room, and awaited: the held prompt goes on by itself when the person
    /// finishes it. The person never runs a command for it. `true` once it succeeded.
    async fn sign_in_claude_for_agent(
        &self,
        agent_id: &str,
        home_profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let owner = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let started =
            crate::runtime::provider_auth_control::execute_start_provider_login_with_overwrite(
                self,
                &owner,
                crate::local::StartProviderLoginRequest {
                    provider: "claude".to_string(),
                    account_profile: home_profile_id.to_string(),
                    method: Some(
                        crate::runtime::claude_setup_token_login::CLAUDE_SETUP_TOKEN_METHOD
                            .to_string(),
                    ),
                },
                true,
            )
            .await?;
        let crate::local::LocalDaemonResponse::ProviderLoginStarted { login } = &started.response
        else {
            return Ok(false);
        };
        let id = format!(
            "provider-auth-recovery:{}",
            login.login_id.as_deref().unwrap_or_default()
        );
        self.wait_for_account_login(agent.session_id(), agent_id, &owner, &id, login)
            .await
    }
}

fn map_worker_copy_error(error: DaemonError, provider: &str) -> DaemonError {
    use crate::provider_account_copy::{
        TRANSFER_SIGN_IN_REQUIRED, TRANSFER_TARGET_NOT_OWNED, TRANSFER_WORKER_OUTDATED,
    };
    match error {
        DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_unauthorized",
            ..
        } => lease_copy_failure(TRANSFER_TARGET_NOT_OWNED, provider),
        DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_unsupported",
            ..
        } => lease_copy_failure(TRANSFER_WORKER_OUTDATED, provider),
        DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_profile",
            ..
        } => lease_copy_failure(TRANSFER_SIGN_IN_REQUIRED, provider),
        other => other,
    }
}

/// Row 577: what the home records when the worker answered that it no longer holds its copy.
const WORKER_LOST_COPY: &str = "the worker no longer holds the account copy";

/// Whether a probe error from `EnsureRemoteProviderAccount` may reflect a restarted worker that
/// lost its in-memory `execution_lease_id` authorization state (before the subsequent leased prompt
/// or native launch call authoritatively refreshes the binding via `retained_leased_agent_caller`).
fn remote_probe_error_may_be_stale_lease(error: &DaemonError) -> bool {
    super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_refresh_binding(
        error,
    ) || matches!(
        error,
        DaemonError::RelayTransport { code, message, .. }
            if code == "unauthorized"
                && message.contains("authenticated home kernel does not own the leased resource")
    )
}

/// Provider-aware refusal message preserving Claude's exact wording while naming Codex clearly.
fn lease_copy_failure(code: &'static str, provider: &str) -> DaemonError {
    if provider == "codex" {
        use crate::provider_account_copy::{
            TRANSFER_SIGN_IN_REQUIRED, TRANSFER_TARGET_NOT_OWNED, TRANSFER_WORKER_OUTDATED,
        };
        let message = match code {
            TRANSFER_TARGET_NOT_OWNED => "This worker is not enrolled as your own kernel, so the Codex account was not copied to it. Enroll it under Machines, then send the prompt again.",
            TRANSFER_WORKER_OUTDATED => "This worker runs an older Chariox that cannot hold a copied Codex login. Update it, then send the prompt again. Nothing was sent.",
            TRANSFER_SIGN_IN_REQUIRED => "Codex needs a sign-in on this kernel before its account can be copied to a worker. Sign in under Provider Accounts, then send the prompt again.",
            _ => return crate::provider_account_copy::failure(code),
        };
        return DaemonError::ProviderAccountCopy {
            code,
            message: message.to_string(),
            retryable: code == TRANSFER_SIGN_IN_REQUIRED,
        };
    }
    crate::provider_account_copy::failure(code)
}

/// The copy operation for this account on this worker. A retry of one copy keeps its id, so a
/// copy whose answer was lost is never sent twice; the copy that replaces one the worker lost is a
/// new operation, named by when the loss was recorded.
fn lease_copy_operation_id(
    home_kernel_id: &str,
    provider: &str,
    home_profile_id: &str,
    worker_kernel_id: &str,
    recovery: Option<u64>,
) -> String {
    use sha2::Digest;
    let mut input = if provider == "claude" {
        format!("{home_kernel_id}\0{home_profile_id}\0{worker_kernel_id}")
    } else {
        format!("{home_kernel_id}\0{provider}\0{home_profile_id}\0{worker_kernel_id}")
    };
    if let Some(recorded_at_ms) = recovery {
        input.push_str(&format!("\0recovery-{recorded_at_ms}"));
    }
    format!(
        "lease-{}",
        &format!("{:x}", sha2::Sha256::digest(input))[..32]
    )
}

/// When the home recorded that `worker_kernel_id` lost its copy, while that recovery has not
/// finished.
fn lost_copy_generation(
    materializations: &[ProviderAccountMaterializationStatus],
    worker_kernel_id: &str,
) -> Option<u64> {
    materializations
        .iter()
        .find(|status| {
            status.target_kind == ProviderAccountMaterializationTargetKind::Copy
                && status.target_ref == worker_kernel_id
                && status.state == ProviderAccountMaterializationState::Error
                && status.last_error.as_deref() == Some(WORKER_LOST_COPY)
        })
        .map(|status| status.observed_at_ms)
}

#[cfg(test)]
mod lease_copy_operation_tests {
    use super::*;

    fn copy_status(
        state: ProviderAccountMaterializationState,
        error: Option<&str>,
        at: u64,
    ) -> ProviderAccountMaterializationStatus {
        ProviderAccountMaterializationStatus {
            target_kind: ProviderAccountMaterializationTargetKind::Copy,
            target_ref: "worker".into(),
            state,
            observed_at_ms: at,
            last_error: error.map(str::to_string),
        }
    }

    fn operation_for(materializations: &[ProviderAccountMaterializationStatus]) -> String {
        lease_copy_operation_id(
            "home",
            "claude",
            "claude-1",
            "worker",
            lost_copy_generation(materializations, "worker"),
        )
    }

    #[test]
    fn codex_and_claude_lease_copy_operations_are_distinct_for_shared_profile_ids() {
        let claude = lease_copy_operation_id("home", "claude", "default", "worker", None);
        let codex = lease_copy_operation_id("home", "codex", "default", "worker", None);
        let codex_recovery =
            lease_copy_operation_id("home", "codex", "default", "worker", Some(1_000));
        assert_ne!(claude, codex);
        assert_ne!(codex, codex_recovery);
    }

    // Review P2 (row 577): the worker lost the copy it had installed. Its record of the first copy
    // is immutable, so the copy that replaces it must be a new operation, or the worker replays the
    // old receipt and refuses it (`provider_account_copy_conflict`) on every later prompt.
    #[test]
    fn the_copy_after_the_worker_lost_its_copy_is_a_new_operation() {
        let first = operation_for(&[]);
        let lost = [copy_status(
            ProviderAccountMaterializationState::Error,
            Some(WORKER_LOST_COPY),
            1_000,
        )];
        assert_ne!(
            operation_for(&lost),
            first,
            "a recovery reused the completed copy's operation"
        );
        // A retry of that same recovery (its answer lost) keeps its operation.
        assert_eq!(operation_for(&lost), operation_for(&lost));
        // A second loss later is another new copy.
        let lost_again = [copy_status(
            ProviderAccountMaterializationState::Error,
            Some(WORKER_LOST_COPY),
            2_000,
        )];
        assert_ne!(operation_for(&lost_again), operation_for(&lost));
    }

    // A copy that did not finish (its answer may be lost) retries under the same operation, so the
    // worker answers from its receipt and nothing is installed twice.
    #[test]
    fn a_copy_that_did_not_finish_retries_under_the_same_operation() {
        let unfinished = [copy_status(
            ProviderAccountMaterializationState::Error,
            Some("the account copy to the worker did not finish"),
            1_000,
        )];
        assert_eq!(operation_for(&unfinished), operation_for(&[]));
        let other_worker = [ProviderAccountMaterializationStatus {
            target_ref: "another-worker".into(),
            ..copy_status(
                ProviderAccountMaterializationState::Error,
                Some(WORKER_LOST_COPY),
                1_000,
            )
        }];
        assert_eq!(operation_for(&other_worker), operation_for(&[]));
    }

    // The recovery path records the loss with the marker the next copy reads.
    #[test]
    fn the_recorded_loss_names_the_recovery_and_a_finished_copy_clears_it() {
        let lost = [copy_status(
            ProviderAccountMaterializationState::Error,
            Some(WORKER_LOST_COPY),
            7,
        )];
        assert_eq!(lost_copy_generation(&lost, "worker"), Some(7));
        let done = [copy_status(
            ProviderAccountMaterializationState::Materialized,
            None,
            8,
        )];
        assert_eq!(lost_copy_generation(&done, "worker"), None);
    }

    #[test]
    fn newer_worker_decode_refusal_is_not_rewritten_as_outdated_worker() {
        let local = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        let decode_err = DaemonError::LocalTransport {
            operation: "decode relay peer response",
            message: "unknown variant `FutureVariant`".into(),
        };
        let refusal =
            crate::provider_account_copy::peer_request_failure(&decode_err, Some(local + 3), local);
        let mapped = map_worker_copy_error(refusal, "claude");
        match mapped {
            DaemonError::ProviderAccountCopy {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, crate::provider_account_copy::PEER_RESPONSE_UNREADABLE);
                assert!(!retryable);
                assert!(
                    message.contains("newer Chariox release")
                        && message.contains("update this kernel")
                        && !message.contains("Nothing was sent"),
                    "unexpected worker copy refusal: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // An older worker refused before sending still maps to TRANSFER_WORKER_OUTDATED.
        let older_worker = crate::provider_account_copy::failure_with_message(
            "provider_account_copy_unsupported",
            "The target kernel does not advertise provider account copy support; upgrade the target kernel before retrying.",
        );
        match map_worker_copy_error(older_worker, "claude") {
            DaemonError::ProviderAccountCopy { code, .. } => {
                assert_eq!(code, crate::provider_account_copy::TRANSFER_WORKER_OUTDATED);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
