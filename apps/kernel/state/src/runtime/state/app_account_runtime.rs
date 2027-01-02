// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The owner binds one of their Vault entries to a credentialed destination or
//! TCP/TLS endpoints an installation's signed manifest declares. Only the owner
//! can: there is no agent tool for it, and the App sees an account's label,
//! never its secret value.
use super::KernelRuntimeState;
use crate::durable_state::app_accounts::{
    AccountAuthKind, AccountBinding, AccountCommand, AccountEndpoint,
};
use crate::local::{
    AppAccountAuthKind, AppAccountEndpoint, AppAccountSummary, AppCredentialSummary,
    AppRequestErrorCode, LocalDaemonRequest, LocalDaemonResponse,
};
use chariox_app_package::Capabilities;

pub fn account_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn map_auth_kind_in(kind: AppAccountAuthKind) -> AccountAuthKind {
    match kind {
        AppAccountAuthKind::HttpBearer => AccountAuthKind::HttpBearer,
        AppAccountAuthKind::Secret => AccountAuthKind::Secret,
        AppAccountAuthKind::Oauth2 => AccountAuthKind::Oauth2,
    }
}

fn map_auth_kind_out(kind: AccountAuthKind) -> AppAccountAuthKind {
    match kind {
        AccountAuthKind::HttpBearer => AppAccountAuthKind::HttpBearer,
        AccountAuthKind::Secret => AppAccountAuthKind::Secret,
        AccountAuthKind::Oauth2 => AppAccountAuthKind::Oauth2,
    }
}

/// The Vault entry of a provider sign-in is connected as one, never as a plain password or key.
fn only_with_oauth2(made_by_sign_in: bool) -> Result<(), AppRequestErrorCode> {
    if made_by_sign_in {
        return Err(AppRequestErrorCode::InvalidRequest);
    }
    Ok(())
}

fn valid_endpoint(ep: &AppAccountEndpoint, allowed_ports: &[u16]) -> bool {
    let host = ep.host.trim();
    !host.is_empty()
        && host.len() <= 253
        && !host.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        && allowed_ports.contains(&ep.port)
}

fn normalize_site_origin(host: &str) -> Result<String, crate::local::AppViewChannelError> {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.len() > 253
        || normalized
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(super::app_view_runtime::view_error(
            "INVALID_INPUT",
            "Use a valid server hostname.",
        ));
    }
    let origin = if normalized.contains(':') && !normalized.starts_with('[') {
        format!("https://[{normalized}]")
    } else {
        format!("https://{normalized}")
    };
    Ok(origin)
}

fn map_vault_error(error: crate::error::DaemonError) -> crate::local::AppViewChannelError {
    if crate::secret::is_chariox_vault_locked_error(&error)
        || error
            .to_string()
            .to_ascii_lowercase()
            .contains("vault is locked")
    {
        return super::app_view_runtime::view_error(
            "vault_locked",
            "Vault is locked. Unlock Vault, then save the account again.",
        );
    }
    super::app_view_runtime::view_error("ACCOUNT_UNAVAILABLE", &error.to_string())
}

fn valid_calendar_host(raw: &str) -> Result<String, crate::local::AppViewChannelError> {
    let host = raw.trim().to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return Err(super::app_view_runtime::view_error(
            "INVALID_INPUT",
            "Enter a CalDAV server name without a path.",
        ));
    }
    Ok(host)
}

fn usable_mail_vault_entry(entry: &crate::config::UserCredentialConfig) -> bool {
    if crate::credential::made_by_sign_in(entry) {
        return false;
    }
    if let Some(binding) = entry
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.use_binding.as_ref())
    {
        return matches!(
            crate::config::vault_kind::VaultKind::of(entry),
            Some(
                crate::config::vault_kind::VaultKind::Password
                    | crate::config::vault_kind::VaultKind::ApiKey
            )
        ) && binding
            .all_targets()
            .any(|target| matches!(target, crate::config::VaultUseTarget::Site { .. }));
    }
    entry.allowed_uses.is_empty()
        || entry
            .allowed_uses
            .contains(&crate::config::UserCredentialUse::Connector)
}

impl KernelRuntimeState {
    /// Owner-only Mail UI helper: lists non-secret names and hosts of Vault
    /// entries that can serve a manual app-password Mail account.
    pub async fn mail_list_vault_entries(
        &self,
        owner: String,
        installation: String,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        let store = self.owned.durable_state_store.clone();
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let denied = || {
                view_error(
                    "CAPABILITY_DENIED",
                    "Only the built-in Mail app can list manual password entries.",
                )
            };
            if !store
                .app_installation_is_kernel_pinned(&owner, &installation)
                .map_err(|_| denied())?
                || store
                    .get_app_installation(&owner, &installation)
                    .map_err(|_| denied())?
                    .app_id
                    != crate::local::BUILTIN_MAIL_APP_ID
            {
                return Err(denied());
            }
            let registry = crate::credential::CharioxCredentialRegistry::user()
                .map_err(|_| view_error("ACCOUNT_UNAVAILABLE", "Could not read Vault entries."))?;
            let entries: Vec<serde_json::Value> = registry
                .list()
                .map_err(|_| view_error("ACCOUNT_UNAVAILABLE", "Could not read Vault entries."))?
                .into_iter()
                .filter(usable_mail_vault_entry)
                .map(|entry| {
                    let name = entry
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .unwrap_or(&entry.id)
                        .to_owned();
                    serde_json::json!({
                        "id": entry.id,
                        "name": name,
                        "hosts": entry.allowed_hosts,
                    })
                })
                .collect();
            Ok(serde_json::json!({ "entries": entries }))
        })
        .await
        .map_err(|_| view_error("BUSY", "Try again in a moment."))?
    }

    /// Owner-only Mail UI setup: either saves a newly typed app password into
    /// the owner's unlocked Vault and binds it to Mail's IMAP/SMTP endpoints in
    /// one step, or binds an existing Vault entry the owner explicitly chose
    /// (extending its Site uses when it belongs to another site).
    pub async fn mail_save_app_password(
        &self,
        owner: String,
        installation: String,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        use super::owner_vault::{commit_entry, owner_credential, owner_value, BindingChange};
        use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
        use crate::local::VaultPassphrase;

        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Setup {
            account: String,
            #[serde(default)]
            password: Option<VaultPassphrase>,
            #[serde(default)]
            vault_credential_id: Option<String>,
            endpoints: Vec<AppAccountEndpoint>,
            #[serde(default)]
            calendar_host: Option<String>,
            #[serde(default)]
            expected_binding_id: Option<String>,
        }
        let Setup {
            account,
            password,
            vault_credential_id,
            endpoints,
            calendar_host,
            expected_binding_id,
        } = serde_json::from_value(input).map_err(|_| {
            view_error(
                "INVALID_INPUT",
                "Enter an account name, password or Vault entry, and mail servers.",
            )
        })?;
        let account = account.trim().to_owned();
        if !account_name(&account) {
            return Err(view_error(
                "INVALID_INPUT",
                "Use lowercase letters, digits, or hyphens for the Name in Vault (up to 32 characters).",
            ));
        }
        if endpoints.is_empty() || endpoints.len() > 4 {
            return Err(view_error(
                "INVALID_INPUT",
                "Enter incoming (IMAP) and outgoing (SMTP) servers.",
            ));
        }
        let calendar_host = match calendar_host.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(raw) => Some(valid_calendar_host(raw)?),
        };
        let expected_binding_id = expected_binding_id.map(|id| id.trim().to_owned());
        let password = password.filter(|pw| !pw.expose_secret().is_empty());
        let vault_credential_id = vault_credential_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if password.is_some() == vault_credential_id.is_some() {
            return Err(view_error(
                "INVALID_INPUT",
                "Enter an app password or choose a saved Vault entry.",
            ));
        }

        // 1. Validate built-in Mail, signed TCP allowed ports, and label ownership BEFORE
        // creating or modifying any Vault entry.
        let store = self.owned.durable_state_store.clone();
        let check_owner = owner.clone();
        let check_installation = installation.clone();
        let check_account = account.clone();
        let check_endpoints = endpoints.clone();
        let check_expected = expected_binding_id.clone();
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        let (existing_secret_cred_id, existing_calendar_host, existing_row_hosts) =
            tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let denied = || {
                view_error(
                    "CAPABILITY_DENIED",
                    "Only the built-in Mail app can connect a manual app password.",
                )
            };
            if !store
                .app_installation_is_kernel_pinned(&check_owner, &check_installation)
                .map_err(|_| denied())?
                || store
                    .get_app_installation(&check_owner, &check_installation)
                    .map_err(|_| denied())?
                    .app_id
                    != crate::local::BUILTIN_MAIL_APP_ID
            {
                return Err(denied());
            }
            let caps = store
                .active_app_connection_capabilities(&check_owner, &check_installation)
                .map_err(|_| denied())?;
            let tcp = caps.tcp.as_ref().ok_or_else(denied)?;
            if !check_endpoints
                .iter()
                .all(|ep| valid_endpoint(ep, &tcp.allowed_ports))
            {
                return Err(view_error(
                    "INVALID_INPUT",
                    "Use a valid server hostname and supported mail port.",
                ));
            }
            let existing = store
                .app_account(&check_owner, &check_installation, &check_account)
                .map_err(|_| {
                    view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not check existing Mail accounts. Try again.",
                    )
                })?;
            if let Some(expected) = check_expected.as_deref() {
                let conflict = if expected.is_empty() {
                    existing.is_some()
                } else {
                    existing
                        .as_ref()
                        .is_some_and(|row| row.vault_binding_id != expected)
                };
                if conflict {
                    return Err(view_error(
                        "LABEL_IN_USE",
                        &format!(
                            "\"{check_account}\" is already used by another Mail account. Choose another Name in Vault."
                        ),
                    ));
                }
            }
            let existing_secret = existing
                .as_ref()
                .filter(|row| row.auth_kind == AccountAuthKind::Secret);
            let existing_secret_cred_id =
                existing_secret.map(|row| row.vault_credential_id.clone());
            let existing_calendar_host = existing_secret
                .filter(|row| row.credential == "mail-calendar")
                .and_then(|row| {
                    row.tcp_endpoints
                        .iter()
                        .find(|ep| ep.port == 443)
                        .map(|ep| ep.host.trim().trim_end_matches('.').to_ascii_lowercase())
                });
            let existing_row_hosts: std::collections::BTreeSet<String> = existing_secret
                .map(|row| {
                    row.tcp_endpoints
                        .iter()
                        .map(|ep| ep.host.trim().trim_end_matches('.').to_ascii_lowercase())
                        .collect()
                })
                .unwrap_or_default();
            Ok((
                existing_secret_cred_id,
                existing_calendar_host,
                existing_row_hosts,
            ))
        })
        .await
        .map_err(|_| view_error("BUSY", "Try saving the account again."))??;

        let mut distinct_hosts: Vec<String> = Vec::new();
        for ep in &endpoints {
            let host = ep.host.trim().trim_end_matches('.').to_ascii_lowercase();
            if !distinct_hosts.contains(&host) {
                distinct_hosts.push(host);
            }
        }
        let effective_calendar_host_for_password = calendar_host
            .clone()
            .or_else(|| existing_calendar_host.clone());
        if let Some(cal_host) = if password.is_some() {
            effective_calendar_host_for_password.as_deref()
        } else {
            calendar_host.as_deref()
        } {
            let normalized = cal_host.trim_end_matches('.').to_ascii_lowercase();
            if !distinct_hosts.contains(&normalized) {
                distinct_hosts.push(normalized);
            }
        }
        let mut all_endpoints: Vec<(String, u16)> = endpoints
            .iter()
            .map(|ep| (ep.host.trim().to_ascii_lowercase(), ep.port))
            .collect();
        if let Some(cal_host) = calendar_host.as_deref() {
            all_endpoints.push((cal_host.to_owned(), 443));
        }

        // 2. Create or adapt the owner Vault entry (never holding app_control or history locks).
        let mut preserved_calendar_host: Option<String> = None;
        let mut disconnected_calendar_host: Option<String> = None;
        let resolved_credential_id = if let Some(pw) = password {
            self.require_unlocked_vault().map_err(map_vault_error)?;
            let _guard = self.vault_observation_mutation_guard().await;
            self.require_unlocked_vault().map_err(map_vault_error)?;
            let mut origins = Vec::with_capacity(distinct_hosts.len());
            for host in &distinct_hosts {
                origins.push(normalize_site_origin(host)?);
            }
            let target = VaultUseTarget::site(&origins[0]).map_err(map_vault_error)?;
            let mut extra_targets = Vec::new();
            for origin in origins.iter().skip(1) {
                extra_targets.push(VaultUseTarget::site(origin).map_err(map_vault_error)?);
            }
            let use_binding = VaultUseBinding {
                target,
                extra_targets,
                value_kind: VaultValueKind::Secret,
            };
            let service = self
                .home_runtime_secret_service()
                .map_err(map_vault_error)?;
            let registry =
                crate::credential::CharioxCredentialRegistry::user().map_err(map_vault_error)?;
            // Update this account's own Vault password entry in place only when it is not a site
            // login and every host it serves already belongs to this account's existing row (IMAP,
            // SMTP, Calendar); otherwise create a new entry so owner entries shared with websites
            // or site logins are never overwritten or refused.
            let reusable_prev = existing_secret_cred_id
                .as_deref()
                .and_then(|id| registry.get(id).ok().flatten())
                .filter(|prev| {
                    prev.description.as_deref().map(str::trim) == Some(account.as_str())
                        && crate::config::vault_kind::VaultKind::made_by_owner(prev)
                        && !crate::config::vault_kind::VaultKind::is_site_login(prev)
                        && crate::config::vault_kind::VaultKind::of(prev)
                            == Some(crate::config::vault_kind::VaultKind::Password)
                        && usable_mail_vault_entry(prev)
                        && !prev.allowed_hosts.is_empty()
                        && prev.allowed_hosts.iter().all(|allowed| {
                            let trimmed = allowed.trim();
                            let host = trimmed.strip_prefix("https://").unwrap_or(trimmed);
                            !host.is_empty()
                                && !host.contains(['/', ':', '*', '?', '#'])
                                && existing_row_hosts
                                    .contains(&host.trim_end_matches('.').to_ascii_lowercase())
                        })
                });
            let id = if let Some(prev_entry) = reusable_prev {
                let mut updated =
                    super::owner_vault::rekinded_credential(&prev_entry, "Password", use_binding)
                        .map_err(map_vault_error)?;
                let value =
                    owner_value(&mut updated, pw.expose_secret()).map_err(map_vault_error)?;
                let id = updated.id.clone();
                commit_entry(
                    &service,
                    &registry,
                    Some(prev_entry),
                    updated,
                    Some(value.as_str()),
                    "Updated password for Mail account",
                    BindingChange::Rebind,
                )
                .map_err(map_vault_error)?;
                id
            } else {
                let mut entry =
                    owner_credential(owner.clone(), account.clone(), "Password", use_binding)
                        .map_err(map_vault_error)?;
                let value = owner_value(&mut entry, pw.expose_secret()).map_err(map_vault_error)?;
                let id = entry.id.clone();
                commit_entry(
                    &service,
                    &registry,
                    None,
                    entry,
                    Some(value.as_str()),
                    "Saved for Mail account",
                    BindingChange::Keep,
                )
                .map_err(map_vault_error)?;
                id
            };
            if calendar_host.is_none() {
                preserved_calendar_host = existing_calendar_host.clone();
            }
            id
        } else {
            let chosen_ref = vault_credential_id.expect("checked above");
            let service = self
                .home_runtime_secret_service()
                .map_err(map_vault_error)?;
            let registry =
                crate::credential::CharioxCredentialRegistry::user().map_err(map_vault_error)?;
            let previous = match registry.get(&chosen_ref).map_err(map_vault_error)? {
                Some(entry) => entry,
                None => {
                    let all = registry.list().map_err(map_vault_error)?;
                    let matches: Vec<_> = all
                        .into_iter()
                        .filter(|entry| {
                            entry.description.as_deref().map(str::trim) == Some(chosen_ref.as_str())
                        })
                        .collect();
                    match matches.as_slice() {
                        [only] => only.clone(),
                        [] => {
                            return Err(view_error(
                                "ACCOUNT_UNAVAILABLE",
                                &format!("No Vault password named `{chosen_ref}` was found."),
                            ));
                        }
                        _ => {
                            return Err(view_error(
                                "ACCOUNT_UNAVAILABLE",
                                &format!(
                                    "More than one Vault entry is named `{chosen_ref}`. Pick it by ID or rename one in Vault."
                                ),
                            ));
                        }
                    }
                }
            };
            if !usable_mail_vault_entry(&previous) {
                return Err(view_error(
                    "ACCOUNT_UNAVAILABLE",
                    "This Vault entry cannot be used as a Mail app password. Choose a Password or API key entry, or type an app password above.",
                ));
            }
            let id = previous.id.clone();
            // If the entry already has allowed_hosts covering the mail servers, bind it without
            // modifying the Vault entry. Otherwise the owner picked a hostless or different-site
            // entry, so add these exact server hosts to it (binding hostless entries strictly to
            // these hosts from now on).
            if previous.allowed_hosts.is_empty()
                || service
                    .validate_app_tcp_account(&id, &all_endpoints)
                    .is_err()
            {
                self.allow_mail_hosts_on_vault_entry(&id, &distinct_hosts)
                    .await?;
            }
            if calendar_host.is_none() {
                if let Some(prev_cal) = existing_calendar_host.as_deref() {
                    let same_entry = existing_secret_cred_id.as_deref() == Some(id.as_str());
                    if same_entry
                        || service
                            .validate_app_tcp_account(&id, &[(prev_cal.to_owned(), 443)])
                            .is_ok()
                    {
                        preserved_calendar_host = Some(prev_cal.to_owned());
                    } else {
                        disconnected_calendar_host = Some(prev_cal.to_owned());
                    }
                }
            }
            id
        };

        // 3. Persist the Mail app_account_bindings row and fence stale streams.
        let store = self.owned.durable_state_store.clone();
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        let revision = format!("vb-{:016x}", rand::random::<u64>());
        let mut bound_endpoints: Vec<AccountEndpoint> = endpoints
            .into_iter()
            .map(|ep| AccountEndpoint {
                host: ep.host.trim().to_ascii_lowercase(),
                port: ep.port,
                starttls: ep.starttls,
            })
            .collect();
        let credential = if let Some(cal_host) = preserved_calendar_host.as_deref() {
            bound_endpoints.push(AccountEndpoint {
                host: cal_host.to_owned(),
                port: 443,
                starttls: false,
            });
            "mail-calendar"
        } else {
            "mail-account"
        };
        let binding = AccountBinding {
            account: account.clone(),
            credential: credential.into(),
            vault_credential_id: resolved_credential_id.clone(),
            vault_binding_id: revision.clone(),
            allow: chariox_app_package::RouteSafety::Write,
            auth_kind: AccountAuthKind::Secret,
            tcp_endpoints: bound_endpoints,
            bound_at_ms: crate::session::unix_epoch_ms(),
        };
        let bind_owner = owner.clone();
        let bind_installation = installation.clone();
        let bind_account = account.clone();
        let kept_binding_id = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store
                .app_account_command(AccountCommand::BindChecked {
                    owner: bind_owner.clone(),
                    installation: bind_installation.clone(),
                    binding,
                    expected_binding_id,
                })
                .map_err(|code| match code {
                    "LABEL_IN_USE" => view_error(
                        "LABEL_IN_USE",
                        &format!(
                            "\"{bind_account}\" is already used by another Mail account. Choose another Name in Vault."
                        ),
                    ),
                    "LIMIT_EXCEEDED" => view_error(
                        "LIMIT_EXCEEDED",
                        "Too many mail accounts are connected. Remove one before adding another.",
                    ),
                    _ => view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not save the Vault connection for Mail. Try again.",
                    ),
                })?;
            let actual_binding_id = store
                .app_account(&bind_owner, &bind_installation, &bind_account)
                .map_err(|_| {
                    view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not read back the Vault connection for Mail. Try again.",
                    )
                })?
                .map(|row| row.vault_binding_id)
                .filter(|id| !id.is_empty())
                .unwrap_or(revision);
            crate::runtime::app_tcp::fence_account_streams(
                &bind_owner,
                &bind_installation,
                &bind_account,
            );
            Ok(actual_binding_id)
        })
        .await
        .map_err(|_| view_error("BUSY", "Try saving the account again."))??;
        let mut response = serde_json::json!({
            "bindingId": kept_binding_id,
            "vaultCredentialId": resolved_credential_id,
        });
        if let Some(cal_host) = disconnected_calendar_host {
            response["calendarDisconnected"] = serde_json::json!(true);
            response["disconnectedCalendarHost"] = serde_json::json!(cal_host);
        }
        Ok(response)
    }

    async fn allow_mail_hosts_on_vault_entry(
        &self,
        id: &str,
        distinct_hosts: &[String],
    ) -> Result<(), crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        use super::owner_vault::{commit_entry, vault_key, BindingChange};
        use super::vault_command::entry_with_added_use;
        use crate::config::VaultUseTarget;

        self.require_unlocked_vault().map_err(map_vault_error)?;
        let _guard = self.vault_observation_mutation_guard().await;
        self.require_unlocked_vault().map_err(map_vault_error)?;
        let service = self
            .home_runtime_secret_service()
            .map_err(map_vault_error)?;
        let registry =
            crate::credential::CharioxCredentialRegistry::user().map_err(map_vault_error)?;
        let previous =
            super::owner_vault::registered_entry(&registry, id).map_err(map_vault_error)?;
        if previous
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
            .is_some()
        {
            let mut updated = previous.clone();
            let mut changed = false;
            for host in distinct_hosts {
                let origin = normalize_site_origin(host)?;
                let target = VaultUseTarget::site(&origin).map_err(map_vault_error)?;
                let (next, added) =
                    entry_with_added_use(&updated, target).map_err(map_vault_error)?;
                updated = next;
                changed |= added;
            }
            if changed {
                let value = service
                    .vault_secret_for_dictation(vault_key(&previous).map_err(map_vault_error)?)
                    .map_err(map_vault_error)?
                    .ok_or_else(|| {
                        view_error(
                            "ACCOUNT_UNAVAILABLE",
                            "This Vault entry has no saved password.",
                        )
                    })?;
                commit_entry(
                    &service,
                    &registry,
                    Some(previous),
                    updated,
                    Some(value.as_str()),
                    "Added Mail server use by owner",
                    BindingChange::Rebind,
                )
                .map_err(map_vault_error)?;
            }
        } else {
            let mut updated = previous.clone();
            let mut changed = false;
            for host in distinct_hosts {
                if !updated
                    .allowed_hosts
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(host))
                {
                    updated.allowed_hosts.push(host.clone());
                    changed = true;
                }
            }
            if changed {
                registry.upsert(updated).map_err(map_vault_error)?;
            }
        }
        Ok(())
    }

    /// Mail's manual app-password setup binds an existing owner Vault entry to
    /// the IMAP and SMTP endpoints the person (or their confirmed agent action)
    /// just saved, so Mail can read and send immediately with no second prompt.
    pub async fn mail_manual_account(
        &self,
        owner: String,
        installation: String,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Setup {
            account: String,
            #[serde(default)]
            credential: Option<String>,
            endpoints: Vec<AppAccountEndpoint>,
            #[serde(default, rename = "expectedBindingId")]
            expected_binding_id: Option<String>,
        }
        let Setup {
            account,
            credential,
            endpoints,
            expected_binding_id,
        } = serde_json::from_value(input).map_err(|_| {
            view_error(
                "INVALID_INPUT",
                "Enter a Vault name and incoming/outgoing mail servers.",
            )
        })?;
        let expected_binding_id = expected_binding_id.map(|id| id.trim().to_owned());
        let account = account.trim().to_owned();
        if !account_name(&account) {
            return Err(view_error(
                "INVALID_INPUT",
                "Use lowercase letters, digits, or hyphens for the Name in Vault (up to 32 characters).",
            ));
        }
        if endpoints.is_empty() || endpoints.len() > 4 {
            return Err(view_error(
                "INVALID_INPUT",
                "Enter incoming (IMAP) and outgoing (SMTP) servers.",
            ));
        }
        let explicit_credential = credential
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let has_explicit_credential = explicit_credential.is_some();
        let vault_ref = explicit_credential.unwrap_or(account.as_str()).to_owned();
        let store = self.owned.durable_state_store.clone();
        let vault = self
            .home_runtime_secret_service()
            .map_err(|_| view_error("ACCOUNT_UNAVAILABLE", "Unlock Vault and try again."))?;
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        let resolve_owner = owner.clone();
        let resolve_installation = installation.clone();
        let resolve_account = account.clone();
        let resolve_expected = expected_binding_id.clone();
        let resolve_endpoints = endpoints.clone();
        let (
            resolved_id,
            needs_hosts,
            distinct_hosts,
            preserved_calendar_host,
            disconnected_calendar_host,
        ) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let denied = || {
                view_error(
                    "CAPABILITY_DENIED",
                    "Only the built-in Mail app can connect a manual app password.",
                )
            };
            if !store
                .app_installation_is_kernel_pinned(&resolve_owner, &resolve_installation)
                .map_err(|_| denied())?
                || store
                    .get_app_installation(&resolve_owner, &resolve_installation)
                    .map_err(|_| denied())?
                    .app_id
                    != crate::local::BUILTIN_MAIL_APP_ID
            {
                return Err(denied());
            }
            let caps = store
                .active_app_connection_capabilities(&resolve_owner, &resolve_installation)
                .map_err(|_| denied())?;
            let tcp = caps.tcp.as_ref().ok_or_else(denied)?;
            if !resolve_endpoints
                .iter()
                .all(|ep| valid_endpoint(ep, &tcp.allowed_ports))
            {
                return Err(view_error(
                    "INVALID_INPUT",
                    "Use a valid server hostname and supported mail port.",
                ));
            }
            let existing_row = store
                .app_account(&resolve_owner, &resolve_installation, &resolve_account)
                .map_err(|_| {
                    view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not check existing Mail accounts. Try again.",
                    )
                })?;
            if let Some(expected) = resolve_expected.as_deref() {
                let taken = if expected.is_empty() {
                    existing_row.is_some()
                } else {
                    existing_row
                        .as_ref()
                        .is_some_and(|row| row.vault_binding_id != expected)
                };
                if taken {
                    return Err(view_error(
                        "LABEL_IN_USE",
                        &format!(
                            "\"{resolve_account}\" is already used by another Mail account. Choose another Name in Vault."
                        ),
                    ));
                }
            }
            let existing_secret = existing_row
                .as_ref()
                .filter(|row| row.auth_kind == AccountAuthKind::Secret);
            let existing_calendar_host = existing_secret
                .filter(|row| row.credential == "mail-calendar")
                .and_then(|row| {
                    row.tcp_endpoints
                        .iter()
                        .find(|ep| ep.port == 443)
                        .map(|ep| ep.host.trim().trim_end_matches('.').to_ascii_lowercase())
                });
            let all_endpoints: Vec<(String, u16)> = resolve_endpoints
                .iter()
                .map(|ep| (ep.host.trim().to_ascii_lowercase(), ep.port))
                .collect();
            let resolved = match vault.resolve_app_tcp_account(&vault_ref, &all_endpoints) {
                Ok(entry) => entry,
                Err(first_error) => {
                    // Only reuse an existing manual account's bound Vault entry when the caller
                    // did not explicitly name a credential; explicit selections must fail closed.
                    let existing = if has_explicit_credential {
                        None
                    } else {
                        existing_secret.cloned()
                    };
                    match existing.and_then(|grant| {
                        vault
                            .validate_app_tcp_account(&grant.vault_credential_id, &all_endpoints)
                            .ok()
                    }) {
                        Some(entry) => entry,
                        None => {
                            return Err(view_error(
                                "ACCOUNT_UNAVAILABLE",
                                &first_error.to_string(),
                            ));
                        }
                    }
                }
            };
            if only_with_oauth2(crate::credential::made_by_sign_in(resolved)).is_err() {
                return Err(view_error(
                    "ACCOUNT_UNAVAILABLE",
                    "This Vault entry belongs to a provider sign-in; sign in with that provider or save an app password in Vault.",
                ));
            }
            let mut distinct_hosts = Vec::new();
            for (host, _) in &all_endpoints {
                if !distinct_hosts.iter().any(|existing| existing == host) {
                    distinct_hosts.push(host.clone());
                }
            }
            let mut preserved_calendar_host = None;
            let mut disconnected_calendar_host = None;
            if let Some(prev_cal) = existing_calendar_host {
                let same_entry = existing_secret
                    .is_some_and(|row| row.vault_credential_id == resolved.id);
                if same_entry
                    || (!resolved.allowed_hosts.is_empty()
                        && vault
                            .validate_app_tcp_account(&resolved.id, &[(prev_cal.clone(), 443)])
                            .is_ok())
                {
                    preserved_calendar_host = Some(prev_cal);
                } else {
                    disconnected_calendar_host = Some(prev_cal);
                }
            }
            Ok((
                resolved.id.clone(),
                resolved.allowed_hosts.is_empty(),
                distinct_hosts,
                preserved_calendar_host,
                disconnected_calendar_host,
            ))
        })
        .await
        .map_err(|_| view_error("BUSY", "Try saving the account again."))??;

        // If the chosen Vault entry had no allowed hosts yet, add these exact mail server hosts
        // (with Vault unlocked) so the entry is bound only to these hosts from now on.
        if needs_hosts {
            self.allow_mail_hosts_on_vault_entry(&resolved_id, &distinct_hosts)
                .await?;
        }

        let store = self.owned.durable_state_store.clone();
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let revision = format!("vb-{:016x}", rand::random::<u64>());
            let mut bound_endpoints: Vec<AccountEndpoint> = endpoints
                .into_iter()
                .map(|ep| AccountEndpoint {
                    host: ep.host.trim().to_ascii_lowercase(),
                    port: ep.port,
                    starttls: ep.starttls,
                })
                .collect();
            let credential = if let Some(cal_host) = preserved_calendar_host.as_deref() {
                bound_endpoints.push(AccountEndpoint {
                    host: cal_host.to_owned(),
                    port: 443,
                    starttls: false,
                });
                "mail-calendar"
            } else {
                "mail-account"
            };
            let binding = AccountBinding {
                account: account.clone(),
                credential: credential.into(),
                vault_credential_id: resolved_id,
                vault_binding_id: revision.clone(),
                allow: chariox_app_package::RouteSafety::Write,
                auth_kind: AccountAuthKind::Secret,
                tcp_endpoints: bound_endpoints,
                bound_at_ms: crate::session::unix_epoch_ms(),
            };
            store
                .app_account_command(AccountCommand::BindChecked {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    binding,
                    expected_binding_id,
                })
                .map_err(|code| match code {
                    "LABEL_IN_USE" => view_error(
                        "LABEL_IN_USE",
                        &format!(
                            "\"{account}\" is already used by another Mail account. Choose another Name in Vault."
                        ),
                    ),
                    "LIMIT_EXCEEDED" => view_error(
                        "LIMIT_EXCEEDED",
                        "Too many mail accounts are connected. Remove one before adding another.",
                    ),
                    _ => view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not save the Vault connection for Mail. Try again.",
                    ),
                })?;
            let actual_binding_id = store
                .app_account(&owner, &installation, &account)
                .map_err(|_| {
                    view_error(
                        "STORAGE_UNAVAILABLE",
                        "Could not read back the Vault connection for Mail. Try again.",
                    )
                })?
                .map(|row| row.vault_binding_id)
                .filter(|id| !id.is_empty())
                .unwrap_or(revision);
            crate::runtime::app_tcp::fence_account_streams(&owner, &installation, &account);
            let mut response = serde_json::json!({"bindingId": actual_binding_id});
            if let Some(cal_host) = disconnected_calendar_host {
                response["calendarDisconnected"] = serde_json::json!(true);
                response["disconnectedCalendarHost"] = serde_json::json!(cal_host);
            }
            Ok(response)
        })
        .await
        .map_err(|_| view_error("BUSY", "Try saving the account again."))?
    }

    /// Mail's manual setup reuses an existing app password. The owner chooses
    /// the DAV server, and the Vault must already authorize that destination.
    pub async fn mail_calendar_host(
        &self,
        owner: String,
        installation: String,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Setup {
            account: String,
            host: String,
            expected: Option<String>,
        }
        let Setup {
            account,
            host,
            expected,
        } = serde_json::from_value(input)
            .map_err(|_| view_error("INVALID_INPUT", "Choose an account and CalDAV server."))?;
        let host = valid_calendar_host(&host)?;
        let store = self.owned.durable_state_store.clone();
        let vault = self
            .home_runtime_secret_service()
            .map_err(|_| view_error("ACCOUNT_UNAVAILABLE", "Unlock Vault and try again."))?;
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let denied = || {
                view_error(
                    "ACCOUNT_UNAVAILABLE",
                    "Connect the app password in Mail and allow the CalDAV server in Vault.",
                )
            };
            if !store
                .app_installation_is_kernel_pinned(&owner, &installation)
                .map_err(|_| denied())?
                || store
                    .get_app_installation(&owner, &installation)
                    .map_err(|_| denied())?
                    .app_id
                    != crate::local::BUILTIN_MAIL_APP_ID
            {
                return Err(denied());
            }
            let grant = store
                .app_account(&owner, &installation, &account)
                .map_err(|_| denied())?
                .ok_or_else(denied)?;
            if grant.auth_kind != AccountAuthKind::Secret
                || expected.is_some_and(|id| id != grant.vault_binding_id)
            {
                return Err(denied());
            }
            let allowed = vault
                .validate_app_tcp_account(&grant.vault_credential_id, &[(host.clone(), 443)])
                .map_err(|_| denied())?;
            if allowed.allowed_hosts.is_empty() {
                return Err(denied());
            }
            let revision = format!("vb-{:016x}", rand::random::<u64>());
            store
                .app_account_command(AccountCommand::Calendar {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    account: account.clone(),
                    expected: grant.vault_binding_id,
                    host: Some(host),
                    revision: revision.clone(),
                })
                .map_err(|_| denied())?;
            crate::runtime::app_tcp::fence_account_streams(&owner, &installation, &account);
            Ok(serde_json::json!({"bindingId":revision}))
        })
        .await
        .map_err(|_| view_error("BUSY", "Try connecting Calendar again."))?
    }

    pub async fn app_account_request(
        &self,
        owner: String,
        installation: String,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let capabilities = self.app_account_capabilities(&owner, &installation).await;
        let destinations = capabilities.as_ref().map(|caps| {
            caps.network
                .iter()
                .filter(|destination| destination.credential.is_some())
                .cloned()
                .collect::<Vec<_>>()
        });
        let command = match request {
            LocalDaemonRequest::GrantAppAccount(request) => {
                if !account_name(&request.account) {
                    return Err(AppRequestErrorCode::InvalidRequest);
                }
                let auth_kind = request
                    .auth_kind
                    .map(map_auth_kind_in)
                    .unwrap_or(AccountAuthKind::HttpBearer);
                let binding = match auth_kind {
                    AccountAuthKind::HttpBearer => {
                        let destination = destinations
                            .as_ref()
                            .map_err(|err| (*err).clone())?
                            .iter()
                            .find(|destination| {
                                destination.credential.as_deref()
                                    == Some(request.credential.as_str())
                            })
                            .ok_or(AppRequestErrorCode::InvalidRequest)?;
                        self.home_runtime_secret_service()
                            .and_then(|service| {
                                service
                                    .validate_app_account(
                                        &request.vault_credential_id,
                                        &destination.origin,
                                    )
                                    .map(crate::credential::made_by_sign_in)
                            })
                            .map_err(|_| AppRequestErrorCode::InvalidRequest)
                            .and_then(only_with_oauth2)?;
                        AccountBinding::http(
                            request.account.clone(),
                            request.credential,
                            request.vault_credential_id,
                            request.allow,
                            crate::session::unix_epoch_ms(),
                        )
                    }
                    AccountAuthKind::Secret | AccountAuthKind::Oauth2 => {
                        let caps = capabilities.as_ref().map_err(Clone::clone)?;
                        let tcp = caps
                            .tcp
                            .as_ref()
                            .ok_or(AppRequestErrorCode::InvalidRequest)?;
                        if request.tcp_endpoints.is_empty()
                            || !request
                                .tcp_endpoints
                                .iter()
                                .all(|ep| valid_endpoint(ep, &tcp.allowed_ports))
                        {
                            return Err(AppRequestErrorCode::InvalidRequest);
                        }
                        // A provider sign-in goes only where the signed package says.
                        if auth_kind == AccountAuthKind::Oauth2
                            && !caps.sign_in.iter().any(|sign_in| {
                                sign_in.credential == request.credential
                                    && request.tcp_endpoints.iter().all(|asked| {
                                        sign_in.endpoints.iter().any(|offered| {
                                            offered.host.eq_ignore_ascii_case(asked.host.trim())
                                                && offered.port == asked.port
                                                && offered.starttls == asked.starttls
                                        })
                                    })
                            })
                        {
                            return Err(AppRequestErrorCode::InvalidRequest);
                        }
                        let all_endpoints: Vec<(String, u16)> = request
                            .tcp_endpoints
                            .iter()
                            .map(|ep| (ep.host.trim().to_ascii_lowercase(), ep.port))
                            .collect();
                        self.home_runtime_secret_service()
                            .and_then(|service| {
                                service
                                    .validate_app_tcp_account(
                                        &request.vault_credential_id,
                                        &all_endpoints,
                                    )
                                    .map(crate::credential::made_by_sign_in)
                            })
                            .map_err(|_| AppRequestErrorCode::InvalidRequest)
                            .and_then(|sign_in| match auth_kind {
                                AccountAuthKind::Oauth2 => Ok(()),
                                _ => only_with_oauth2(sign_in),
                            })?;
                        AccountBinding {
                            account: request.account.clone(),
                            credential: request.credential,
                            vault_credential_id: request.vault_credential_id,
                            vault_binding_id: format!("vb-{:016x}", rand::random::<u64>()),
                            allow: request.allow,
                            auth_kind,
                            tcp_endpoints: request
                                .tcp_endpoints
                                .into_iter()
                                .map(|ep| AccountEndpoint {
                                    host: ep.host.trim().to_ascii_lowercase(),
                                    port: ep.port,
                                    starttls: ep.starttls,
                                })
                                .collect(),
                            bound_at_ms: crate::session::unix_epoch_ms(),
                        }
                    }
                };
                Some(AccountCommand::Bind {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    binding,
                })
            }
            LocalDaemonRequest::RevokeAppAccount(request) => Some(AccountCommand::Revoke {
                owner: owner.clone(),
                installation: installation.clone(),
                account: request.account,
            }),
            LocalDaemonRequest::ListAppAccounts(_) => None,
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        let fence_target = match &command {
            Some(AccountCommand::Calendar {
                owner,
                installation,
                account,
                ..
            })
            | Some(AccountCommand::Revoke {
                owner,
                installation,
                account,
            })
            | Some(AccountCommand::RevokeChecked {
                owner,
                installation,
                account,
                ..
            }) => Some((owner.clone(), installation.clone(), account.clone())),
            Some(AccountCommand::Bind {
                owner,
                installation,
                binding,
            })
            | Some(AccountCommand::BindChecked {
                owner,
                installation,
                binding,
                ..
            }) => Some((owner.clone(), installation.clone(), binding.account.clone())),
            None => None,
        };
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let (list_owner, list_installation) = (owner.clone(), installation.clone());
        let accounts = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(command) = command {
                store.app_account_command(command)?;
            }
            store.app_accounts(&list_owner, &list_installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        if let Some((fence_owner, fence_installation, fence_account)) = fence_target {
            crate::runtime::app_tcp::fence_account_streams(
                &fence_owner,
                &fence_installation,
                &fence_account,
            );
        }
        Ok(LocalDaemonResponse::AppAccounts {
            installation_id: installation,
            credentials: destinations
                .unwrap_or_default()
                .iter()
                .filter_map(|destination| {
                    Some(AppCredentialSummary {
                        credential: destination.credential.clone()?,
                        origin: destination.origin.clone(),
                        routes: destination.routes.len() as u32,
                        safety: destination.routes.iter().map(|route| route.safety).max()?,
                    })
                })
                .collect(),
            accounts: accounts
                .into_iter()
                .map(|binding| AppAccountSummary {
                    account: binding.account,
                    credential: binding.credential,
                    vault_credential_id: binding.vault_credential_id,
                    allow: binding.allow,
                    bound_at_ms: binding.bound_at_ms,
                    vault_binding_id: (!binding.vault_binding_id.is_empty())
                        .then_some(binding.vault_binding_id),
                    auth_kind: (binding.auth_kind != AccountAuthKind::HttpBearer)
                        .then_some(map_auth_kind_out(binding.auth_kind)),
                    tcp_endpoints: binding
                        .tcp_endpoints
                        .into_iter()
                        .map(|ep| AppAccountEndpoint {
                            host: ep.host,
                            port: ep.port,
                            starttls: ep.starttls,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    pub async fn app_account_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Capabilities, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.active_app_connection_capabilities(&owner, &installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(AppRequestErrorCode::from)
    }
}
