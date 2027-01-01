// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Who may change the Vault and the credentials stored in it. One gate for
//! every such request, checked where the request enters the router.
use super::owner_consent::OwnerConsent;
use super::vault_unlock_request::refusal;
use super::*;
use crate::local::{
    DeviceCommand, DeviceRequest, KernelConnectionClass, LocalDaemonRequest, WifiCommand,
};
use crate::runtime::command::KernelCommand;

mod wording {
    pub const LOCK: &str = "Only the owner of this machine can lock its Vault.";
    pub const ENROLL: &str =
        "Only a person at a Chariox client or an agent of the owner can sign in a provider account.";
    pub const CHANGE: &str =
        "Only the owner of this machine or its agents can change what the Vault stores.";
    pub const MENU: &str = "Only the owner of this machine or its agents can open the Vault menu.";
}

/// What the request changes, and so who may ask.
enum Who {
    /// The owner's own client.
    Owner,
    /// The owner's own client, their Assistant or an outside agent they accepted (protective
    /// operations that never unlock or reveal Vault values).
    OwnerOrStandIn,
    /// A person at a client, or an agent carrying the owner's consent: signing in or managing a
    /// provider or App account, or deleting a project (each handler keeps its own owner/account
    /// scope so a collaborator at their own client can still manage their own accounts).
    PersonOrOwnerAgent,
    /// The owner's client or an agent carrying the owner's consent: an agent's own
    /// secret requests still wait for the owner's unlock when the Vault is
    /// locked.
    OwnerOrAgent,
}

fn who_may(request: &LocalDaemonRequest) -> Option<(Who, &'static str, &'static str)> {
    Some(match request {
        LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::RunPrivileged {
            ..
        }) => (
            Who::OwnerOrAgent,
            "vault_owner_only",
            "A privileged run requires the owner or its live agent.",
        ),
        LocalDaemonRequest::OwnerVault(_) | LocalDaemonRequest::CopyVaultEntryToKernel(_) => (
            Who::Owner,
            "vault_owner_only",
            "Only the owner of this machine can open or copy its Vault values.",
        ),
        LocalDaemonRequest::LockCredentialVault(_) => {
            (Who::OwnerOrStandIn, "vault_lock_owner_only", wording::LOCK)
        }
        LocalDaemonRequest::CopyProviderAccountToKernel(_)
        | LocalDaemonRequest::CopyProviderAccountFromKernel(_) => (
            Who::PersonOrOwnerAgent,
            "provider_account_copy_unauthorized",
            wording::ENROLL,
        ),
        LocalDaemonRequest::SetProviderAccountCredential(_)
        | LocalDaemonRequest::CreateProviderAccountProfile(_)
        | LocalDaemonRequest::LinkProviderAccountProfile(_)
        | LocalDaemonRequest::ImportNativeProviderAccountProfile(_)
        | LocalDaemonRequest::RenameProviderAccountProfile(_)
        | LocalDaemonRequest::SetDefaultProviderAccountProfile(_)
        | LocalDaemonRequest::RemoveProviderAccountProfile(_)
        | LocalDaemonRequest::DeleteProviderAccountProfileData(_)
        | LocalDaemonRequest::ImportSliceProviderAuth(_)
        | LocalDaemonRequest::RemoveSliceProviderAuth(_)
        | LocalDaemonRequest::StartProviderLogin(_)
        | LocalDaemonRequest::SendProviderLoginInput(_)
        | LocalDaemonRequest::StartSliceProviderLogin(_)
        | LocalDaemonRequest::LogoutProvider(_) => (
            Who::PersonOrOwnerAgent,
            "provider_account_sign_in_owner_only",
            wording::ENROLL,
        ),
        LocalDaemonRequest::StartAppOAuth(_)
        | LocalDaemonRequest::GrantAppAccount(_)
        | LocalDaemonRequest::RevokeAppAccount(_)
        | LocalDaemonRequest::DeleteProject(_) => (
            Who::PersonOrOwnerAgent,
            "vault_change_owner_only",
            wording::CHANGE,
        ),
        LocalDaemonRequest::SendProviderLoginVaultEntry(_) => (
            Who::OwnerOrAgent,
            "provider_account_sign_in_owner_only",
            wording::ENROLL,
        ),
        LocalDaemonRequest::SetCredentialSecret(_)
        | LocalDaemonRequest::DeleteCredentialSecret(_)
        | LocalDaemonRequest::RegisterCredential(_)
        | LocalDaemonRequest::UpsertCredential(_)
        | LocalDaemonRequest::RemoveCredential(_)
        | LocalDaemonRequest::ImportProjectEnvironmentEntries(_)
        | LocalDaemonRequest::ImportMcpServers(_)
        | LocalDaemonRequest::Device(DeviceRequest {
            command:
                DeviceCommand::Wifi(WifiCommand::Connect {
                    request_password: true,
                    ..
                }),
        }) => (
            Who::OwnerOrAgent,
            "vault_change_owner_only",
            wording::CHANGE,
        ),
        LocalDaemonRequest::ManageCredentialVault(_) => {
            (Who::OwnerOrAgent, "vault_menu_owner_only", wording::MENU)
        }
        _ => return None,
    })
}

/// Whether `request` changes the Vault, imports credentials, manages sign-ins, or feeds a Vault
/// entry into a login. Protective operations (`LockCredentialVault`) are excluded.
pub fn changes_vault(request: &LocalDaemonRequest) -> bool {
    if matches!(request, LocalDaemonRequest::LockCredentialVault(_)) {
        return false;
    }
    matches!(
        request,
        LocalDaemonRequest::SetProjectEnvironmentSecret(_)
            | LocalDaemonRequest::RequestVaultSecret(_)
    ) || who_may(request).is_some()
}

/// Refusal error for Vault changes when the owner's consent is absent.
pub fn vault_change_refusal(message: String) -> DaemonError {
    refusal("vault_change_owner_only", message, false)
}

impl KernelRuntimeState {
    fn is_owner_assistant_for_lock(&self, command: &KernelCommand) -> bool {
        if self.assistant_caller(command).is_some() {
            return true;
        }
        if command.caller.metaagent_id.is_some()
            || command.caller.connection_class != Some(KernelConnectionClass::KernelAgent)
            || !command
                .caller
                .caller_id
                .starts_with(super::reach::REACH_PREFIX)
        {
            return false;
        }
        let Some(reach) = self.reach_for_id(&command.caller.caller_id) else {
            return false;
        };
        let Ok(agent) = self.owned.agent_store.get_agent(&reach.agent_id) else {
            return false;
        };
        self.is_owner_assistant_agent(&agent)
    }

    /// `Ok` for every request that is not a Vault or credential change.
    pub fn ensure_vault_change_allowed(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if let LocalDaemonRequest::SetProjectEnvironmentSecret(secret) = request {
            return self.project_secret_owner(command, secret).map(|_| ());
        }
        let Some((who, code, message)) = who_may(request) else {
            return Ok(());
        };
        let class = command.caller.connection_class;
        let host = class == Some(KernelConnectionClass::Host);
        let consent = self.owner_consent(command);
        let allowed = match who {
            // Exception #2: Vault reveal and copy stay strictly owner-direct (or Host), never
            // an outside agent or an unclassified internal caller (`connection_class == None`).
            Who::Owner => consent.is_owner_direct() || host,
            // Protective lock: owner's client, Host, an accepted outside agent, or owner's Assistant
            // (even in a guest's turn).
            Who::OwnerOrStandIn => {
                consent.is_owner_direct()
                    || host
                    || consent == OwnerConsent::AcceptedOutsideAgent
                    || self.is_owner_assistant_for_lock(command)
            }
            Who::PersonOrOwnerAgent => {
                (command.is_terminal_caller() && !command.is_from_an_agent())
                    || consent.carries_owners_consent()
            }
            Who::OwnerOrAgent => consent.carries_owners_consent(),
        };
        if allowed {
            Ok(())
        } else {
            let reason = if command.is_from_an_agent() {
                self.require_owners_consent(command)
                    .err()
                    .unwrap_or_else(|| message.to_string())
            } else {
                message.to_string()
            };
            Err(refusal(code, reason, false))
        }
    }
}
