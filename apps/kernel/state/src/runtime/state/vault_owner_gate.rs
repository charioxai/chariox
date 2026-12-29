// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Who may change the Vault and the credentials stored in it. One gate for
//! every such request, checked where the request enters the router.
use super::vault_unlock_request::refusal;
use super::*;
use crate::local::{KernelConnectionClass, LocalDaemonRequest};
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
    /// The owner's own client or their Assistant (protective operations that never unlock or
    /// reveal Vault values).
    OwnerOrAssistant,
    /// A person at a client, or an agent of the owner: signing in a provider
    /// account, by starting its official login or saving a token handed over.
    PersonOrOwnerAgent,
    /// The owner's client or an agent working for the owner: an agent's own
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
        LocalDaemonRequest::LockCredentialVault(_) => (
            Who::OwnerOrAssistant,
            "vault_lock_owner_only",
            wording::LOCK,
        ),
        LocalDaemonRequest::SetProviderAccountCredential(_)
        | LocalDaemonRequest::SendProviderLoginVaultEntry(_) => (
            Who::PersonOrOwnerAgent,
            "provider_account_sign_in_owner_only",
            wording::ENROLL,
        ),
        LocalDaemonRequest::SetCredentialSecret(_)
        | LocalDaemonRequest::DeleteCredentialSecret(_)
        | LocalDaemonRequest::RegisterCredential(_)
        | LocalDaemonRequest::UpsertCredential(_)
        | LocalDaemonRequest::RemoveCredential(_) => (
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

fn is_agent(command: &KernelCommand, class: Option<KernelConnectionClass>) -> bool {
    command.caller.metaagent_id.is_some()
        || matches!(
            class,
            Some(KernelConnectionClass::KernelAgent | KernelConnectionClass::ExternalAgent)
        )
}

impl KernelRuntimeState {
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
        let allowed = host
            || match who {
                Who::Owner => self.owner_client_user_id(command).is_ok(),
                Who::OwnerOrAssistant => {
                    self.owner_client_user_id(command).is_ok()
                        || self.assistant_caller(command).is_some()
                }
                Who::PersonOrOwnerAgent => command.is_terminal_caller() || is_agent(command, class),
                Who::OwnerOrAgent => {
                    self.owner_client_user_id(command).is_ok() || is_agent(command, class)
                }
            };
        if allowed {
            Ok(())
        } else {
            Err(refusal(code, message, false))
        }
    }
}
