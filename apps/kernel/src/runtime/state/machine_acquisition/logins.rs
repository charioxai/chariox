//! Row 1868: which of the owner's logins an order copies to its machine. Every one is named by the
//! caller; the owner's card, the Room and the answer say which, and an order that names none
//! copies none.
use super::*;
use crate::local::MachineLogin;
use crate::managed_bootstrap::MAX_PROVIDER_ACCOUNTS;
use crate::runtime::provider_account_portability::{
    all_owner_accounts, login_owner, omitted_claude_accounts,
};

impl KernelRuntimeState {
    /// The named logins by account id, once each and in one order. A name may be the id, the
    /// account's label or `default`, as everywhere in Chariox; one that stands for no account stays
    /// as it is.
    pub(super) fn logins_by_id(&self, named: Vec<MachineLogin>) -> Vec<MachineLogin> {
        let owner = login_owner(&self.owned.config_projection.snapshot());
        let profiles = self.provider_account_profile_registry();
        let mut logins: Vec<_> = named
            .into_iter()
            .map(
                |login| match profiles.get(&owner, &login.provider, &login.account_profile) {
                    Ok(profile) => MachineLogin {
                        provider: profile.provider,
                        account_profile: profile.profile_id,
                    },
                    Err(_) => login,
                },
            )
            .collect();
        logins.sort();
        logins.dedup();
        logins
    }

    /// The logins an order copies. A name this kernel has no signed-in login for is refused with
    /// the names it has, before the owner is asked and before anything is charged.
    pub(super) fn named_logins(
        &self,
        named: Vec<MachineLogin>,
    ) -> Result<Vec<MachineLogin>, DaemonError> {
        if named.is_empty() {
            return Ok(named);
        }
        let named = self.logins_by_id(named);
        if named.len() > MAX_PROVIDER_ACCOUNTS {
            return Err(acquisition_error(
                "invalid_request",
                &format!(
                    "One order copies at most {MAX_PROVIDER_ACCOUNTS} logins; this one names {}. Nothing was ordered",
                    named.len()
                ),
            ));
        }
        let owner = login_owner(&self.owned.config_projection.snapshot());
        let known: Vec<MachineLogin> =
            all_owner_accounts(self.provider_account_profile_registry(), &owner)?
                .into_iter()
                .map(|account| MachineLogin {
                    provider: account.provider,
                    account_profile: account.account_profile,
                })
                .collect();
        let Some(unknown) = named.iter().find(|login| !known.contains(login)) else {
            return Ok(named);
        };
        // Signed in, but with a normal Claude sign-in: it exists and cannot be copied.
        let stays = omitted_claude_accounts(self.provider_account_profile_registry(), &owner)?;
        if unknown.provider == "claude"
            && stays
                .iter()
                .any(|profile| profile.profile_id == unknown.account_profile)
        {
            return Err(acquisition_error(
                "invalid_request",
                &format!(
                    "The login {} is a normal Claude sign-in, and those are not copied to a machine. Create a Claude setup token for it in Provider Accounts first. Nothing was ordered",
                    login_reference(unknown)
                ),
            ));
        }
        let known = if known.is_empty() {
            "it has none".to_owned()
        } else {
            let names: Vec<_> = known.iter().map(login_reference).collect();
            format!("it has {}", names.join(", "))
        };
        Err(acquisition_error(
            "invalid_request",
            &format!(
                "This kernel has no signed-in login {}: {known}. Nothing was ordered",
                login_reference(unknown)
            ),
        ))
    }

    /// What the owner reads about the logins before they decide, and the Room after an order that
    /// needed no decision.
    pub(super) fn logins_sentence(&self, logins: &[MachineLogin]) -> String {
        if logins.is_empty() {
            return "No login is copied to it.".into();
        }
        let owner = login_owner(&self.owned.config_projection.snapshot());
        let profiles = self.provider_account_profile_registry();
        let names: Vec<_> = logins
            .iter()
            .map(|login| {
                let label = profiles
                    .get(&owner, &login.provider, &login.account_profile)
                    .map(|profile| profile.label)
                    .unwrap_or_else(|_| login.account_profile.clone());
                // A Vault credential is a token made for one purpose; anything else is the whole sign-in.
                let full = login.provider == "claude"
                    && !profiles
                        .login_is_vault_credential(&owner, &login.provider, &login.account_profile)
                        .unwrap_or(false);
                format!(
                    "{} \"{label}\"{}",
                    crate::provider_account_copy::provider_display_name(&login.provider),
                    if full { " (full login)" } else { "" }
                )
            })
            .collect();
        format!("These logins are copied to it: {}.", names.join(", "))
    }
}

pub(super) fn login_reference(login: &MachineLogin) -> String {
    format!("{}/{}", login.provider, login.account_profile)
}
