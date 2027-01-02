// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::claude_setup_token_login;
use crate::error::DaemonError;
use crate::local::{
    DeleteCredentialSecretRequest, GetCredentialVaultStatusRequest, GetUserConfigRequest,
    GetUserConfigSchemaRequest, LocalDaemonRequest, LocalDaemonResponse,
    LockCredentialVaultRequest, ManageCredentialVaultRequest, SetCredentialSecretRequest,
    SetProviderAccountCredentialRequest, SetUserConfigValueRequest,
    SetWorkspaceLiveSyncModeRequest, UnsetUserConfigValueRequest, UserConfigMutationEffect,
};
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::{KernelRuntimeState, ProviderReloadTrigger};
use crate::runtime::user_config_policy::{
    summarize_provider_reload_outcomes, user_config_mutation_effects, UserConfigMutation,
};

pub async fn execute_user_config_request(
    config_projection: &DaemonConfigProjectionStore,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::GetUserConfig(request) => {
            let response = execute_get_user_config_request(config_projection, request).await?;
            Ok(settings_for_caller(command, response))
        }
        LocalDaemonRequest::GetUserConfigSchema(request) => {
            execute_get_user_config_schema_request(request).await
        }
        LocalDaemonRequest::SetUserConfigValue(request) => {
            execute_set_user_config_value_request(runtime_state, request).await
        }
        LocalDaemonRequest::SetWorkspaceLiveSyncMode(request) => {
            execute_set_workspace_live_sync_mode_request(runtime_state, command, request).await
        }
        LocalDaemonRequest::UnsetUserConfigValue(request) => {
            execute_unset_user_config_value_request(runtime_state, request).await
        }
        LocalDaemonRequest::OwnerVault(request) => {
            runtime_state.owner_vault(command, request).await
        }
        LocalDaemonRequest::SetProjectEnvironmentSecret(request) => {
            runtime_state
                .set_project_environment_secret(command, request)
                .await
        }
        LocalDaemonRequest::SetCredentialSecret(request) => {
            execute_set_credential_secret_request(
                config_projection,
                runtime_state,
                command,
                request,
            )
            .await
        }
        LocalDaemonRequest::DeleteCredentialSecret(request) => {
            execute_delete_credential_secret_request(
                config_projection,
                runtime_state,
                command,
                request,
            )
            .await
        }
        LocalDaemonRequest::SetProviderAccountCredential(request) => {
            execute_set_provider_account_credential_request(
                config_projection,
                runtime_state,
                command,
                request,
            )
            .await
        }
        LocalDaemonRequest::GetCredentialVaultStatus(request) => {
            execute_get_credential_vault_status_request(
                config_projection,
                runtime_state,
                command,
                request,
            )
        }
        LocalDaemonRequest::LockCredentialVault(request) => {
            execute_lock_credential_vault_request(config_projection, request).await
        }
        LocalDaemonRequest::UnlockCredentialVault(request) => {
            let owner = runtime_state.owner_client_user_id(command)?;
            let (status, action) = runtime_state
                .unlock_credential_vault_for_owner(&owner, request)
                .await?;
            runtime_state.calls().clear_call_no_voice_reasons();
            Ok(LocalDaemonResponse::CredentialVaultUnlocked {
                status,
                action: action.to_string(),
            })
        }
        LocalDaemonRequest::CreateCredentialVault(request) => {
            let owner = runtime_state.owner_client_user_id(command)?;
            let status = runtime_state
                .create_credential_vault_for_owner(&owner, request)
                .await?;
            runtime_state.calls().clear_call_no_voice_reasons();
            Ok(LocalDaemonResponse::CredentialVaultUnlocked {
                status,
                action: "created".to_string(),
            })
        }
        LocalDaemonRequest::SealCredentialVaultKey(request) => {
            runtime_state.owner_client_user_id(command)?;
            Ok(LocalDaemonResponse::CredentialVaultKeySealed {
                seed: runtime_state.seal_credential_vault_key(request)?,
            })
        }
        LocalDaemonRequest::SetCredentialVaultUnlockAtStart(request) => {
            runtime_state.owner_client_user_id(command)?;
            let status = runtime_state
                .set_credential_vault_unlock_at_start_for_owner(request)
                .await?;
            Ok(LocalDaemonResponse::CredentialVaultUnlockAtStartUpdated { status })
        }
        LocalDaemonRequest::ManageCredentialVault(request) => {
            execute_manage_credential_vault_request(runtime_state, request).await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "user config request",
            message: "unsupported user config request".to_string(),
        }),
    }
}

pub async fn execute_set_provider_account_credential_request(
    config_projection: &DaemonConfigProjectionStore,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    mut request: SetProviderAccountCredentialRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let owner_user_id =
        runtime_state.provider_account_authority_owner_user_id(&command_caller_user_id(command));
    if crate::provider::canonical_provider_family(&request.provider) == Some("claude") {
        request.account_profile = runtime_state
            .provider_account_profile_registry()
            .credential_source_profile_id(&owner_user_id, "claude", &request.account_profile)?;
    }
    if request.run {
        return claude_setup_token_login::start(runtime_state, command, request).await;
    }
    let provider = crate::provider::validate_provider_account_credential_input(
        &request.provider,
        &request.value,
    )?
    .to_string();
    let profile = runtime_state.provider_account_profile_registry().get(
        &owner_user_id,
        &provider,
        &request.account_profile,
    )?;
    claude_setup_token_login::ensure_replacement_allowed(
        &owner_user_id,
        &profile.profile_id,
        request.overwrite,
    )
    .await?;
    let _ = runtime_state
        .preflight_vault_unlock_for_command_context(
            command,
            request.session_id.as_deref(),
            request.agent_id.as_deref(),
            "provider_account_credential_set",
        )
        .await?;
    let token = zeroize::Zeroizing::new(request.value.trim().to_string());
    claude_setup_token_login::verify_account_token(
        runtime_state,
        &owner_user_id,
        &profile.profile_id,
        &token,
    )
    .await?;
    let _vault_unlock = runtime_state
        .ensure_vault_unlocked_for_command_context(
            command,
            request.session_id.as_deref(),
            request.agent_id.as_deref(),
            "provider_account_credential_set",
        )
        .await?;
    let config = config_projection.snapshot();
    let stored = runtime_state
        .provider_account_profile_registry()
        .with_registered_login(&owner_user_id, &provider, &profile.profile_id, || {
            let _aside = crate::provider::set_aside_unreadable_account_entry(
                &owner_user_id,
                &provider,
                &profile.profile_id,
                request.overwrite,
            )?;
            crate::provider::store_provider_account_credential(
                &config,
                &owner_user_id,
                &provider,
                &profile.profile_id,
                &token,
                request.overwrite,
            )
        })?;
    runtime_state
        .invalidate_claude_token_check(&owner_user_id, &profile.profile_id)
        .await;
    claude_setup_token_login::record_verified_token(
        runtime_state,
        &owner_user_id,
        &profile.profile_id,
    )
    .await;
    Ok(LocalDaemonResponse::ProviderAccountCredentialStored {
        provider,
        account_profile: profile.profile_id,
        credential_id: stored.credential_id,
        replaced: stored.replaced,
    })
}

pub async fn execute_get_user_config_request(
    config_projection: &DaemonConfigProjectionStore,
    _request: GetUserConfigRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    Ok(LocalDaemonResponse::UserConfig {
        path: config.user_config_path().clone(),
        config: config.user_config,
    })
}

pub async fn execute_get_user_config_schema_request(
    _request: GetUserConfigSchemaRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::UserConfigSchema {
        entries: crate::config::DaemonConfig::user_config_schema(),
    })
}

pub async fn execute_set_user_config_value_request(
    runtime_state: &KernelRuntimeState,
    request: SetUserConfigValueRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (config, effects) = apply_user_config_mutation(
        runtime_state,
        UserConfigMutation::Set {
            path: request.path,
            value: request.value,
        },
    )
    .await?;
    Ok(LocalDaemonResponse::UserConfigUpdated {
        path: config.user_config_path().clone(),
        config: config.user_config,
        effects,
    })
}

pub async fn execute_set_workspace_live_sync_mode_request(
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    request: SetWorkspaceLiveSyncModeRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let session_id = request.session_id.clone();
    let session = runtime_state.set_workspace_live_sync_mode(
        &session_id,
        request.mode,
        &command_caller_user_id(command),
        Some(command),
    )?;
    let outcomes = runtime_state
        .apply_provider_reload_policy(ProviderReloadTrigger::SessionWorkspaceLiveSyncModeChanged {
            session_id,
        })
        .await?;
    let summary = summarize_provider_reload_outcomes(&outcomes);
    let message = if summary.reloaded == 0 && summary.deferred == 0 {
        "session workspace live sync mode updated; no running provider needed reload".to_string()
    } else {
        format!(
            "session workspace live sync mode updated; provider reloads: {} reloaded, {} deferred, {} unaffected",
            summary.reloaded, summary.deferred, summary.unaffected
        )
    };
    Ok(LocalDaemonResponse::WorkspaceLiveSyncModeUpdated {
        session,
        effects: vec![UserConfigMutationEffect {
            kind: "provider_reload".to_string(),
            path: "session.workspace_live_sync_mode".to_string(),
            message,
            provider_reload: Some(summary),
        }],
    })
}

pub async fn execute_unset_user_config_value_request(
    runtime_state: &KernelRuntimeState,
    request: UnsetUserConfigValueRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let (config, effects) = apply_user_config_mutation(
        runtime_state,
        UserConfigMutation::Unset { path: request.path },
    )
    .await?;
    Ok(LocalDaemonResponse::UserConfigUpdated {
        path: config.user_config_path().clone(),
        config: config.user_config,
        effects,
    })
}

async fn apply_user_config_mutation(
    runtime_state: &KernelRuntimeState,
    mutation: UserConfigMutation,
) -> Result<(crate::config::DaemonConfig, Vec<UserConfigMutationEffect>), DaemonError> {
    let changed_path = match &mutation {
        UserConfigMutation::Set { path, .. } | UserConfigMutation::Unset { path } => {
            path.trim().to_string()
        }
    };
    let config = match mutation {
        UserConfigMutation::Set { path, value } => {
            runtime_state.set_user_config_value(path, value).await?
        }
        UserConfigMutation::Unset { path } => runtime_state.unset_user_config_value(path).await?,
    };
    let effects = user_config_mutation_effects(runtime_state, &changed_path).await?;
    Ok((config, effects))
}

pub async fn execute_set_credential_secret_request(
    config_projection: &DaemonConfigProjectionStore,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    request: SetCredentialSecretRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _vault_unlock = runtime_state
        .ensure_vault_unlocked_for_command_context(
            command,
            request.session_id.as_deref(),
            request.agent_id.as_deref(),
            "credential_secret_set",
        )
        .await?;
    let user_config = config_projection.snapshot().user_config;
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &user_config.credential_vault,
    )?;
    let _observation_guard = runtime_state.vault_observation_mutation_guard().await;
    // Row 2989: if a Vault key backs a SiteLogin entry, replacing its password via
    // SetCredentialSecret must preserve the stored encrypted username and never overwrite the
    // slot with a raw plain password string.
    let value_to_store = {
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        require_no_unreadable_holder(&registry, &request.key, "credential_secret_set")?;
        let is_site_login_slot = registry.list()?.into_iter().any(|entry| {
            matches!(
                &entry.source,
                crate::config::UserCredentialSourceConfig::Vault { key }
                    if key.trim() == request.key.trim()
            ) && crate::config::vault_kind::VaultKind::is_site_login(&entry)
        });
        if is_site_login_slot {
            let existing = service
                .vault_secret_for_dictation(&request.key)?
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "credential_secret_set",
                    message: "This site login entry has no saved username; save username and password together.".into(),
                })?;
            let login = crate::config::SiteLogin::parse(existing.as_str())?;
            login.with_password(&request.value)?.canonical()
        } else {
            zeroize::Zeroizing::new(request.value.clone())
        }
    };
    if !request.value.is_empty() {
        runtime_state
            .revoke_vault_observation_values(&request.key)
            .await?;
    }
    service.set_vault_secret(&request.key, value_to_store.as_str())?;
    crate::credential::CharioxCredentialRegistry::user()?.vault_key_has_new_value(&request.key)?;
    runtime_state.calls().clear_call_no_voice_reasons();
    if !request.value.is_empty() {
        runtime_state.refill_environment_secrets_at_vault_key(&request.key)?;
    }
    Ok(LocalDaemonResponse::CredentialSecretStored { key: request.key })
}

pub async fn execute_delete_credential_secret_request(
    config_projection: &DaemonConfigProjectionStore,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    request: DeleteCredentialSecretRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let _vault_unlock = runtime_state
        .ensure_vault_unlocked_for_command_context(
            command,
            request.session_id.as_deref(),
            request.agent_id.as_deref(),
            "credential_secret_delete",
        )
        .await?;
    let user_config = config_projection.snapshot().user_config;
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &user_config.credential_vault,
    )?;
    let _observation_guard = runtime_state.vault_observation_mutation_guard().await;
    require_no_unreadable_holder(
        &crate::credential::CharioxCredentialRegistry::user()?,
        &request.key,
        "credential_secret_delete",
    )?;
    runtime_state
        .revoke_vault_observation_values(&request.key)
        .await?;
    service.delete_vault_secret(&request.key)?;
    Ok(LocalDaemonResponse::CredentialSecretDeleted { key: request.key })
}

/// A raw write or delete never touches the value of an entry that cannot be read.
fn require_no_unreadable_holder(
    registry: &crate::credential::CharioxCredentialRegistry,
    key: &str,
    operation: &'static str,
) -> Result<(), DaemonError> {
    match registry.unreadable_handle_using_vault_key(key, None)? {
        Some(id) => Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "Chariox cannot read the Vault entry `{id}` that uses this value. It was left as it is."
            ),
        }),
        None => Ok(()),
    }
}

fn execute_get_credential_vault_status_request(
    config_projection: &DaemonConfigProjectionStore,
    runtime_state: &KernelRuntimeState,
    command: &KernelCommand,
    _request: GetCredentialVaultStatusRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let status = credential_vault_status(config_projection)?;
    let unlock = crate::local::VaultUnlockOptions::for_config(
        &config_projection.snapshot().user_config.credential_vault,
    );
    let copy_unlock_requests = runtime_state
        .owner_client_user_id(command)
        .ok()
        .map(|owner| runtime_state.account_copy_unlock_requests(&owner))
        .unwrap_or_default();
    Ok(LocalDaemonResponse::CredentialVaultStatus {
        status,
        unlock,
        copy_unlock_requests,
    })
}

pub async fn execute_lock_credential_vault_request(
    config_projection: &DaemonConfigProjectionStore,
    _request: LockCredentialVaultRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let user_config = config_projection.snapshot().user_config;
    if user_config.credential_vault.backend
        != crate::config::CredentialVaultBackend::CharioxEncrypted
    {
        return Err(DaemonError::VaultUnlock {
            code: "vault_lock_unsupported",
            message: "This worker uses an empty, in-memory Vault that cannot be locked."
                .to_string(),
            retryable: false,
        });
    }
    let path = user_config.credential_vault.path.clone();
    crate::secret::lock_chariox_encrypted_vault(&path)?;
    crate::secret::clear_vault_secret_process_cache()?;
    let status = credential_vault_status(config_projection)?;
    Ok(LocalDaemonResponse::CredentialVaultLocked { status })
}

pub async fn execute_manage_credential_vault_request(
    runtime_state: &KernelRuntimeState,
    request: ManageCredentialVaultRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.require_unlocked_vault()?;
    let agent_id = runtime_state
        .vault_prompt_agent(
            &request.session_id,
            request.agent_id.as_deref(),
            "credential_vault_manage",
        )
        .await?;
    let managed = runtime_state
        .manage_credential_vault_unlock(&request.session_id, &agent_id)
        .await?;
    Ok(LocalDaemonResponse::CredentialVaultManaged {
        status: managed.status,
        action: managed.action,
    })
}

fn credential_vault_status(
    config_projection: &DaemonConfigProjectionStore,
) -> Result<crate::secret::CharioxVaultUnlockStatus, DaemonError> {
    let vault = config_projection.snapshot().user_config.credential_vault;
    if vault.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
        return Ok(crate::secret::process_memory_vault_status(&vault.path));
    }
    crate::secret::chariox_encrypted_vault_status(&vault.path)
}

#[cfg(test)]
mod tests;

/// Row 405: an agent reads the owner's settings, never the sections that can carry secrets
/// (relay, kernel access, secret link, Vault, web bot auth); those read as their defaults.
fn settings_for_caller(
    command: &KernelCommand,
    response: LocalDaemonResponse,
) -> LocalDaemonResponse {
    let agent = matches!(
        command.caller.connection_class,
        Some(
            crate::local::KernelConnectionClass::KernelAgent
                | crate::local::KernelConnectionClass::ExternalAgent
        )
    );
    match response {
        LocalDaemonResponse::UserConfig { path, mut config } if agent => {
            config.relay = Default::default();
            config.kernel_access = Default::default();
            config.secret_link = Default::default();
            config.credential_vault = Default::default();
            config.web_bot_auth = Default::default();
            LocalDaemonResponse::UserConfig { path, config }
        }
        response => response,
    }
}

#[cfg(any(test, feature = "test-support"))]
#[test]
fn an_agent_reads_settings_without_the_secret_sections() {
    let mut config = crate::config::CharioxUserConfig::default();
    config.relay.url = Some("https://relay.example".into());
    let mut command = KernelCommand::from_local_request(
        "c",
        None,
        None,
        &LocalDaemonRequest::GetUserConfig(GetUserConfigRequest),
    );
    let response = || LocalDaemonResponse::UserConfig {
        path: "p".into(),
        config: config.clone(),
    };
    let LocalDaemonResponse::UserConfig { config: person, .. } =
        settings_for_caller(&command, response())
    else {
        panic!("config")
    };
    assert_eq!(person.relay.url.as_deref(), Some("https://relay.example"));
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    let LocalDaemonResponse::UserConfig { config: agent, .. } =
        settings_for_caller(&command, response())
    else {
        panic!("config")
    };
    assert_eq!(agent.relay.url, None);
}
