// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::vault_unlock_requests::{
    notify_vault_unlocked, room_unlock, vault_unlock_notifications,
    withdraw_room_unlock_if_unwaited, RoomUnlock, RoomUnlockEnd, RoomUnlockWaitGuard,
    VaultUnlockSignals, VaultUnlockWait,
};
use super::*;

#[derive(Debug)]
pub struct VaultUnlockGuard {
    pub path: Option<std::path::PathBuf>,
    /// Monotonic unlock generation observed or claimed when this guard was created.
    /// Always revalidated in `still_unlocked()` so a timed carry hold never reuses a
    /// replacement unlock (such as a later single-use unlock) without re-entering acquisition.
    pub observed_generation: Option<u64>,
    /// Atomically claimed monotonic unlock generation when this guard locks on drop (`None` when
    /// the guard does not own locking the Vault).
    pub lock_on_drop_generation: Option<u64>,
    /// Where the owner unlocked, when the Vault was opened by someone else's window while this call waited.
    pub unlocked_via: Option<crate::local::VaultUnlockSurface>,
    /// When set to `true` (a waiting blocking secret card handed over across hot reload), dropping
    /// this guard leaves the single-use unlock open so `hot_reload::finish()` can transfer it to
    /// the successor kernel instead of locking the Vault on `mcp_task.abort()`.
    pub skip_lock_on_drop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

/// The answer to a Vault management request: the Vault status, what was done, and where
/// a person unlocked it when the call only waited for that.
#[derive(Debug)]
pub struct VaultManaged {
    pub status: crate::secret::CharioxVaultUnlockStatus,
    pub action: String,
    pub unlocked_via: Option<crate::local::VaultUnlockSurface>,
}

impl VaultManaged {
    /// What the agent's tool call returns, naming where a person unlocked when it only waited for that.
    pub fn tool_payload(&self) -> serde_json::Value {
        let mut payload = serde_json::json!({
            "action": self.action,
            "status": self.status,
        });
        if let Some(surface) = self.unlocked_via {
            payload["via"] = surface.words().into();
        }
        payload
    }

    pub fn done(status: crate::secret::CharioxVaultUnlockStatus, action: String) -> Self {
        Self {
            status,
            action,
            unlocked_via: None,
        }
    }
}

impl VaultUnlockGuard {
    pub fn unlocked_for_operation(path: std::path::PathBuf, unlock_generation: u64) -> Self {
        Self {
            path: Some(path),
            observed_generation: Some(unlock_generation),
            lock_on_drop_generation: Some(unlock_generation),
            unlocked_via: None,
            skip_lock_on_drop: None,
        }
    }

    pub fn unlocked_until_expiry(path: std::path::PathBuf, unlock_generation: u64) -> Self {
        Self {
            path: Some(path),
            observed_generation: Some(unlock_generation),
            lock_on_drop_generation: None,
            unlocked_via: None,
            skip_lock_on_drop: None,
        }
    }

    /// The open Vault for this operation of `holder`; `None` when it is locked or open only for
    /// another holder's operation that took its single-use ("once") unlock.
    pub fn for_existing_unlock(
        path: std::path::PathBuf,
        holder: &str,
    ) -> Result<Option<Self>, DaemonError> {
        // Atomically claim a single-use unlock or observe the current timed/persistent generation
        // under the unlock mutex so replacement unlocks always trigger fresh acquisition.
        match crate::secret::claim_chariox_vault_unlock_for_guard(&path, holder)? {
            crate::secret::VaultGuardClaim::SingleUse(generation) => {
                Ok(Some(Self::unlocked_for_operation(path, generation)))
            }
            crate::secret::VaultGuardClaim::TimedOrPersistent(generation) => {
                Ok(Some(Self::unlocked_until_expiry(path, generation)))
            }
            crate::secret::VaultGuardClaim::HeldForAnother
            | crate::secret::VaultGuardClaim::Locked => Ok(None),
        }
    }

    pub fn not_required() -> Self {
        Self {
            path: None,
            observed_generation: None,
            lock_on_drop_generation: None,
            unlocked_via: None,
            skip_lock_on_drop: None,
        }
    }

    /// Skips relocking on drop whenever `flag` is `true` (e.g. a waiting blocking secret card
    /// handed over across hot reload before `mcp_task.abort()` drops the suspended future).
    pub fn disarm_when(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.skip_lock_on_drop = Some(flag);
    }

    pub fn unlocked_via(&self) -> Option<crate::local::VaultUnlockSurface> {
        self.unlocked_via
    }

    /// Whether dropping this guard locks the Vault: it was opened for this one operation.
    pub fn locks_on_drop(&self) -> bool {
        self.lock_on_drop_generation.is_some()
    }

    /// Whether this guard actually binds a Vault unlock (false for `not_required()`).
    pub fn has_vault_path(&self) -> bool {
        self.path.is_some()
    }

    /// Keeps the unlock this guard owns open for `hold`, so a "just this once" unlock outlasts
    /// the operation's longest step instead of running out before it.
    pub fn keep_open_for(&self, hold: std::time::Duration) -> Result<(), DaemonError> {
        match self
            .path
            .as_ref()
            .filter(|_| self.lock_on_drop_generation.is_some())
        {
            Some(path) => crate::secret::hold_chariox_vault_unlock_until(
                path,
                crate::session::unix_epoch_ms()
                    .saturating_add(u64::try_from(hold.as_millis()).unwrap_or(u64::MAX)),
            ),
            None => Ok(()),
        }
    }

    /// Ends the guard without locking, for a hold whose unlock runs out on its own.
    pub fn disarm(mut self) {
        if let (Some(path), Some(expected)) =
            (self.path.as_ref(), self.lock_on_drop_generation.take())
        {
            let _ = crate::secret::release_chariox_vault_single_use_claim(path, expected);
        }
    }

    /// Ends the guard without locking and restores a claimed single-use unlock when no secret
    /// was read or filled yet (so the next retry still claims and consumes that single-use unlock).
    pub fn restore_single_use(mut self) {
        if let (Some(path), Some(expected)) =
            (self.path.as_ref(), self.lock_on_drop_generation.take())
        {
            let _ = crate::secret::restore_chariox_vault_single_use_unlock(path, expected);
        }
    }

    /// No guard keeps the vault open: a lease can expire, another operation's guard can lock it,
    /// or the owner can lock and reopen under a stricter lease (e.g. single-use).
    /// - Single-use carry guards check under the Vault mutex whether their specific claim is still
    ///   active (so an overlapping export's newer generation does not invalidate a live hold).
    /// - Timed/persistent observations require exact generation equality so replacement unlocks
    ///   always re-enter acquisition.
    pub fn still_unlocked(&self) -> bool {
        self.path.as_ref().is_none_or(|path| {
            if let Some(claim_generation) = self.lock_on_drop_generation {
                return crate::secret::chariox_vault_single_use_claim_active(
                    path,
                    claim_generation,
                );
            }
            crate::secret::chariox_encrypted_vault_status(path).is_ok_and(|status| status.unlocked)
                && self.observed_generation.is_some_and(|expected| {
                    crate::secret::current_chariox_encrypted_vault_generation(path)
                        == Some(expected)
                })
        })
    }
}

impl VaultUnlockGuard {
    /// The person asked for the Vault to stay open (an extension): dropping the guard no longer locks it.
    pub fn keep_unlocked(&mut self) {
        if let (Some(path), Some(expected)) =
            (self.path.as_ref(), self.lock_on_drop_generation.take())
        {
            let _ = crate::secret::release_chariox_vault_single_use_claim(path, expected);
        }
    }
}

impl Drop for VaultUnlockGuard {
    fn drop(&mut self) {
        if self
            .skip_lock_on_drop
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        {
            return;
        }
        if let (Some(path), Some(expected)) = (self.path.as_ref(), self.lock_on_drop_generation) {
            if crate::secret::lock_chariox_encrypted_vault_if_generation(path, expected)
                .unwrap_or(false)
            {
                let _ = crate::secret::clear_vault_secret_process_cache();
            }
        }
    }
}

pub struct CloseInteractionOnDrop {
    pub state: KernelRuntimeState,
    pub session_id: String,
    pub interaction_id: String,
    pub handed_over: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Drop for CloseInteractionOnDrop {
    fn drop(&mut self) {
        if self
            .handed_over
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
        {
            return;
        }
        // No-op once the interaction was answered or timed out.
        let _ = self
            .state
            .owned
            .timeout_runtime_interaction(&self.session_id, &self.interaction_id);
    }
}

impl KernelRuntimeState {
    pub async fn prepare_provider_launch_request_with_vault(
        &self,
        request: crate::provider::LaunchProviderRequest,
        operation: &'static str,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let request = self
            .resolve_provider_launch_account_authority(request)
            .await?;
        let request = self.owned.prepare_provider_launch_account(request)?;
        let _vault_unlock = self
            .ensure_provider_account_vault_unlocked_for_launch(&request, operation)
            .await?;
        let mut request = self
            .owned
            .prepare_provider_launch_request(request, config.runtime_mcp_url())?;
        let credentials = std::mem::take(&mut request.provider_credential_env);
        drop(_vault_unlock);
        let credentials = self
            .checked_claude_credentials(&request, credentials)
            .await?;
        Ok(request.with_provider_credential_env(credentials))
    }

    /// Prepares a provider launch request using already-available credentials without opening a
    /// Vault unlock card or waiting for owner interaction. Background pre-warm calls this so a
    /// locked Vault or unconfigured account silently defers launch until an explicit turn or a
    /// post-unlock attach.
    pub async fn prepare_provider_launch_request_if_vault_unlocked(
        &self,
        request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let request = self
            .resolve_provider_launch_account_authority(request)
            .await?;
        let request = self.owned.prepare_provider_launch_account(request)?;
        let mut request = self
            .owned
            .prepare_provider_launch_request(request, config.runtime_mcp_url())?;
        let credentials = std::mem::take(&mut request.provider_credential_env);
        let credentials = self
            .checked_claude_credentials(&request, credentials)
            .await?;
        Ok(request.with_provider_credential_env(credentials))
    }

    /// The human part of an idle provider reload: hold the returned guard
    /// across `reload_agent_provider_if_idle` so the reload never prompts.
    pub async fn unlock_vault_for_agent_reload(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        else {
            return Ok(VaultUnlockGuard::not_required());
        };
        let request = super::provider_reload::policy_reload_launch_request(
            &run,
            agent_id,
            Default::default(),
        );
        let request = self
            .resolve_provider_launch_account_authority(request)
            .await?;
        self.ensure_provider_account_vault_unlocked_for_launch(&request, "reload provider run")
            .await
    }

    pub async fn prepare_leased_provider_launch_request_with_vault(
        &self,
        request: crate::provider::LaunchProviderRequest,
        operation: &'static str,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let request = self.owned.prepare_leased_provider_launch_account(request)?;
        self.prepare_provider_launch_request_with_vault(request, operation)
            .await
    }

    pub async fn ensure_provider_account_vault_unlocked_for_launch(
        &self,
        request: &crate::provider::LaunchProviderRequest,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        if self.owned.claude_enrollment_is_rejected(request)? {
            return Ok(VaultUnlockGuard::not_required());
        }
        let config = self.owned.config_projection.snapshot();
        if config.user_config.credential_vault.backend
            != crate::config::CredentialVaultBackend::CharioxEncrypted
            || crate::provider::canonical_provider_family(&request.provider) != Some("claude")
        {
            return Ok(VaultUnlockGuard::not_required());
        }
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| self.owned.agent_store.get_agent(agent_id).ok())
            .or_else(|| {
                session
                    .focused_agent_id()
                    .and_then(|agent_id| self.owned.agent_store.get_agent(agent_id).ok())
            });
        let runtime_owner_user_id = agent
            .as_ref()
            .map(|agent| agent.owner_user_id())
            .unwrap_or_else(|| session.owner_user_id());
        let mut owned_request = request.clone();
        owned_request.owner_user_id = runtime_owner_user_id.to_string();
        let account_owner_user_id = match request.provider_account_owner_user_id.clone() {
            Some(owner)
                if owner
                    != crate::account_profile::provider_account_authority_owner_user_id(
                        &config,
                        runtime_owner_user_id,
                    ) =>
            {
                owner
            }
            _ => crate::account_profile::provider_account_authority_for_launch(
                &config,
                &self.owned.provider_account_profiles,
                &owned_request,
            )?,
        };
        let profile = self.owned.provider_account_profiles.get(
            &account_owner_user_id,
            &request.provider,
            &request.account_profile,
        )?;
        if !crate::provider::launch_uses_vault_credential(
            &self.owned.provider_account_profiles,
            &account_owner_user_id,
            &request.provider,
            &profile.profile_id,
            request.client_interface,
        )? {
            return Ok(VaultUnlockGuard::not_required());
        }
        let agent_id = agent
            .as_ref()
            .map(|agent| agent.id())
            .or(request.agent_id.as_deref())
            .unwrap_or("provider");
        self.say_launch_waits_on_vault(
            session.id(),
            agent_id,
            &profile.label,
            &expand_vault_path(&config.user_config.credential_vault.path),
        );
        self.ensure_vault_unlocked_for_agent(session.id(), agent_id, operation)
            .await
    }

    /// A start that needs the Vault while it is locked says so in the agent's pane at once, naming
    /// the account. A start that finds the Room's unlock card already open, whichever agent opened it, joins
    /// it silently: the person is told once, not on every retry.
    pub fn say_launch_waits_on_vault(
        &self,
        session_id: &str,
        agent_id: &str,
        account: &str,
        vault_path: &std::path::Path,
    ) {
        if crate::secret::chariox_encrypted_vault_status(vault_path).is_ok_and(|s| s.unlocked) {
            return;
        }
        let card_open = self
            .owned
            .session_store
            .get_session(session_id)
            .is_ok_and(|session| {
                // The unlock card is the Room's: an agent that needs the Vault while another
                // agent's card is open joins it, so its own card list does not show it.
                session
                    .active_interactions()
                    .iter()
                    .any(|card| card.id().starts_with("vault-unlock-"))
            });
        if card_open {
            return;
        }
        self.owned.record_internal_notice_for_agent(
            session_id,
            None,
            Some(agent_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            format!("Vault locked: unlock to start (account {account})."),
        );
    }

    pub async fn resolve_provider_account_credentials_for_run_with_vault(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        operation: &'static str,
    ) -> Result<crate::provider::ProviderCredentialEnvironment, DaemonError> {
        let mut request = crate::provider::LaunchProviderRequest::new(
            run.session_id(),
            run.adapter_key(),
            run.provider(),
            run.account_profile(),
            run.model(),
        )
        .with_owner_user_id(run.owner_user_id().to_string());
        crate::account_profile::copy_provider_account_selection(run, &mut request);
        request.client_interface = run.client_interface();
        if let Some(agent_id) = run.agent_instance_id() {
            request = request.with_agent_id(agent_id.to_string());
        }
        let request = self
            .resolve_provider_launch_account_authority(request)
            .await?;
        let _vault_unlock = self
            .ensure_provider_account_vault_unlocked_for_launch(&request, operation)
            .await?;
        // MP-08 / MP-10 / MP-11: Vault UI is an await boundary. A retired
        // starting run must not verify credentials or begin account recovery.
        if run.state() == crate::provider::ProviderRunState::Starting
            && self
                .owned
                .provider_store
                .get_run(run.id())
                .ok()
                .is_none_or(|current| {
                    current.state() != crate::provider::ProviderRunState::Starting
                        || current.started_at_ms() != run.started_at_ms()
                })
        {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "provider run retired while awaiting Vault unlock".to_string(),
            });
        }
        let config = self.owned.config_projection.snapshot();
        let account_owner_user_id = self.resolved_provider_account_owner_for_run(run).await?;
        let credentials = if self.owned.claude_enrollment_is_rejected(&request)? {
            crate::provider::ProviderCredentialEnvironment::default()
        } else {
            crate::provider::resolve_provider_account_credentials(
                &config,
                &account_owner_user_id,
                run.provider(),
                run.account_profile(),
            )?
        };
        drop(_vault_unlock);
        self.checked_claude_credentials(&request, credentials).await
    }

    /// Resolves vaulted provider credentials and any Project Environment deferred while the Vault
    /// was locked for a detached workflow launch, holding one unlock across both so even a
    /// single-use unlock covers the whole launch.
    pub async fn resolve_workflow_provider_launch_environment_with_vault(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        provider_credential_env: &mut crate::provider::ProviderCredentialEnvironment,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        let operation = VAULT_LAUNCH_WORKFLOW_PROVIDER;
        let mut request = crate::provider::LaunchProviderRequest::new(
            run.session_id(),
            run.adapter_key(),
            run.provider(),
            run.account_profile(),
            run.model(),
        )
        .with_owner_user_id(run.owner_user_id().to_string());
        crate::account_profile::copy_provider_account_selection(run, &mut request);
        request.client_interface = run.client_interface();
        if let Some(agent_id) = run.agent_instance_id() {
            request = request.with_agent_id(agent_id.to_string());
        }
        if let Some(working_directory) = run.working_directory() {
            request = request.with_working_directory(working_directory.clone());
        }
        let request = self
            .resolve_provider_launch_account_authority(request)
            .await?;
        let needs_vaulted_account = self
            .owned
            .provider_launch_request_uses_vaulted_account_credential(&request)?;
        let needs_account_credentials = needs_vaulted_account || provider_credential_env.is_empty();
        let deferred_project = self.deferred_project_environment_for_workflow_run(run)?;
        let deferred_project_needs_vault = deferred_project
            .as_ref()
            .is_some_and(|(_, record)| !record.secrets.is_empty());

        let _vault_unlock = if needs_vaulted_account {
            self.ensure_provider_account_vault_unlocked_for_launch(&request, operation)
                .await?
        } else if deferred_project_needs_vault {
            let agent_id = run.agent_instance_id().unwrap_or("provider");
            self.ensure_vault_unlocked_for_agent(run.session_id(), agent_id, operation)
                .await?
        } else {
            VaultUnlockGuard::not_required()
        };

        // MP-08 / MP-10 / MP-11: Vault UI is an await boundary. A retired
        // starting run must not verify credentials or begin account recovery.
        if run.state() == crate::provider::ProviderRunState::Starting
            && self
                .owned
                .provider_store
                .get_run(run.id())
                .ok()
                .is_none_or(|current| {
                    current.state() != crate::provider::ProviderRunState::Starting
                        || current.started_at_ms() != run.started_at_ms()
                })
        {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "provider run retired while awaiting Vault unlock".to_string(),
            });
        }

        let config = self.owned.config_projection.snapshot();
        let account_credentials = if needs_account_credentials {
            let account_owner_user_id = self.resolved_provider_account_owner_for_run(run).await?;
            if self.owned.claude_enrollment_is_rejected(&request)? {
                Some(crate::provider::ProviderCredentialEnvironment::default())
            } else {
                Some(crate::provider::resolve_provider_account_credentials(
                    &config,
                    &account_owner_user_id,
                    run.provider(),
                    run.account_profile(),
                )?)
            }
        } else {
            None
        };
        let resolved_project = if let Some((project_id, record)) = deferred_project {
            let launch = crate::project_environment::project_launch_environment_for_base(
                &config,
                &project_id,
                &record,
                run.working_directory().map(std::path::PathBuf::as_path),
            )?;
            let revision = crate::project_environment::project_environment_launch_revision(
                &record,
                &launch.environment,
            );
            let missing_inputs_json = (!launch.missing_secrets.is_empty()).then(|| {
                serde_json::to_string(&launch.missing_secrets).expect("missing names encode")
            });
            Some((launch.environment, revision, missing_inputs_json))
        } else {
            None
        };
        drop(_vault_unlock);

        if let Some(credentials) = account_credentials {
            let credentials = self
                .checked_claude_credentials(&request, credentials)
                .await?;
            for (name, value) in credentials.iter() {
                provider_credential_env.insert(name, zeroize::Zeroizing::new(value.to_string()));
            }
        }
        let mut updated_run = None;
        if let Some((environment, revision, missing_inputs_json)) = resolved_project {
            for (name, value) in environment.iter() {
                if crate::account_profile::provider_auth_env_vars(&request.provider).contains(&name)
                    || provider_credential_env
                        .iter()
                        .any(|(existing, _)| existing == name)
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "Project environment",
                        message: "Project input conflicts with provider credential binding".into(),
                    });
                }
                provider_credential_env.insert(name, zeroize::Zeroizing::new(value.to_string()));
            }
            let updated = self
                .owned
                .provider_store
                .apply_deferred_project_environment(run.id(), revision, missing_inputs_json)?;
            self.owned.provider_run_projection.update(updated.clone());
            updated_run = Some(updated);
        }
        Ok(updated_run)
    }

    pub fn deferred_project_environment_for_workflow_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<Option<(String, crate::project_environment::ProjectEnvironmentRecord)>, DaemonError>
    {
        if run.project_environment_revision().is_some() {
            return Ok(None);
        }
        let Some(directory) = run.working_directory().map(std::path::PathBuf::as_path) else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(run.session_id())?;
        let session = run
            .agent_instance_id()
            .map(|agent| self.owned.agent_moves.execution_session(&session, agent))
            .transpose()?
            .unwrap_or(session);
        let agent = run
            .agent_instance_id()
            .and_then(|id| self.owned.agent_store.get_agent(id).ok());
        let is_agent_worktree = agent
            .as_ref()
            .and_then(|agent| agent.worktree_id().map(std::path::PathBuf::from))
            .is_some_and(|worktree| worktree == directory);
        if directory != std::path::Path::new(session.worktree_id()) && !is_agent_worktree {
            return Ok(None);
        }
        let Some(project) = self.owned.session_store.environment_project(&session) else {
            return Ok(None);
        };
        let config = self.owned.config_projection.snapshot();
        let Some(record) = crate::project_environment::ProjectEnvironmentStore::new(
            &config.private_runtime_state_root(),
        )
        .load(project.id())?
        else {
            return Ok(None);
        };
        Ok(Some((project.id().to_string(), record)))
    }

    pub async fn await_vault_interaction(
        &self,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        operation: &'static str,
        interaction_name: &'static str,
    ) -> Result<super::PendingInteractionResolution, DaemonError> {
        let deadline = interaction
            .timeout_sec()
            .map(|seconds| tokio::time::Instant::now() + std::time::Duration::from_secs(seconds));
        self.await_vault_interaction_until(
            session_id,
            interaction,
            operation,
            interaction_name,
            deadline,
        )
        .await
    }

    pub async fn await_vault_interaction_until(
        &self,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        operation: &'static str,
        interaction_name: &'static str,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<super::PendingInteractionResolution, DaemonError> {
        let interaction_id = interaction.id().to_string();
        let resolution_rx = self.create_terminal_credential_interaction(session_id, interaction)?;
        // A cancelled waiter closes its popup instead of leaving it open to
        // silently discard a passphrase.
        let _close = CloseInteractionOnDrop {
            state: self.clone(),
            session_id: session_id.to_string(),
            interaction_id: interaction_id.clone(),
            handed_over: None,
        };
        self.wait_for_vault_resolution(
            session_id,
            &interaction_id,
            resolution_rx,
            operation,
            interaction_name,
            deadline,
        )
        .await
    }

    /// Waits for the answer to a registered Vault question until its deadline;
    /// an expired wait closes the card and ignores a queued late answer.
    pub async fn wait_for_vault_resolution(
        &self,
        session_id: &str,
        interaction_id: &str,
        mut resolution_rx: tokio::sync::oneshot::Receiver<super::PendingInteractionResolution>,
        operation: &'static str,
        interaction_name: &'static str,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<super::PendingInteractionResolution, DaemonError> {
        let resolution = match deadline {
            Some(deadline) => tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    self.timeout_runtime_interaction(session_id, interaction_id).await?;
                    // A queued late answer cannot extend an expired operation.
                    Ok(super::PendingInteractionResolution {
                        status: "timed_out", choice_id: None, reply: None,
                        withdrawn: false,
                        files: Vec::new(),
                        site_login: false,
                    })
                }
                result = &mut resolution_rx => result,
            },
            None => resolution_rx.await,
        };
        resolution.map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!("{interaction_name} interaction dropped before resolution: {error}"),
        })
    }

    pub async fn ensure_vault_unlocked_for_command_context(
        &self,
        command: &crate::runtime::command::KernelCommand,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(VaultUnlockGuard::not_required());
        }
        let holder = agent_id.or(command.agent_id.as_deref()).unwrap_or_default();
        let vault_path = expand_vault_path(&vault.path);
        // Atomically claim a single-use unlock OR observe an existing timed/persistent unlock
        // generation so carry-holds always revalidate against the exact unlock they observed.
        if let Some(guard) = VaultUnlockGuard::for_existing_unlock(vault_path.clone(), holder)? {
            return Ok(guard);
        }
        let Some((session_id, agent_id)) = self
            .preflight_vault_unlock_for_command_context(command, session_id, agent_id, operation)
            .await?
        else {
            return Ok(VaultUnlockGuard::not_required());
        };
        self.ensure_vault_unlocked_for_agent(&session_id, &agent_id, operation)
            .await
    }

    /// Ensures the Vault is actually open for a credential export command. Unlike preflight, an
    /// export must never piggyback on a single-use unlock held by another operation (even another
    /// overlapping launch from the same agent): each export gets a unique claim holder carried
    /// through the Room unlock wait/card flow (or fails closed with `vault_locked` when no Room
    /// is available).
    pub async fn ensure_vault_unlocked_for_export_command(
        &self,
        command: &crate::runtime::command::KernelCommand,
        launch_id: Option<&str>,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(VaultUnlockGuard::not_required());
        }
        let claim_holder =
            next_export_claim_holder(launch_id, command.agent_id.as_deref().unwrap_or_default());
        let vault_path = expand_vault_path(&vault.path);
        if let Some(guard) =
            VaultUnlockGuard::for_existing_unlock(vault_path.clone(), &claim_holder)?
        {
            return Ok(guard);
        }
        let session_id = command
            .session_id
            .as_deref()
            .ok_or_else(|| super::vault_unlock_request::vault_locked_error_for_path(&vault_path))?;
        let agent_id = self
            .vault_prompt_agent(session_id, command.agent_id.as_deref(), operation)
            .await?;
        self.ensure_vault_unlocked_for_agent_holder(session_id, &agent_id, &claim_holder, operation)
            .await
    }

    /// The Vault's path while the owner's client holds it open on a single-use
    /// unlock ("ask every time"), which the next operation uses up.
    pub fn client_single_use_unlock_path(&self) -> Result<Option<std::path::PathBuf>, DaemonError> {
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(None);
        }
        let path = expand_vault_path(&vault.path);
        Ok(crate::secret::chariox_vault_single_use_unlocked(&path)?.then_some(path))
    }

    /// Validate where an unlock interaction can be shown without acquiring a
    /// Vault lease. Verification of caller-supplied input can then run while
    /// the Vault stays locked; the actual write repeats this same preflight.
    pub async fn preflight_vault_unlock_for_command_context(
        &self,
        command: &crate::runtime::command::KernelCommand,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        operation: &'static str,
    ) -> Result<Option<(String, String)>, DaemonError> {
        let user_config = self.owned.config_projection.snapshot().user_config;
        if user_config.credential_vault.backend
            != crate::config::CredentialVaultBackend::CharioxEncrypted
        {
            return Ok(None);
        }
        let vault_path = expand_vault_path(&user_config.credential_vault.path);
        if crate::secret::chariox_encrypted_vault_status(&vault_path)?.unlocked {
            return Ok(None);
        }
        if self.client_single_use_unlock_path()?.is_some() {
            return Ok(None);
        }
        let session_id = session_id
            .or(command.session_id.as_deref())
            .ok_or_else(|| super::vault_unlock_request::vault_locked_error_for_path(&vault_path))?;
        let agent_id = self
            .vault_prompt_agent(
                session_id,
                agent_id.or(command.agent_id.as_deref()),
                operation,
            )
            .await?;
        Ok(Some((session_id.to_owned(), agent_id)))
    }

    /// The unlock popup is an agent's runtime interaction. Without a named
    /// agent it goes to the session's focus agent, the terminal the person is
    /// using; a session without agents cannot show it.
    pub async fn vault_prompt_agent(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        operation: &'static str,
    ) -> Result<String, DaemonError> {
        if let Some(agent_id) = agent_id {
            return Ok(agent_id.to_owned());
        }
        self.focused_agent_id(session_id)
            .await?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation,
                message: "The Vault is locked and this Room has no agent to show its unlock card: unlock it from the Vault window, then try again.".to_string(),
            })
    }

    pub async fn ensure_vault_unlocked_for_provider_run(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        let agent_id =
            provider_run
                .agent_instance_id()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation,
                    message: "provider run is not bound to an agent for vault unlock".to_string(),
                })?;
        self.ensure_vault_unlocked_for_agent(provider_run.session_id(), agent_id, operation)
            .await
    }

    /// The one way a Vault use waits for a person. The Room's unlock card is a kernel wait that
    /// lasts until the person answers it, cancels it or unlocks elsewhere; every use in the Room
    /// joins it. The use itself waits only as long as its caller can (`vault_unlock_wait`), and
    /// leaves the card open when it stops waiting.
    pub async fn ensure_vault_unlocked_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        self.ensure_vault_unlocked_for_agent_holder(session_id, agent_id, agent_id, operation)
            .await
    }

    pub async fn ensure_vault_unlocked_for_agent_holder(
        &self,
        session_id: &str,
        agent_id: &str,
        claim_holder: &str,
        operation: &'static str,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        self.ensure_vault_unlocked_for_agent_holder_with_wait(
            session_id,
            agent_id,
            claim_holder,
            operation,
            None,
        )
        .await
    }

    pub async fn ensure_vault_unlocked_for_queued_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        operation: &'static str,
        wait: QueuedPromptVaultWait<'_>,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        self.ensure_vault_unlocked_for_agent_holder_with_wait(
            session_id,
            agent_id,
            agent_id,
            operation,
            Some(wait),
        )
        .await
    }

    pub async fn ensure_vault_unlocked_for_agent_holder_with_wait(
        &self,
        session_id: &str,
        agent_id: &str,
        claim_holder: &str,
        operation: &'static str,
        mut queued_wait: Option<QueuedPromptVaultWait<'_>>,
    ) -> Result<VaultUnlockGuard, DaemonError> {
        let vault_config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault_config.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(VaultUnlockGuard::not_required());
        }
        let vault_path = expand_vault_path(&vault_config.path);
        let deadline = vault_unlock_wait(operation).map(|wait| tokio::time::Instant::now() + wait);
        // The card belongs to the Room; the turn that asked keeps its own lifetime, so a use
        // whose turn ended while it waited does not go on after the unlock.
        let asking_turn = self.active_turn(session_id, agent_id);
        let mut unlocked_via = None;
        loop {
            if crate::secret::chariox_encrypted_vault_status(&vault_path)?.unlocked {
                if let Some(mut guard) =
                    VaultUnlockGuard::for_existing_unlock(vault_path.clone(), claim_holder)?
                {
                    guard.unlocked_via = unlocked_via;
                    return Ok(guard);
                }
            }
            if let Some(wait) = queued_wait.as_ref() {
                if !self
                    .owned
                    .prompt_is_still_queued(session_id, agent_id, wait.prompt_id)
                {
                    if !self.owned.room_has_any_queued_prompt_by_id(session_id) {
                        withdraw_room_unlock_if_unwaited(&vault_path, session_id);
                    }
                    return Err(vault_unlock_withdrawn(operation));
                }
            }
            let mut end = match room_unlock(&vault_path, session_id) {
                RoomUnlock::Joined { end } => end,
                RoomUnlock::Opened {
                    sender,
                    end,
                    withdraw,
                } => {
                    let state = self.clone();
                    let (session_id, agent_id) = (session_id.to_owned(), agent_id.to_owned());
                    let (vault_path, vault_config) = (vault_path.clone(), vault_config.clone());
                    tokio::spawn(async move {
                        let ended = match Box::pin(state.hold_vault_unlock_card(
                            &session_id,
                            &agent_id,
                            operation,
                            &vault_path,
                            &vault_config,
                            withdraw,
                        ))
                        .await
                        {
                            Ok(via) => RoomUnlockEnd::Unlocked(via),
                            Err(error) => RoomUnlockEnd::Refused(std::sync::Arc::new(error)),
                        };
                        sender.send_replace(Some(ended));
                    });
                    end
                }
            };
            let mut wait_guard = RoomUnlockWaitGuard::enter(&vault_path, session_id, end.clone());
            let _waiting =
                super::vault_unlock_requests::AgentVaultWait::begin(session_id, agent_id);
            let ended: Result<Option<RoomUnlockEnd>, _> = match (deadline, queued_wait.as_mut()) {
                (None, None) => end.wait_for(Option::is_some).await.map(|v| (*v).clone()),
                (Some(deadline), _) => {
                    let ended = end.wait_for(Option::is_some);
                    tokio::select! {
                        biased;
                        ended = ended => ended.map(|v| (*v).clone()),
                        () = tokio::time::sleep_until(deadline) => {
                            if operation != VAULT_ADMIT_PROMPT {
                                wait_guard.leave_open_for_retry();
                            }
                            return Err(vault_unlock_card_open(operation));
                        }
                    }
                }
                (None, Some(wait)) => loop {
                    if !self
                        .owned
                        .prompt_is_still_queued(session_id, agent_id, wait.prompt_id)
                    {
                        if !self.owned.room_has_any_queued_prompt_by_id(session_id) {
                            wait_guard.withdraw_if_last();
                        }
                        return Err(vault_unlock_withdrawn(operation));
                    }
                    let outcome = {
                        let ended = end.wait_for(Option::is_some);
                        tokio::select! {
                            biased;
                            ended = ended => Some(ended.map(|v| (*v).clone())),
                            changed = wait.cancellations.changed() => {
                                if changed.is_ok() {
                                    let _ = *wait.cancellations.borrow_and_update();
                                    None
                                } else {
                                    Some(Ok(None))
                                }
                            }
                        }
                    };
                    match outcome {
                        Some(Ok(Some(ended))) => break Ok(Some(ended)),
                        Some(Ok(None)) => {
                            break end.wait_for(Option::is_some).await.map(|v| (*v).clone());
                        }
                        Some(Err(err)) => break Err(err),
                        None => {}
                    }
                },
            };
            let ended = ended.map_err(|_| DaemonError::LocalTransport {
                operation,
                message: "the Vault unlock card ended without an answer".into(),
            })?;
            match ended {
                Some(RoomUnlockEnd::Unlocked(via)) => {
                    if turn_ended(&asking_turn, &self.active_turn(session_id, agent_id)) {
                        return Err(DaemonError::LocalTransport {
                            operation,
                            message: "the turn that needed the Vault ended while it waited for the unlock".into(),
                        });
                    }
                    unlocked_via = via;
                }
                Some(RoomUnlockEnd::Refused(error)) => {
                    return Err(refusal_for_waiter(&error, operation))
                }
                None => unreachable!("wait_for returns an ended card"),
            }
        }
    }

    /// The agent's turn: its running prompt and its running provider run, when it has them. A
    /// prompt being cancelled is no longer the turn, as for a card bound to that turn.
    pub fn active_turn(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> (Option<String>, Option<String>) {
        let prompt = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .filter(|prompt| {
                matches!(
                    prompt.status(),
                    crate::session::PromptStatus::Running
                        | crate::session::PromptStatus::Dispatching
                )
            })
            .map(|prompt| prompt.id().to_owned());
        let run = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| run.state() == crate::provider::ProviderRunState::Running)
            .map(|run| run.id().to_owned());
        (prompt, run)
    }

    /// The Room's unlock card, from its first question to the unlock: a wrong passphrase asks
    /// again in the same card, and a person unlocking elsewhere ends it, naming that window. It
    /// has no deadline.
    pub async fn hold_vault_unlock_card(
        &self,
        session_id: &str,
        agent_id: &str,
        operation: &'static str,
        vault_path: &std::path::Path,
        vault_config: &crate::config::UserCredentialVaultConfig,
        mut withdraw: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<crate::local::VaultUnlockSurface>, DaemonError> {
        let mut unlocks = vault_unlock_notifications(vault_path);
        if vault_open_to_every_use(vault_path)? {
            return Ok(None);
        }
        if *withdraw.borrow() {
            return Err(vault_unlock_withdrawn(operation));
        }
        let mut problem: Option<String> = None;
        // One card serves every attempt; it closes with this wait, whichever way it ends.
        let card_id = format!("vault-unlock-{}-{}", agent_id, rand::random::<u64>());
        let mut card: Option<CloseInteractionOnDrop> = None;
        loop {
            let mut interaction = vault_passphrase_interaction(
                &self.vault_requester(session_id, agent_id),
                agent_id,
                &card_id,
                vault_config,
            );
            if let Some(problem) = problem.as_deref() {
                interaction = interaction.showing_problem(problem);
            }
            let resolution = match self
                .await_vault_unlock_interaction(
                    session_id,
                    interaction.clone(),
                    operation,
                    VaultUnlockSignals {
                        vault_path,
                        unlocks: &mut unlocks,
                        withdraw: &mut withdraw,
                    },
                    &mut card,
                )
                .await?
            {
                VaultUnlockWait::Answered(resolution) => resolution,
                VaultUnlockWait::UnlockedElsewhere(surface) => return Ok(Some(surface)),
                VaultUnlockWait::Withdrawn => return Err(vault_unlock_withdrawn(operation)),
            };
            let (passphrase, duration) = vault_unlock_answer(&interaction, resolution, operation)?;
            // "Just this once" belongs to the next use, whichever of the waiting uses takes it.
            let lease = match duration.lease(vault_config, true) {
                crate::secret::VaultUnlockLease::Operation => {
                    crate::secret::VaultUnlockLease::SingleUse
                }
                lease => lease,
            };
            // Human input must never hold the mutation lock across sessions.
            let unlock_request_lock = vault_unlock_request_lock(vault_path);
            let _mutation = unlock_request_lock.lock().await;
            if vault_open_to_every_use(vault_path)? {
                self.owned.settle_vault_unlocked(
                    session_id,
                    &card_id,
                    crate::local::VaultUnlockSurface::Card,
                )?;
                return Ok(None);
            }
            let owner = self
                .owned
                .session_store
                .get_session(session_id)?
                .owner_user_id()
                .to_owned();
            let status = match self
                .unlock_vault_counted(&owner, vault_path, passphrase.as_str(), lease, true)
                .await
            {
                Ok(status) => status,
                Err(DaemonError::VaultUnlock {
                    message,
                    retryable: true,
                    ..
                }) => {
                    problem = Some(message);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if duration == crate::local::VaultUnlockDuration::UnlockAtKernelStart {
                let kernel = self.owned.config_projection.snapshot();
                crate::secret::seal_vault_unlock_at_start(
                    vault_path,
                    &kernel.daemon_id,
                    &kernel.relay_private_key,
                )?;
            }
            self.owned.settle_vault_unlocked(
                session_id,
                &card_id,
                crate::local::VaultUnlockSurface::Card,
            )?;
            crate::logging::info_with_fields(
                "credential_vault",
                "Chariox vault unlocked",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "operation": operation,
                    "path": status.path.display().to_string(),
                    "expires_at_ms": status.expires_at_ms,
                    "single_use": lease == crate::secret::VaultUnlockLease::SingleUse,
                }),
            );
            if lease != crate::secret::VaultUnlockLease::SingleUse {
                notify_vault_unlocked(vault_path, crate::local::VaultUnlockSurface::Card);
                self.vault_opened_for_call_texts();
            }
            return Ok(None);
        }
    }

    /// An unlocked Vault raises no card: the answer is its status ("Vault unlocked until <time>"),
    /// and extending or locking it is the agent's own action. Only a passphrase change asks the
    /// person, through the passphrase cards. A locked Vault asks for the passphrase as before.
    pub async fn manage_credential_vault_unlock(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<VaultManaged, DaemonError> {
        self.manage_credential_vault(session_id, agent_id, None)
            .await
    }

    pub async fn manage_credential_vault(
        &self,
        session_id: &str,
        agent_id: &str,
        action: Option<&str>,
    ) -> Result<VaultManaged, DaemonError> {
        let user_config = self.owned.config_projection.snapshot().user_config;
        let vault_config = user_config.credential_vault;
        if vault_config.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            let status =
                crate::secret::process_memory_vault_status(expand_vault_path(&vault_config.path));
            return Ok(VaultManaged::done(status, "not_required".to_string()));
        }
        let vault_path = expand_vault_path(&vault_config.path);
        let status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
        let mut status = status;
        // A single-use unlock locks the Vault again when this guard drops: it lives to the end of the action.
        let mut unlock_guard = None;
        if !status.unlocked {
            let guard = self
                .ensure_vault_unlocked_for_agent(session_id, agent_id, "credential_vault_manage")
                .await?;
            status = crate::secret::chariox_encrypted_vault_status(&vault_path)?;
            // Unlocking is all a plain management call asked for; any other action goes on now the
            // Vault is open (a passphrase change asks for its passphrases, an extension applies).
            if matches!(action.unwrap_or("popup"), "popup" | "status") {
                return Ok(VaultManaged {
                    status,
                    action: "unlocked".to_string(),
                    unlocked_via: guard.unlocked_via(),
                });
            }
            unlock_guard = Some(guard);
        }

        match action.unwrap_or("popup") {
            "popup" | "status" => Ok(VaultManaged::done(status, "status".to_string())),
            "change_passphrase" => {
                let (status, action) = self
                    .change_credential_vault_passphrase(session_id, agent_id, &vault_path)
                    .await?;
                Ok(VaultManaged::done(status, action))
            }
            choice @ ("extend" | "extend_30m" | "extend_60m") => {
                let choice = if choice == "extend_60m" {
                    "extend_60m"
                } else {
                    "extend_30m"
                };
                let (status, action) = apply_vault_manage_choice(&vault_path, choice, &vault_config)?;
                // The extension is the new lease: the unlock that opened the Vault must not undo it.
                if let Some(guard) = unlock_guard.as_mut() {
                    guard.keep_unlocked();
                }
                Ok(VaultManaged::done(status, action))
            }
            other => Err(DaemonError::LocalTransport {
                operation: "credential_vault_manage",
                message: format!(
                    "unsupported vault action `{other}`; expected status, extend, extend_60m, lock, or change_passphrase"
                ),
            }),
        }
    }

    /// Asks for the current passphrase and the new one twice, each in its own
    /// secret interaction, then changes it (`change_vault_passphrase`, which
    /// also rotates the passkey). The current passphrase is checked exactly
    /// (no case folding), and nothing changes unless both new entries match.
    pub async fn change_credential_vault_passphrase(
        &self,
        session_id: &str,
        agent_id: &str,
        vault_path: &std::path::Path,
    ) -> Result<(crate::secret::CharioxVaultUnlockStatus, String), DaemonError> {
        let unlock_request_lock = vault_unlock_request_lock(vault_path);
        let _dedupe_guard = unlock_request_lock.lock().await;
        let owner = self
            .owned
            .session_store
            .get_session(session_id)?
            .owner_user_id()
            .to_owned();
        let current = self
            .vault_passphrase_change_entry(session_id, agent_id, VaultPassphraseChangeStep::Current)
            .await?;
        let new = self
            .vault_passphrase_change_entry(session_id, agent_id, VaultPassphraseChangeStep::New)
            .await?;
        let repeat = self
            .vault_passphrase_change_entry(session_id, agent_id, VaultPassphraseChangeStep::Repeat)
            .await?;
        if new.as_str() != repeat.as_str() {
            return Err(DaemonError::LocalTransport {
                operation: VAULT_PASSPHRASE_CHANGE,
                message:
                    "the two new Chariox vault passphrases differ; the passphrase is unchanged"
                        .to_string(),
            });
        }
        let status = self
            .change_vault_passphrase(&owner, vault_path, current, new)
            .await?;
        crate::logging::info_with_fields(
            "credential_vault",
            "Chariox vault passphrase changed",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "path": status.path.display().to_string(),
            }),
        );
        Ok((status, "passphrase_changed".to_string()))
    }

    pub async fn vault_passphrase_change_entry(
        &self,
        session_id: &str,
        agent_id: &str,
        step: VaultPassphraseChangeStep,
    ) -> Result<zeroize::Zeroizing<String>, DaemonError> {
        let resolution = self
            .await_vault_interaction(
                session_id,
                vault_passphrase_change_interaction(
                    &self.vault_requester(session_id, agent_id),
                    agent_id,
                    step,
                ),
                VAULT_PASSPHRASE_CHANGE,
                "vault passphrase change",
            )
            .await?;
        vault_secret_from_resolution(resolution, VAULT_PASSPHRASE_CHANGE)
    }
}

/// How a Vault prompt names who is asking: the agent's alias and the Room's
/// name when the kernel has them, never an id.
pub struct VaultRequester {
    pub agent: Option<String>,
    pub room: Option<String>,
}

impl VaultRequester {
    pub fn subject(&self) -> String {
        match (&self.agent, &self.room) {
            (Some(agent), Some(room)) => format!("{agent} in {room}"),
            (Some(agent), None) => agent.clone(),
            (None, Some(room)) => format!("An agent in {room}"),
            (None, None) => "An agent".to_string(),
        }
    }

    pub fn room_prefix(&self) -> String {
        self.room
            .as_ref()
            .map(|room| format!("{room}: "))
            .unwrap_or_default()
    }
}

impl KernelRuntimeState {
    pub fn vault_requester(&self, session_id: &str, agent_id: &str) -> VaultRequester {
        VaultRequester {
            agent: self
                .owned
                .agent_store
                .get_agent(agent_id)
                .ok()
                .and_then(|agent| agent.alias().map(str::to_owned)),
            room: self
                .owned
                .session_store
                .get_session(session_id)
                .ok()
                .and_then(|session| session.alias().map(str::to_owned)),
        }
    }
}

/// The provider cuts an agent's tool call at 300 s; the call stops waiting on the card just
/// before that, and the card stays open for the person.
pub const VAULT_UNLOCK_TOOL_WAIT: std::time::Duration = std::time::Duration::from_secs(280);
/// A launch or recovery a person may be watching ends quickly with the card left open.
pub const VAULT_UNLOCK_LAUNCH_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// A prompt submit never waits for a person: it opens the card and queues the prompt.
pub const VAULT_ADMIT_PROMPT: &str = "admit prompt";
/// A queued prompt's start waits on the card for as long as the person needs.
pub const VAULT_START_QUEUED_PROMPT: &str = "start queued prompt";
pub const VAULT_UNLOCK_WITHDRAWN: &str = "vault_unlock_withdrawn";
/// An unattended workflow provider launch waits on the card for as long as the person needs.
pub const VAULT_LAUNCH_WORKFLOW_PROVIDER: &str = "launch workflow provider run";
pub const VAULT_UNLOCK_CARD_OPEN: &str = "vault_unlock_card_open";
pub const VAULT_PASSPHRASE_CHANGE: &str = "credential_vault_change_passphrase";

pub struct QueuedPromptVaultWait<'a> {
    pub prompt_id: &'a str,
    pub cancellations: &'a mut tokio::sync::watch::Receiver<u64>,
}

pub fn vault_unlock_withdrawn(operation: &'static str) -> DaemonError {
    DaemonError::VaultUnlock {
        code: VAULT_UNLOCK_WITHDRAWN,
        message: format!("The queued prompt waiting on {operation} was cancelled."),
        retryable: false,
    }
}

impl KernelRuntimeOwnedState {
    pub fn prompt_is_still_queued(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> bool {
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        let (_, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        queued.iter().any(|prompt| prompt.id() == prompt_id)
    }

    pub fn room_has_any_queued_prompt_by_id(&self, session_id: &str) -> bool {
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        self.room_has_any_queued_prompt(&session)
    }

    pub fn room_has_any_queued_prompt(&self, session: &crate::session::RuntimeSession) -> bool {
        self.agent_store
            .get_session_agents(session.id())
            .into_iter()
            .any(|agent| {
                self.prompt_state_owner
                    .peek_next_queued_prompt(session, agent.id())
                    .is_some()
            })
            || session.prompt_states().keys().any(|agent_id| {
                self.prompt_state_owner
                    .peek_next_queued_prompt(session, agent_id)
                    .is_some()
            })
    }

    pub fn withdraw_room_vault_unlock_if_unwaited(&self, session_id: &str) {
        let vault_config = self
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault_config.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return;
        }
        let vault_path = expand_vault_path(&vault_config.path);
        withdraw_room_unlock_if_unwaited(&vault_path, session_id);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultPassphraseChangeStep {
    Current,
    New,
    Repeat,
}

pub fn vault_passphrase_change_interaction(
    requester: &VaultRequester,
    agent_id: &str,
    step: VaultPassphraseChangeStep,
) -> crate::session::RuntimeInteraction {
    let (slug, label, message) = match step {
        VaultPassphraseChangeStep::Current => (
            "current",
            "Current passphrase",
            "Enter the current vault passphrase (your Chariox passkey).",
        ),
        VaultPassphraseChangeStep::New => {
            ("new", "New passphrase", "Enter the new vault passphrase.")
        }
        VaultPassphraseChangeStep::Repeat => (
            "repeat",
            "Repeat new passphrase",
            "Enter the new vault passphrase again.",
        ),
    };
    crate::session::RuntimeInteraction::new(
        format!(
            "vault-passphrase-{slug}-{}-{}",
            agent_id,
            crate::session::unix_epoch_ms()
        ),
        agent_id,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Critical,
        Some("Change Chariox Vault Passphrase".to_string()),
        format!("{}{message}", requester.room_prefix()),
        vec![crate::session::RuntimeInteractionChoice::new(
            "cancel",
            "Cancel",
            "cancel",
            Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
        )],
        Some(crate::session::RuntimeInteractionCustomChoice::secret(
            "passphrase",
            label,
            Some("Passphrase".to_string()),
            Some(1),
            Some(512),
        )),
        Some(300),
        Some("cancel".to_string()),
    )
}

/// The asking turn ended when its prompt or its provider run is no longer the agent's; a turn
/// that started while the use waited (none was running when it asked) is not an end.
pub fn turn_ended(
    asking: &(Option<String>, Option<String>),
    now: &(Option<String>, Option<String>),
) -> bool {
    (asking.0.is_some() && asking.0 != now.0) || (asking.1.is_some() && asking.1 != now.1)
}

pub fn is_agent_vault_tool(operation: &str) -> bool {
    operation.starts_with("runtime_tool_")
        || operation.starts_with("vault_")
        || matches!(
            operation,
            "credential_vault_manage"
                | "kernel_browser_paste_secret"
                | "web_bot_auth"
                | "agent_auth_register"
                | "agent_auth_store"
        )
}

/// The Vault is open, and not only for one operation's "once" unlock.
pub fn vault_open_to_every_use(path: &std::path::Path) -> Result<bool, DaemonError> {
    Ok(
        crate::secret::chariox_encrypted_vault_status(path)?.unlocked
            && !crate::secret::chariox_vault_held_for_another(path, None)?,
    )
}

pub fn next_export_claim_holder(launch_id: Option<&str>, agent_id: &str) -> String {
    static NEXT_EXPORT_CLAIM_ID: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT_EXPORT_CLAIM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(
        "export:{}:{}:{seq}",
        launch_id.unwrap_or("unkeyed"),
        agent_id
    )
}

/// How long a Vault use waits on the Room's unlock card; `None` waits until it ends.
pub fn vault_unlock_wait(operation: &str) -> Option<std::time::Duration> {
    match operation {
        VAULT_START_QUEUED_PROMPT | VAULT_LAUNCH_WORKFLOW_PROVIDER => None,
        VAULT_ADMIT_PROMPT => Some(std::time::Duration::ZERO),
        tool if is_agent_vault_tool(tool) => Some(VAULT_UNLOCK_TOOL_WAIT),
        _ => Some(VAULT_UNLOCK_LAUNCH_WAIT),
    }
}

/// A use that stopped waiting while the Room's unlock card stays open for the person.
pub fn vault_unlock_card_open(operation: &str) -> DaemonError {
    let next = if is_agent_vault_tool(operation) {
        "call this tool again once the Vault is unlocked"
    } else {
        "try again once the Vault is unlocked"
    };
    DaemonError::VaultUnlock {
        code: VAULT_UNLOCK_CARD_OPEN,
        message: format!("The Vault is locked. The unlock card is open in this Room: {next}."),
        retryable: true,
    }
}

pub fn is_vault_unlock_card_open(error: &DaemonError) -> bool {
    matches!(error, DaemonError::VaultUnlock { code, .. } if *code == VAULT_UNLOCK_CARD_OPEN)
}

/// Every use that waited on a card gets the reason it ended without an unlock.
pub fn refusal_for_waiter(error: &DaemonError, operation: &'static str) -> DaemonError {
    match *error {
        DaemonError::VaultUnlock {
            code,
            ref message,
            retryable,
        } => DaemonError::VaultUnlock {
            code,
            message: message.clone(),
            retryable,
        },
        ref other => DaemonError::LocalTransport {
            operation,
            message: other.to_string(),
        },
    }
}

pub fn vault_unlock_choice_label(duration: crate::local::VaultUnlockDuration) -> String {
    use crate::local::VaultUnlockDuration;
    match duration {
        VaultUnlockDuration::Once => "Just this once".to_string(),
        VaultUnlockDuration::Minutes { minutes } if minutes % 60 == 0 && minutes > 60 => {
            format!("{} hours", minutes / 60)
        }
        VaultUnlockDuration::Minutes { minutes: 60 } => "1 hour".to_string(),
        VaultUnlockDuration::Minutes { minutes: 1 } => "1 minute".to_string(),
        VaultUnlockDuration::Minutes { minutes } => format!("{minutes} minutes"),
        VaultUnlockDuration::UntilKernelStops => "Until the kernel stops".to_string(),
        VaultUnlockDuration::UnlockAtKernelStart => "Unlock at kernel start".to_string(),
    }
}

pub fn vault_unlock_choice_id(duration: crate::local::VaultUnlockDuration) -> String {
    use crate::local::VaultUnlockDuration;
    match duration {
        VaultUnlockDuration::Once => "unlock_once".to_string(),
        VaultUnlockDuration::Minutes { minutes } => format!("unlock_{minutes}m"),
        VaultUnlockDuration::UntilKernelStops => "unlock_kernel".to_string(),
        VaultUnlockDuration::UnlockAtKernelStart => "unlock_at_start".to_string(),
    }
}

pub fn vault_passphrase_interaction(
    requester: &VaultRequester,
    agent_id: &str,
    id: &str,
    config: &crate::config::UserCredentialVaultConfig,
) -> crate::session::RuntimeInteraction {
    let options = crate::local::VaultUnlockOptions::for_config(config);
    let mut choices = options
        .durations
        .iter()
        .map(|&duration| {
            let label = vault_unlock_choice_label(duration);
            crate::session::RuntimeInteractionChoice::new(
                vault_unlock_choice_id(duration),
                label.clone(),
                label,
                Some(if duration == options.default {
                    crate::session::RuntimeInteractionChoiceStyle::Primary
                } else {
                    crate::session::RuntimeInteractionChoiceStyle::Secondary
                }),
            )
            .unlocking_vault(duration)
        })
        .collect::<Vec<_>>();
    choices.push(crate::session::RuntimeInteractionChoice::new(
        "cancel",
        "Cancel",
        "cancel",
        Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
    ));
    crate::session::RuntimeInteraction::new(
        id,
        agent_id,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Critical,
        Some("Unlock Chariox Vault".to_string()),
        format!(
            "{} needs the Vault. Enter the vault passphrase.",
            requester.subject()
        ),
        choices,
        Some(crate::session::RuntimeInteractionCustomChoice::secret(
            "passphrase",
            "Vault passphrase",
            Some("Passphrase".to_string()),
            Some(1),
            Some(512),
        )),
        None,
        None,
    )
}

/// The passphrase and duration the owner answered a Vault unlock question with.
pub fn vault_unlock_answer(
    interaction: &crate::session::RuntimeInteraction,
    resolution: super::PendingInteractionResolution,
    operation: &'static str,
) -> Result<
    (
        zeroize::Zeroizing<String>,
        crate::local::VaultUnlockDuration,
    ),
    DaemonError,
> {
    // A client without a duration control (the terminal) answers with the typed
    // passphrase alone and gets the duration the card preselects.
    let preselected = || {
        interaction
            .choices()
            .iter()
            .find(|choice| {
                choice.style() == Some(crate::session::RuntimeInteractionChoiceStyle::Primary)
            })
            .and_then(crate::session::RuntimeInteractionChoice::vault_unlock)
    };
    let duration = match resolution.choice_id.as_deref() {
        Some("passphrase") => preselected(),
        Some(id) => interaction
            .choice(id)
            .and_then(crate::session::RuntimeInteractionChoice::vault_unlock),
        None => None,
    };
    match (resolution.status, duration, resolution.reply) {
        ("answered", Some(duration), Some(passphrase)) => {
            Ok((zeroize::Zeroizing::new(passphrase), duration))
        }
        // The kernel withdrew or closed the card without an owner answer (timeout, shutdown, or
        // unavailable room): nobody declined, so what waited on it stays to ask again.
        (status, ..) if status != "answered" => Err(DaemonError::VaultUnlock {
            code: "vault_unlock_card_closed",
            message: "The Vault unlock card closed without an answer.".into(),
            retryable: true,
        }),
        (_, None, _) => Err(DaemonError::VaultUnlock {
            code: "vault_unlock_declined",
            message:
                "The Vault unlock was cancelled: unlock it from the Vault window, then try again."
                    .into(),
            retryable: false,
        }),
        _ => Err(DaemonError::LocalTransport {
            operation,
            message: "Chariox vault unlock resolved without a passphrase".into(),
        }),
    }
}

pub fn vault_secret_from_resolution(
    resolution: super::PendingInteractionResolution,
    operation: &'static str,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    if resolution.is_timed_out() {
        return Err(DaemonError::LocalTransport {
            operation,
            message: "Chariox vault passphrase change timed out".into(),
        });
    }
    match resolution.explicit_choice() {
        Some("cancel") => Err(DaemonError::LocalTransport {
            operation,
            message: "Chariox vault passphrase change was cancelled".into(),
        }),
        Some("passphrase") => resolution
            .reply
            .map(zeroize::Zeroizing::new)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation,
                message: "Chariox vault passphrase change resolved without a passphrase".into(),
            }),
        None => Err(DaemonError::LocalTransport {
            operation,
            message: "Chariox vault passphrase change closed without an answer".into(),
        }),
        Some(_) => Err(DaemonError::LocalTransport {
            operation,
            message: "Chariox vault passphrase change resolved without a passphrase".into(),
        }),
    }
}

pub fn apply_vault_manage_choice(
    vault_path: &std::path::Path,
    choice_id: &str,
    config: &crate::config::UserCredentialVaultConfig,
) -> Result<(crate::secret::CharioxVaultUnlockStatus, String), DaemonError> {
    match choice_id {
        "extend_30m" => {
            let status = crate::secret::extend_chariox_encrypted_vault(
                vault_path,
                crate::secret::VaultUnlockLease::TtlMinutes(30.min(config.max_ttl_minutes)),
            )?;
            Ok((status, "extended_30m".to_string()))
        }
        "extend_60m" => {
            let status = crate::secret::extend_chariox_encrypted_vault(
                vault_path,
                crate::secret::VaultUnlockLease::TtlMinutes(60.min(config.max_ttl_minutes)),
            )?;
            Ok((status, "extended_60m".to_string()))
        }
        "lock_now" => {
            crate::secret::lock_chariox_encrypted_vault(vault_path)?;
            crate::secret::clear_vault_secret_process_cache()?;
            let status = crate::secret::chariox_encrypted_vault_status(vault_path)?;
            Ok((status, "locked".to_string()))
        }
        _ => {
            let status = crate::secret::chariox_encrypted_vault_status(vault_path)?;
            Ok((status, "dismissed".to_string()))
        }
    }
}

pub fn vault_unlock_request_lock(path: &std::path::Path) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    super::vault_unlock_requests::vault_unlock_request_lock(path)
}

pub fn expand_vault_path(path: &str) -> std::path::PathBuf {
    if path == "~" {
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
            return home;
        }
    }
    if let Some(suffix) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
            return home.join(suffix);
        }
    }
    std::path::PathBuf::from(path)
}
