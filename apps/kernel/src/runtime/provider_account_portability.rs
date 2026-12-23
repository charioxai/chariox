//! MP-08 / MP-11: kernel-owned provider credential portability, separate from
//! human Cloud mutations. Preflight reads only existing provider-native exports
//! and drops their bytes; callers receive an empty acknowledgement.
use crate::account_profile::{
    provider_account_authority_owner_user_id, ProviderAccountAuthState,
    ProviderAccountContextTransfer, ProviderAccountProfile, ProviderAccountProfileRegistry,
};
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, PreflightProviderAccountPortabilityRequest,
    ProviderAccountTransferProfile, ProviderAccountTransferSelection,
};
use crate::managed_context::package::ManagedContextKernelSelection;
use crate::runtime::claude_setup_token_login::{
    CLAUDE_SETUP_TOKEN_METHOD, CLAUDE_SUBSCRIPTION_METHOD,
};
use crate::runtime::command::KernelCommand;

pub(crate) async fn execute_preflight(
    runtime_state: &crate::runtime::state::KernelRuntimeState,
    config: &DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    command: &KernelCommand,
    request: &PreflightProviderAccountPortabilityRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    if !crate::runtime::cloud_relay_authorization::kernel_cloud_owner(config, command) {
        return Err(error(
            "only this kernel's owner can preflight provider accounts",
        ));
    }
    execute_authorized_preflight(runtime_state, config, profiles, command, request).await
}

/// Runs portability preflight and holds the owner's Vault unlock for a caller that has already been
/// authorized (e.g. an approved `machines.acquire` from a Room).
pub(crate) async fn execute_authorized_preflight(
    runtime_state: &crate::runtime::state::KernelRuntimeState,
    config: &DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    command: &KernelCommand,
    request: &PreflightProviderAccountPortabilityRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    if check_preflight_selection(config, profiles, request)? {
        // A locked Vault shows its unlock card in the launching session and the launch goes on
        // when it opens. A caller without a session gets the typed `vault_locked` refusal.
        // The unlock stays open for the export that follows the machine's creation.
        let unlocked = runtime_state
            .ensure_vault_unlocked_for_command_context(
                command,
                None,
                None,
                "provider_account_portability",
            )
            .await?;
        runtime_state.hold_vault_for_login_export(unlocked, command, request.launch_id.as_deref());
    }
    Ok(LocalDaemonResponse::ProviderAccountPortabilityPreflightPassed {})
}

/// The owner's check of the selection; `true` when the export reads the Vault, which must be
/// found unlocked before the launch goes on: a selected Vault login, or a copy of this kernel,
/// whose Vault travels sealed to the new machine.
#[cfg(test)]
fn check_preflight(
    config: &DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    command: &KernelCommand,
    request: &PreflightProviderAccountPortabilityRequest,
) -> Result<bool, DaemonError> {
    if !crate::runtime::cloud_relay_authorization::kernel_cloud_owner(config, command) {
        return Err(error(
            "only this kernel's owner can preflight provider accounts",
        ));
    }
    check_preflight_selection(config, profiles, request)
}

fn check_preflight_selection(
    config: &DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    request: &PreflightProviderAccountPortabilityRequest,
) -> Result<bool, DaemonError> {
    let owner = config
        .cloud_relay
        .as_ref()
        .map(|cloud| cloud.user_id.as_str())
        .unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID);
    let carries_vault_login =
        preflight_selection(config, profiles, owner, &request.provider_accounts)?;
    Ok(
        carries_vault_login
            || request.kernel_context == ManagedContextKernelSelection::SourceKernel,
    )
}

/// Whether every selected login can move. Answers `true` when one of them is a Vault credential,
/// which the caller must find unlocked before the launch goes on.
pub(super) fn preflight_selection(
    config: &DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    runtime_owner: &str,
    selection: &ProviderAccountTransferSelection,
) -> Result<bool, DaemonError> {
    let owner = provider_account_authority_owner_user_id(config, runtime_owner);
    let accounts = match selection {
        ProviderAccountTransferSelection::None => return Ok(false),
        ProviderAccountTransferSelection::Selected { accounts } => accounts.clone(),
        ProviderAccountTransferSelection::All => all_owner_accounts(profiles, &owner)?
            .into_iter()
            .map(|account| ProviderAccountTransferProfile {
                provider: account.provider,
                account_profile: account.account_profile,
            })
            .collect(),
    };
    let all = matches!(selection, ProviderAccountTransferSelection::All);
    let mut carries_vault_login = false;
    for account in &accounts {
        let unavailable = || {
            if all {
                error(format!(
                    "your {} account `{}` cannot be copied as it is. Sign in to it again in Provider Accounts so its login can travel, then start again",
                    account.provider, account.account_profile
                ))
            } else {
                error(format!(
                    "selected {} provider account `{}` has no transferable credentials",
                    account.provider, account.account_profile
                ))
            }
        };
        if profiles
            .login_is_vault_credential(&owner, &account.provider, &account.account_profile)
            .map_err(|_| unavailable())?
        {
            if !vault_can_be_sealed(&config.user_config.credential_vault) {
                return Err(unavailable());
            }
            carries_vault_login = true;
            continue;
        }
        // Claude accounts travel to rented machines only as a Vault setup token,
        // never as a full login file (.credentials.json / macOS Keychain).
        if crate::provider::canonical_provider_family(&account.provider) == Some("claude") {
            return Err(error(format!(
                "selected {} provider account `{}` has no transferable credentials; create a Claude setup token in Provider Accounts first",
                account.provider, account.account_profile
            )));
        }
        profiles
            .export_managed_context_materialization(
                &owner,
                &account.provider,
                &account.account_profile,
            )
            .map_err(|_| unavailable())?;
    }
    Ok(carries_vault_login)
}

/// Row 583: every signed-in login the owner holds on this kernel, in provider then profile order.
/// Used by local Docker slice installs, which must fail clearly when an authenticated owner account
/// is not portable instead of silently omitting it.
pub(crate) fn all_authenticated_owner_accounts(
    profiles: &ProviderAccountProfileRegistry,
    owner: &str,
) -> Result<Vec<crate::managed_context::package::ManagedContextProviderAccount>, DaemonError> {
    let mut accounts = Vec::new();
    for profile in profiles.list(owner, None)? {
        if profile.auth_state != ProviderAccountAuthState::Authenticated {
            continue;
        }
        accounts.push(
            crate::managed_context::package::ManagedContextProviderAccount {
                provider: profile.provider,
                account_profile: profile.profile_id,
            },
        );
    }
    accounts
        .sort_by(|a, b| (&a.provider, &a.account_profile).cmp(&(&b.provider, &b.account_profile)));
    Ok(accounts)
}

/// Row 582 / #457: every signed-in login the owner holds on this kernel that can travel under
/// `All`, in provider then profile order. Native-only Claude logins without a Vault setup token are
/// left out of `All` so renting a machine never copies a full Claude login file or fails the rent.
pub(crate) fn all_owner_accounts(
    profiles: &ProviderAccountProfileRegistry,
    owner: &str,
) -> Result<Vec<crate::managed_context::package::ManagedContextProviderAccount>, DaemonError> {
    let mut accounts = Vec::new();
    for account in all_authenticated_owner_accounts(profiles, owner)? {
        if account.provider == "claude"
            && !profiles.login_is_vault_credential(owner, "claude", &account.account_profile)?
        {
            continue;
        }
        accounts.push(account);
    }
    Ok(accounts)
}

/// Authenticated Claude accounts left out of `All` because they only hold a native login and no
/// Vault setup token.
pub(crate) fn omitted_claude_accounts(
    profiles: &ProviderAccountProfileRegistry,
    owner: &str,
) -> Result<Vec<ProviderAccountProfile>, DaemonError> {
    let mut omitted = Vec::new();
    for profile in profiles.list(owner, Some("claude"))? {
        if profile.auth_state == ProviderAccountAuthState::Authenticated
            && !profiles.login_is_vault_credential(owner, "claude", &profile.profile_id)?
        {
            omitted.push(profile);
        }
    }
    omitted.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));
    Ok(omitted)
}

/// Only a Chariox Vault can be sealed for a new machine's own Vault (local 973).
fn vault_can_be_sealed(vault: &crate::config::UserCredentialVaultConfig) -> bool {
    vault.backend == crate::config::CredentialVaultBackend::CharioxEncrypted
}

/// On a rented machine a Claude sign-in leads to the setup token. On the owner's own computer the
/// Claude subscription stays first; an account that is signed in or holds a token names it, so the
/// client also offers the token there: to renew it, or to make the one a rented machine needs.
pub(crate) fn mark_preferred_login_method(
    owner: &str,
    registry: &ProviderAccountProfileRegistry,
    on_rented_machine: bool,
    profiles: &mut [ProviderAccountProfile],
) {
    for profile in profiles {
        if crate::provider::canonical_provider_family(&profile.provider) != Some("claude") {
            continue;
        }
        profile.preferred_login_method = if on_rented_machine {
            Some(CLAUDE_SETUP_TOKEN_METHOD.into())
        } else if profile.auth_state == ProviderAccountAuthState::Authenticated
            || registry
                .login_is_vault_credential(owner, &profile.provider, &profile.profile_id)
                .unwrap_or(false)
        {
            Some(CLAUDE_SUBSCRIPTION_METHOD.into())
        } else {
            None
        };
    }
}

/// Tells readers which logins a managed machine's context transfer cannot
/// carry, so a client never selects one by default.
pub(crate) fn mark_context_transfer(
    owner: &str,
    registry: &ProviderAccountProfileRegistry,
    vault: &crate::config::UserCredentialVaultConfig,
    profiles: &mut [ProviderAccountProfile],
) -> Result<(), DaemonError> {
    let sealable = vault_can_be_sealed(vault);
    for profile in profiles {
        let source = registry
            .credential_source_profile_id(owner, &profile.provider, &profile.profile_id)
            .unwrap_or_else(|_| profile.profile_id.clone());
        let uses_vault = crate::provider::provider_account_credential_uses_vault(
            owner,
            &profile.provider,
            &source,
        )?;
        if profile.provider == "claude" {
            if !uses_vault || !sealable {
                profile.context_transfer = ProviderAccountContextTransfer::Unavailable;
            }
        } else if !sealable && uses_vault {
            profile.context_transfer = ProviderAccountContextTransfer::Unavailable;
        }
    }
    Ok(())
}

fn error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider account portability preflight",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests;
