//! MP-08 / MP-09 / MP-10 / MP-11: owner controls on the canonical Vault registry.
use super::vault_command::{
    append_extra_target_permissions, entry_with_added_use, entry_with_removed_use, service_host,
    site_bearer_use,
};
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
    UserCredentialSourceConfig, UserCredentialUse, VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::local::{OwnerVaultActivity, OwnerVaultRequest, OwnerVaultResult, VaultPassphrase};
use crate::runtime::command::KernelCommand;

fn failure(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "vault_owner",
        message: message.into(),
    }
}

/// The value to store: a payment card canonically, with its summary in the entry;
/// every other kind as typed.
fn owner_value(
    entry: &mut UserCredentialConfig,
    value: &str,
) -> Result<zeroize::Zeroizing<String>, DaemonError> {
    if value.is_empty() || value.len() > 65536 {
        return Err(failure("Enter a value up to 64 KiB."));
    }
    let metadata = entry.metadata.get_or_insert_default();
    match metadata
        .use_binding
        .as_ref()
        .map(|binding| binding.value_kind)
    {
        Some(VaultValueKind::PaymentCard) => {
            let card = crate::config::PaymentCard::parse(value, crate::session::unix_epoch_ms())?;
            metadata.payment_card = Some(card.summary());
            Ok(card.canonical())
        }
        Some(VaultValueKind::SiteLogin) => {
            let login = crate::config::SiteLogin::parse(value)?;
            Ok(login.canonical())
        }
        _ => Ok(zeroize::Zeroizing::new(value.to_owned())),
    }
}

/// The hosts, uses and injection a Kind gives an entry bound to `target`.
fn entry_shape(
    kind: VaultKind,
    target: &VaultUseTarget,
) -> Result<
    (
        Vec<String>,
        Vec<UserCredentialUse>,
        UserCredentialInjectionConfig,
    ),
    DaemonError,
> {
    Ok(match (target, kind) {
        // One card serves every site; each payment asks the owner.
        (VaultUseTarget::AnySite, VaultKind::PaymentCard) => (
            vec![],
            vec![UserCredentialUse::Browser],
            UserCredentialInjectionConfig::Browser,
        ),
        (VaultUseTarget::Site { origin }, VaultKind::Password) => (
            vec![origin.clone()],
            vec![UserCredentialUse::Browser],
            UserCredentialInjectionConfig::Browser,
        ),
        (VaultUseTarget::Site { origin }, VaultKind::ApiKey) => {
            let (host, allowed_use, injection) = site_bearer_use(origin)?;
            (vec![host], vec![allowed_use], injection)
        }
        (
            VaultUseTarget::HttpHeader {
                origin,
                name,
                value,
            },
            VaultKind::ApiKey,
        ) => {
            let url = url::Url::parse(origin).map_err(|_| failure("Enter a valid site origin."))?;
            let host = service_host(&match (url.host_str(), url.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_owned(),
                _ => return Err(failure("Enter a valid site origin.")),
            })?;
            (
                vec![host],
                vec![UserCredentialUse::Http],
                UserCredentialInjectionConfig::Header {
                    name: name.clone(),
                    value: value.clone(),
                },
            )
        }
        (VaultUseTarget::Totp { origin }, VaultKind::TwoFactorCode) => (
            vec![origin.clone()],
            vec![UserCredentialUse::Browser],
            UserCredentialInjectionConfig::Totp(crate::config::TotpConfig::default()),
        ),
        (
            VaultUseTarget::CommandEnvironment { origin, .. }
            | VaultUseTarget::CommandStdin { origin },
            VaultKind::CommandSecret,
        ) => (
            vec![origin.clone()],
            vec![UserCredentialUse::Env],
            UserCredentialInjectionConfig::Env,
        ),
        (VaultUseTarget::Wifi { .. }, VaultKind::Password) => (
            vec![],
            vec![UserCredentialUse::Wifi],
            UserCredentialInjectionConfig::Wifi,
        ),
        (VaultUseTarget::File { .. }, VaultKind::FileSecret) => (
            vec![],
            vec![UserCredentialUse::File],
            UserCredentialInjectionConfig::File,
        ),
        (VaultUseTarget::MachineLogin { .. }, VaultKind::MachineLogin) => (
            vec![],
            vec![UserCredentialUse::Env],
            UserCredentialInjectionConfig::Env,
        ),
        _ => return Err(failure("Choose the matching kind for this use.")),
    })
}

fn owner_kind(label: &str, use_binding: &VaultUseBinding) -> Result<VaultKind, DaemonError> {
    use_binding.validate()?;
    let kind = VaultKind::from_label(label).ok_or_else(|| failure("Choose a secret kind."))?;
    if (kind == VaultKind::PaymentCard) != (use_binding.value_kind == VaultValueKind::PaymentCard) {
        return Err(failure("Choose the matching kind for this use."));
    }
    if use_binding.value_kind == VaultValueKind::SiteLogin
        && (kind != VaultKind::Password
            || !matches!(use_binding.target, VaultUseTarget::Site { .. }))
    {
        return Err(failure("Choose the matching kind for this use."));
    }
    Ok(kind)
}

pub fn owner_credential(
    owner: String,
    name: String,
    kind: &str,
    use_binding: VaultUseBinding,
) -> Result<UserCredentialConfig, DaemonError> {
    if name.trim().is_empty() || name.len() > 200 {
        return Err(failure("Enter a name up to 200 characters."));
    }
    let kind = owner_kind(kind, &use_binding)?;
    let (mut allowed_hosts, mut allowed_uses, injection) = entry_shape(kind, &use_binding.target)?;
    append_extra_target_permissions(
        &mut allowed_hosts,
        &mut allowed_uses,
        &use_binding.extra_targets,
    )?;
    let id = format!("owner-{:032x}", rand::random::<u128>());
    let now = crate::session::unix_epoch_ms();
    Ok(UserCredentialConfig {
        id: id.clone(),
        description: Some(name.trim().into()),
        source: UserCredentialSourceConfig::Vault { key: id.clone() },
        allowed_hosts,
        allowed_uses,
        injection,
        metadata: Some(UserCredentialMetadataConfig {
            use_binding: Some(use_binding),
            created_by_kind: Some(kind.created_by_kind().into()),
            created_by_id: Some(owner),
            vault_key: Some(id),
            created_at_ms: Some(now),
            updated_at_ms: Some(now),
            ..Default::default()
        }),
    })
}

/// The entry with a new Kind and Use, same id and value. Fails with the reason the saved
/// value cannot serve them.
fn rekinded_credential(
    previous: &UserCredentialConfig,
    label: &str,
    use_binding: VaultUseBinding,
) -> Result<UserCredentialConfig, DaemonError> {
    if VaultKind::is_site_login(previous) {
        return Err(failure(
            "A site login keeps its Kind and Use: its saved value holds both username and password for its site. Create a new entry for another Kind or use.",
        ));
    }
    let current = VaultKind::of(previous)
        .filter(|_| VaultKind::made_by_owner(previous))
        .ok_or_else(|| {
            failure("Only entries made in the Vault window can change their Kind and Use.")
        })?;
    let kind = owner_kind(label, &use_binding)?;
    if let Some(refusal) = current.change_refusal(kind) {
        return Err(failure(&refusal));
    }
    let (mut allowed_hosts, mut allowed_uses, injection) = entry_shape(kind, &use_binding.target)?;
    append_extra_target_permissions(
        &mut allowed_hosts,
        &mut allowed_uses,
        &use_binding.extra_targets,
    )?;
    let mut entry = previous.clone();
    entry.allowed_hosts = allowed_hosts;
    entry.allowed_uses = allowed_uses;
    entry.injection = injection;
    let metadata = entry.metadata.get_or_insert_default();
    metadata.use_binding = Some(use_binding);
    metadata.created_by_kind = Some(kind.created_by_kind().into());
    metadata.updated_at_ms = Some(crate::session::unix_epoch_ms());
    Ok(entry)
}

/// "Password, https://a.example" for the Activity row of a change.
const GENERATE_IS_FOR_PASSWORDS: &str =
    "Generate is available for passwords. Paste the service's value for other kinds.";

fn kind_and_use(kind: VaultKind, binding: &VaultUseBinding) -> String {
    format!("{}, {}", kind.label(), binding.summary())
}

impl KernelRuntimeState {
    pub async fn owner_vault(
        &self,
        command: &KernelCommand,
        request: OwnerVaultRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // A CLI run projects the same operation as privileged.run, with the
        // transport-bound provider run. It grants no other Vault operation.
        if let OwnerVaultRequest::RunPrivileged {
            id,
            argv,
            machine,
            timeout_seconds,
        } = &request
        {
            if command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::KernelAgent)
            {
                return self
                    .agent_cli_privileged_run(
                        command,
                        id,
                        argv,
                        machine.as_deref(),
                        *timeout_seconds,
                    )
                    .await;
            }
        }
        // KA, sudo and host forwarding cannot turn an agent into an owner client.
        let owner = self.owner_client_user_id(command)?;
        self.require_unlocked_vault()?;
        // A run takes up to minutes and changes nothing in the Vault: it must
        // not hold the Vault's change guard.
        let request = match request {
            OwnerVaultRequest::RunPrivileged {
                id,
                argv,
                machine,
                timeout_seconds,
            } => {
                let outcome = self
                    .owner_privileged_run(&id, argv, machine, timeout_seconds)
                    .await?;
                return Ok(LocalDaemonResponse::OwnerVault {
                    result: OwnerVaultResult::PrivilegedRun { id, outcome },
                });
            }
            other => other,
        };
        let _guard = self.vault_observation_mutation_guard().await;
        self.require_unlocked_vault()?;
        let service = self.home_runtime_secret_service()?;
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let result = match request {
            OwnerVaultRequest::Create {
                name,
                kind,
                use_binding,
                value,
            } => {
                let mut entry = owner_credential(owner, name, &kind, use_binding)?;
                let value = owner_value(&mut entry, value.expose_secret())?;
                let id = entry.id.clone();
                commit_entry(
                    &service,
                    &registry,
                    None,
                    entry,
                    Some(value.as_str()),
                    "Created by owner",
                    BindingChange::Keep,
                )?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::Generate {
                name,
                kind,
                use_binding,
            } => {
                if kind != "Password" {
                    return Err(failure(GENERATE_IS_FOR_PASSWORDS));
                }
                let entry = owner_credential(owner, name, &kind, use_binding)?;
                let id = entry.id.clone();
                let value =
                    zeroize::Zeroizing::new(super::vault_generate::generate_password(32, true));
                commit_entry(
                    &service,
                    &registry,
                    None,
                    entry,
                    Some(value.as_str()),
                    "Created by owner",
                    BindingChange::Keep,
                )?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::Activity { id } => {
                let entry = registered_entry(&registry, &id)?;
                let mut events = service.vault_activity(&id)?;
                if !events
                    .iter()
                    .any(|event| event.event.starts_with("Created"))
                {
                    if let Some(metadata) = entry.metadata {
                        if let Some(at_ms) = metadata.created_at_ms {
                            events.insert(
                                0,
                                OwnerVaultActivity {
                                    at_ms,
                                    event: format!(
                                        "Created by {}",
                                        metadata.created_by_id.as_deref().unwrap_or("agent")
                                    ),
                                },
                            );
                        }
                    }
                }
                OwnerVaultResult::Activity { id, events }
            }
            OwnerVaultRequest::Reveal { id } => {
                let entry = registered_entry(&registry, &id)?;
                let key = vault_key(&entry)?;
                let value = service
                    .vault_secret_for_dictation(key)?
                    .ok_or_else(|| failure("This entry has no saved value. Replace it first."))?;
                service.record_vault_activity(&id, "Viewed by owner")?;
                if VaultKind::is_site_login(&entry) {
                    let login = crate::config::SiteLogin::parse(value.as_str())?;
                    OwnerVaultResult::Revealed {
                        id,
                        value: VaultPassphrase::new(login.password()),
                        username: Some(VaultPassphrase::new(login.username())),
                    }
                } else {
                    OwnerVaultResult::Revealed {
                        id,
                        value: VaultPassphrase::new(value.as_str()),
                        username: None,
                    }
                }
            }
            OwnerVaultRequest::Replace { id, value } => {
                let previous = registered_entry(&registry, &id)?;
                let mut entry = previous.clone();
                let value = if VaultKind::is_site_login(&previous) {
                    let existing_raw = service
                        .vault_secret_for_dictation(vault_key(&previous)?)?
                        .ok_or_else(|| {
                            failure("This site login entry has no saved username; save username and password together.")
                        })?;
                    let existing_login = crate::config::SiteLogin::parse(existing_raw.as_str())?;
                    existing_login
                        .with_password(value.expose_secret())?
                        .canonical()
                } else {
                    owner_value(&mut entry, value.expose_secret())?
                };
                self.revoke_vault_observation_values(vault_key(&previous)?)
                    .await?;
                entry.metadata.get_or_insert_default().updated_at_ms =
                    Some(crate::session::unix_epoch_ms());
                commit_entry(
                    &service,
                    &registry,
                    Some(previous),
                    entry,
                    Some(value.as_str()),
                    "Replaced by owner",
                    BindingChange::Keep,
                )?;
                self.forget_vault_payment_grants(&id);
                self.refill_linked_environment_secrets(&id)?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::ReplaceUnreadable {
                id,
                name,
                kind,
                use_binding,
                value,
            } => {
                if value.is_none() && kind != "Password" {
                    return Err(failure(GENERATE_IS_FOR_PASSWORDS));
                }
                let mut entry = owner_credential(owner, name, &kind, use_binding)?;
                let _aside = take_place(&registry, &mut entry, &id)?;
                let value = match value {
                    Some(value) => owner_value(&mut entry, value.expose_secret())?,
                    None => {
                        zeroize::Zeroizing::new(super::vault_generate::generate_password(32, true))
                    }
                };
                self.revoke_vault_observation_values(&id).await?;
                commit_entry(
                    &service,
                    &registry,
                    None,
                    entry,
                    Some(value.as_str()),
                    "Replaced by owner",
                    BindingChange::Keep,
                )?;
                self.forget_vault_payment_grants(&id);
                self.refill_linked_environment_secrets(&id)?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::Update {
                id,
                kind,
                use_binding,
            } => {
                let previous = registered_entry(&registry, &id)?;
                let entry = rekinded_credential(&previous, &kind, use_binding)?;
                let value = service
                    .vault_secret_for_dictation(vault_key(&previous)?)?
                    .ok_or_else(|| failure("This entry has no saved value. Replace it first."))?;
                let describe = |entry: &UserCredentialConfig| {
                    let binding = entry.metadata.as_ref().and_then(|m| m.use_binding.as_ref());
                    VaultKind::of(entry)
                        .zip(binding)
                        .map_or_else(String::new, |(kind, binding)| kind_and_use(kind, binding))
                };
                let event = format!(
                    "Kind and Use changed by owner: {} -> {}",
                    describe(&previous),
                    describe(&entry)
                );
                commit_entry(
                    &service,
                    &registry,
                    Some(previous),
                    entry,
                    Some(value.as_str()),
                    &event,
                    BindingChange::Rebind,
                )?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::AddUse { id, target } => {
                let previous = registered_entry(&registry, &id)?;
                let summary = target.summary();
                let (entry, added) = entry_with_added_use(&previous, target)?;
                if added {
                    let value = service
                        .vault_secret_for_dictation(vault_key(&previous)?)?
                        .ok_or_else(|| {
                            failure("This entry has no saved value. Replace it first.")
                        })?;
                    let event = format!("Use added by owner: {summary}");
                    commit_entry(
                        &service,
                        &registry,
                        Some(previous),
                        entry,
                        Some(value.as_str()),
                        &event,
                        BindingChange::Rebind,
                    )?;
                }
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::RemoveUse { id, target } => {
                let previous = registered_entry(&registry, &id)?;
                let summary = target.summary();
                let entry = entry_with_removed_use(&previous, &target)?;
                let value = service
                    .vault_secret_for_dictation(vault_key(&previous)?)?
                    .ok_or_else(|| failure("This entry has no saved value. Replace it first."))?;
                let event = format!("Use removed by owner: {summary}");
                commit_entry(
                    &service,
                    &registry,
                    Some(previous),
                    entry,
                    Some(value.as_str()),
                    &event,
                    BindingChange::Rebind,
                )?;
                OwnerVaultResult::Saved { id }
            }
            OwnerVaultRequest::RunPrivileged { .. } => {
                unreachable!("answered before the change guard")
            }
            OwnerVaultRequest::Delete { id } if registry.unreadable(&id)?.is_some() => {
                let aside = registry.set_aside_unreadable(&id)?;
                self.revoke_vault_observation_values(&id).await?;
                service.record_vault_activity(&id, "Deleted by owner")?;
                if let Some(aside) = aside {
                    aside.keep();
                }
                self.forget_vault_payment_grants(&id);
                self.unlink_deleted_vault_entry(&id);
                OwnerVaultResult::Deleted { id }
            }
            OwnerVaultRequest::Delete { id } => {
                let entry = registered_entry(&registry, &id)?;
                let key = vault_key(&entry)?;
                if registry.other_handle_using_vault_key(key, &id)?.is_some() {
                    return Err(failure(
                        "Another entry uses this value. Remove that entry first.",
                    ));
                }
                self.revoke_vault_observation_values(key).await?;
                commit_entry(
                    &service,
                    &registry,
                    Some(entry.clone()),
                    entry,
                    None,
                    "Deleted by owner",
                    BindingChange::Keep,
                )?;
                self.forget_vault_payment_grants(&id);
                self.unlink_deleted_vault_entry(&id);
                OwnerVaultResult::Deleted { id }
            }
        };
        Ok(LocalDaemonResponse::OwnerVault { result })
    }
}

/// Gives the new entry the id of the unreadable one it replaces, so that what names the entry
/// finds the new one, and sets the old file aside.
fn take_place(
    registry: &crate::credential::CharioxCredentialRegistry,
    entry: &mut UserCredentialConfig,
    id: &str,
) -> Result<crate::credential::SetAsideEntry, DaemonError> {
    if id.starts_with("provider-account-") {
        return Err(failure(
            "This entry is an account's sign-in. Sign in to the account again to replace it.",
        ));
    }
    let aside = registry
        .set_aside_unreadable(id)?
        .ok_or_else(|| failure("This entry can be read by now. Open it to replace its value."))?;
    id.clone_into(&mut entry.id);
    entry.source = UserCredentialSourceConfig::Vault { key: id.into() };
    if let Some(metadata) = &mut entry.metadata {
        metadata.vault_key = Some(id.into());
    }
    Ok(aside)
}

fn registered_entry(
    registry: &crate::credential::CharioxCredentialRegistry,
    id: &str,
) -> Result<UserCredentialConfig, DaemonError> {
    registry
        .get(id)?
        .ok_or_else(|| failure("This entry is no longer in the Vault."))
}
fn vault_key(entry: &UserCredentialConfig) -> Result<&str, DaemonError> {
    match &entry.source {
        UserCredentialSourceConfig::Vault { key } => Ok(key),
        _ => Err(failure("This entry does not store its value in the Vault.")),
    }
}

/// Whether a commit may move the use the entry declared: only the owner's Update does.
#[derive(Clone, Copy)]
pub enum BindingChange {
    Keep,
    Rebind,
}

/// Registry, encrypted value and Activity commit together or restore their previous state.
pub fn commit_entry(
    service: &crate::secret::RuntimeSecretService,
    registry: &crate::credential::CharioxCredentialRegistry,
    previous: Option<UserCredentialConfig>,
    entry: UserCredentialConfig,
    replacement: Option<&str>,
    event: &str,
    binding: BindingChange,
) -> Result<(), DaemonError> {
    let normalized = replacement
        .map(|value| crate::secret::normalize_vault_credential_input(entry.clone(), value))
        .transpose()?;
    let (entry, replacement) = match &normalized {
        Some((entry, value)) => (entry.clone(), Some(value.as_str())),
        None => (entry, replacement),
    };
    let write = |entry: UserCredentialConfig| match binding {
        BindingChange::Keep => registry.upsert(entry),
        BindingChange::Rebind => registry.rebind(entry),
    };
    match binding {
        BindingChange::Keep => registry.validate_upsert(&entry)?,
        BindingChange::Rebind => registry.validate_rebind(&entry)?,
    }
    let key = vault_key(&entry)?;
    let previous_value = service.vault_secret_for_dictation(key)?;
    let commit = (|| {
        match replacement {
            Some(value) => {
                service.set_vault_secret(key, value)?;
                write(entry.clone())?;
            }
            None => {
                service.delete_vault_secret(key)?;
                registry.remove(&entry.id)?;
            }
        }
        service.record_vault_activity(&entry.id, event)
    })();
    if let Err(error) = commit {
        let rollback_value = match previous_value {
            Some(value) => service.set_vault_secret(key, value.as_str()),
            None => service.delete_vault_secret(key),
        };
        let rollback_entry = match previous {
            Some(previous) => write(previous).map(|_| ()),
            None => {
                if registry.get(&entry.id)?.is_some() {
                    registry.remove(&entry.id).map(|_| ())
                } else {
                    Ok(())
                }
            }
        };
        if rollback_value.is_err() || rollback_entry.is_err() {
            return Err(DaemonError::MachineRequest { code: "vault_owner_recovery_required".into(), message: "The Vault change could not be rolled back. Restore the Vault backup before retrying.".into() });
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
