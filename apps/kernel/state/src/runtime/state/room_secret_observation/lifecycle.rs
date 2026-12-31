//! MP-08/MP-10/MP-11: Vault retirement and autonomous environment lifecycle.
use super::*;

impl KernelRuntimeState {
    // Called only after successful provisioning with absent old container/home,
    // no saved state and no source slice. Metadata-only reset is insufficient.
    pub async fn reset_fresh_slice_observation_environment(
        &self,
        slice: &crate::slice::SliceRecord,
    ) -> Result<(), DaemonError> {
        if let Some(room) = slice
            .environment_session_id
            .as_deref()
            .filter(|room| self.owned.session_store.get_session(room).is_ok())
        {
            self.room_browser_controller_command(
                room,
                Command::ClearSecretObservation {
                    disposition: Disposition::ResetEnvironment,
                },
            )
            .await?;
        }
        Ok(())
    }

    pub async fn revoke_vault_observation_values(&self, key: &str) -> Result<(), DaemonError> {
        self.revoke_kernel_browser_observation_values(key).await?;
        let rooms = self.owned.session_store.list_all_sessions();
        for session in rooms {
            if self
                .owned
                .room_secret_observations
                .uses_vault_key(session.id(), key)?
            {
                self.room_browser_controller_command(
                    session.id(),
                    Command::ClearSecretObservation {
                        disposition: Default::default(),
                    },
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Drop deleted-key provenance in every scope; retain masks while another
    /// Vault key still owns the same bytes.
    pub async fn drop_protected_value(
        &self,
        owner: &str,
        key: &str,
        value: &str,
        retained: bool,
    ) -> Result<(), DaemonError> {
        let protection = &self.owned.kernel_browser_secret_observations;
        let mut scopes = self
            .owned
            .kernel_browser_host
            .profile_keys()
            .map_err(super::super::kernel_browser_runtime::host_error)?;
        let own = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(owner);
        if !scopes.contains(&own) {
            scopes.push(own);
        }
        for scope in scopes {
            let _barrier = self.kernel_browser_exclusive(&scope).await?;
            protection.drop_value(&scope, key, value, retained)?;
        }
        for session in self.owned.session_store.list_all_sessions() {
            self.owned
                .room_secret_observations
                .drop_value(session.id(), key, value, retained)?;
        }
        Ok(())
    }

    pub async fn room_secret_input_service(
        &self,
        room: &str,
        credential: &str,
    ) -> Result<
        (
            crate::secret::RuntimeSecretService,
            tokio::sync::OwnedRwLockReadGuard<()>,
        ),
        DaemonError,
    > {
        self.scoped_secret_input_service(&self.owned.room_secret_observations, room, credential)
            .await
    }

    // MD-5: Room and user-domain input share the Vault lifecycle lock and
    // authoritative metadata reload; only their observation scope differs.
    pub async fn scoped_secret_input_service(
        &self,
        protection: &RoomSecretObservations,
        scope: &str,
        credential: &str,
    ) -> Result<
        (
            crate::secret::RuntimeSecretService,
            tokio::sync::OwnedRwLockReadGuard<()>,
        ),
        DaemonError,
    > {
        let guard = self
            .owned
            .room_secret_observations
            .vault_lifecycle
            .clone()
            .read_owned()
            .await;
        // Metadata and Vault configuration must be authoritative after every
        // unlock, approval and lifecycle wait. Keep this guard through insertion.
        let service = self.home_runtime_secret_service()?;
        protection.register_credential_source(scope, service.credential_vault_key(credential)?)?;
        Ok((service, guard))
    }

    /// Holds off every Vault value and registry write, as a secret fill does.
    pub async fn vault_lifecycle_read_guard(&self) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.owned
            .room_secret_observations
            .vault_lifecycle
            .clone()
            .read_owned()
            .await
    }

    pub async fn vault_observation_mutation_guard(&self) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.owned
            .room_secret_observations
            .vault_lifecycle
            .clone()
            .write_owned()
            .await
    }

    pub async fn upsert_observed_credential_metadata(
        &self,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: crate::config::UserCredentialConfig,
    ) -> Result<(crate::config::UserCredentialConfig, std::path::PathBuf), DaemonError> {
        let _guard = self.vault_observation_mutation_guard().await;
        // The request names the entry it replaces; one that cannot be read goes aside.
        let _aside = registry.set_aside_unreadable(&credential.id)?;
        registry.validate_upsert(&credential)?;
        if let Some(previous) = registry.get(&credential.id)? {
            if previous.source != credential.source {
                if let crate::config::UserCredentialSourceConfig::Vault { key } = previous.source {
                    self.revoke_vault_observation_values(&key).await?;
                }
            }
        }
        registry.upsert(credential)
    }

    pub async fn remove_observed_credential_metadata(
        &self,
        registry: &crate::credential::CharioxCredentialRegistry,
        id: &str,
    ) -> Result<(crate::credential::RemovedCredential, std::path::PathBuf), DaemonError> {
        use crate::credential::RemovedCredential;
        let _guard = self.vault_observation_mutation_guard().await;
        if let Some(aside) = registry.set_aside_unreadable(id)? {
            self.revoke_vault_observation_values(id).await?;
            let (entry, path) = aside.keep();
            return Ok((RemovedCredential::Unreadable(entry), path));
        }
        if let Some(credential) = registry.get(id)? {
            if let crate::config::UserCredentialSourceConfig::Vault { key } = credential.source {
                self.revoke_vault_observation_values(&key).await?;
            }
        }
        let (credential, path) = registry.remove(id)?;
        Ok((RemovedCredential::Readable(Box::new(credential)), path))
    }

    pub async fn upsert_observed_vault_credential(
        &self,
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: crate::config::UserCredentialConfig,
        secret: &str,
        overwrite: bool,
    ) -> Result<crate::secret::VaultCredentialUpsertResult, DaemonError> {
        let _guard = self.vault_observation_mutation_guard().await;
        let _aside = replaced_unreadable(registry, &credential.id, overwrite)?;
        self.upsert_vault_credential_locked(service, registry, credential, secret, overwrite)
            .await
    }

    /// The owner's hand-off save. The owner may replace a Vault value that has no record,
    /// but never an existing credential record: only the same browser-only record is refreshed.
    /// The check and the write share one lifecycle guard.
    pub async fn save_owner_handoff_credential(
        &self,
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        mut credential: crate::config::UserCredentialConfig,
        secret: &str,
        expected_origin: Option<&str>,
    ) -> Result<(), DaemonError> {
        let _guard = self.vault_observation_mutation_guard().await;
        if let Some(previous) = registry.get(&credential.id)? {
            let origin_mismatch = previous
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.use_binding.as_ref())
                .is_some_and(|binding| match &binding.target {
                    crate::config::VaultUseTarget::Site { origin } => {
                        !binding.extra_targets.is_empty()
                            || expected_origin.is_some_and(|expected| expected != origin)
                    }
                    _ => true,
                });
            if previous.source != credential.source
                || previous.allowed_hosts != credential.allowed_hosts
                || previous.allowed_uses != credential.allowed_uses
                || previous.injection != credential.injection
                || origin_mismatch
            {
                return Err(DaemonError::LocalTransport {
                    operation: "credential_vault_upsert",
                    message: format!(
                        "credential `{}` already exists for another use; save under a different name",
                        credential.id
                    ),
                });
            }
            credential.description = previous.description;
            credential.metadata = previous.metadata;
            // Hand-off saves a raw password only: downgrade a copied `SiteLogin` value_kind to
            // `Secret` so `upsert_vault_credential_locked` preserves the existing encrypted username
            // instead of parsing the raw password as a SiteLogin envelope.
            if let Some(binding) = credential
                .metadata
                .as_mut()
                .and_then(|metadata| metadata.use_binding.as_mut())
            {
                if binding.value_kind == crate::config::VaultValueKind::SiteLogin {
                    binding.value_kind = crate::config::VaultValueKind::Secret;
                }
            }
        }
        self.upsert_vault_credential_locked(service, registry, credential, secret, true)
            .await
            .map(|_| ())
    }

    /// The storage step of `upsert_observed_vault_credential`. The caller holds the Vault
    /// lifecycle write guard, so the registry it reads here is the one it writes.
    pub async fn upsert_vault_credential_locked(
        &self,
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: crate::config::UserCredentialConfig,
        secret: &str,
        overwrite: bool,
    ) -> Result<crate::secret::VaultCredentialUpsertResult, DaemonError> {
        self.upsert_vault_credential_locked_for_agent(
            service, registry, credential, secret, overwrite, None,
        )
        .await
    }

    pub async fn upsert_vault_credential_locked_for_agent(
        &self,
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        mut credential: crate::config::UserCredentialConfig,
        secret: &str,
        overwrite: bool,
        recheck: Option<super::super::vault_use::VaultRecheck<'_>>,
    ) -> Result<crate::secret::VaultCredentialUpsertResult, DaemonError> {
        let previous = registry.get(&credential.id)?;
        // Row 2989: if an existing same-site SiteLogin entry receives a password-only overwrite,
        // preserve the encrypted username and keep `VaultValueKind::SiteLogin` before preflight.
        let preserved_login = if overwrite {
            if let Some(prev) = previous.as_ref() {
                let prev_binding = prev.metadata.as_ref().and_then(|m| m.use_binding.as_ref());
                let next_binding = credential
                    .metadata
                    .as_ref()
                    .and_then(|m| m.use_binding.as_ref());
                let same_site_password_only = matches!(
                    (prev_binding, next_binding),
                    (Some(pb), Some(nb))
                        if pb.value_kind == crate::config::VaultValueKind::SiteLogin
                            && nb.value_kind == crate::config::VaultValueKind::Secret
                            && pb.target == nb.target
                            && pb.extra_targets.is_empty()
                            && nb.extra_targets.is_empty()
                            && prev.source == credential.source
                            && prev.injection == crate::config::UserCredentialInjectionConfig::Browser
                            && credential.injection == crate::config::UserCredentialInjectionConfig::Browser
                            && prev.allowed_uses == [crate::config::UserCredentialUse::Browser]
                            && credential.allowed_uses == [crate::config::UserCredentialUse::Browser]
                );
                if same_site_password_only {
                    let crate::config::UserCredentialSourceConfig::Vault { key } =
                        &credential.source
                    else {
                        return Err(DaemonError::LocalTransport {
                            operation: "credential_vault_upsert",
                            message: "runtime-created credentials must use a vault source".into(),
                        });
                    };
                    let prev_raw = service
                        .vault_secret_for_dictation(key)?
                        .ok_or_else(|| DaemonError::LocalTransport {
                            operation: "credential_vault_upsert",
                            message: "This site login entry has no saved value; save username and password together.".into(),
                        })?;
                    let existing_login = crate::config::SiteLogin::parse(prev_raw.as_str())?;
                    let updated_login = existing_login.with_password(secret)?;
                    if let Some(binding) = credential
                        .metadata
                        .as_mut()
                        .and_then(|m| m.use_binding.as_mut())
                    {
                        binding.value_kind = crate::config::VaultValueKind::SiteLogin;
                    }
                    Some(updated_login.canonical())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let incoming_secret = preserved_login
            .as_deref()
            .map(String::as_str)
            .unwrap_or(secret);
        let (credential, secret) =
            crate::secret::normalize_vault_credential_input(credential, incoming_secret)?;
        let secret = secret.as_str();
        registry.validate_upsert(&credential)?;
        // A new handle must not take over a Vault slot that holds a value: storing would
        // replace the value of the handle that uses it, or one that was stored or kept
        // without a record. `overwrite` is the caller's explicit choice to replace the latter.
        if previous.is_none() {
            if let crate::config::UserCredentialSourceConfig::Vault { key } = &credential.source {
                if let Some(holder) = registry.other_handle_using_vault_key(key, &credential.id)? {
                    return Err(DaemonError::LocalTransport {
                        operation: "credential_vault_upsert",
                        message: format!(
                            "Vault key `{key}` already holds the value of credential `{holder}`"
                        ),
                    });
                }
                if !overwrite && service.vault_slot_holds_value(key)? {
                    return Err(DaemonError::LocalTransport {
                        operation: "credential_vault_upsert",
                        message: format!(
                            "Vault key `{key}` already holds a value; pass overwrite=true to replace it"
                        ),
                    });
                }
            }
        }
        // Rejecting an existing handle or an empty value must not revoke unrelated observations.
        if (overwrite || previous.is_none()) && !secret.is_empty() {
            if let crate::config::UserCredentialSourceConfig::Vault { key } = &credential.source {
                self.revoke_vault_observation_values(key).await?;
                if let Some(previous) = previous {
                    if let crate::config::UserCredentialSourceConfig::Vault { key } =
                        previous.source
                    {
                        self.revoke_vault_observation_values(&key).await?;
                    }
                }
            }
        }
        // MP-08 / MP-10 / MP-11: runtime creation stamps its authoritative
        // Room into metadata. A value becomes private (scrub-only) when stored,
        // before any later browser insertion; prior public echoes are retired now.
        let room = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.session_id.clone());
        let resource_metadata = credential.clone();
        let key = match &credential.source {
            crate::config::UserCredentialSourceConfig::Vault { key } => Some(key.clone()),
            _ => None,
        };
        let is_site_login = crate::config::vault_kind::VaultKind::is_site_login(&credential);
        let site_login_parts = if is_site_login {
            Some(crate::config::SiteLogin::parse(secret)?)
        } else {
            None
        };
        self.with_authorized_app_side_effect(|_| {
            if let Some(recheck) = recheck {
                recheck()?;
            }
            let rollback = VaultEntryRollback::capture(service, registry, &credential)?;
            let outcome =
                (|| -> Result<crate::secret::VaultCredentialUpsertResult, DaemonError> {
                    let result = self.with_forwarded_binding_operation(|| {
                        let _history =
                            self.owned.operational_history_store.lock_public_history()?;
                        let result = service.upsert_vault_backed_credential_with_secret(
                            registry, credential, secret, overwrite,
                        )?;
                        if let Some(room) = room {
                            let source = self
                                .owned
                                .room_secret_observations
                                .register_credential_source(&room, key.as_deref());
                            // Protect only the password (never the username) even if persisting its provenance fails.
                            let protection = if let Some(login) = &site_login_parts {
                                let pass = self
                                    .owned
                                    .room_secret_observations
                                    .register_stored_with_locked_public_history(
                                        &room,
                                        login.password(),
                                    );
                                #[cfg(test)]
                                let injected = take_post_password_protection_failure();
                                #[cfg(not(test))]
                                let injected: Result<
                                    (),
                                    DaemonError,
                                > = Ok(());
                                pass.and(injected)
                            } else {
                                self.owned
                                    .room_secret_observations
                                    .register_stored_with_locked_public_history(&room, secret)
                            };
                            source?;
                            protection?;
                        }
                        Ok(result)
                    })?;
                    self.record_vault_resource(&resource_metadata)?;
                    Ok(result)
                })();
            if outcome.is_err() {
                rollback.restore();
            }
            outcome
        })
        .await
    }
}

#[cfg(test)]
static INJECT_POST_PASSWORD_PROTECTION_FAILURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub(crate) fn arm_post_password_protection_failure() {
    INJECT_POST_PASSWORD_PROTECTION_FAILURE.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
fn take_post_password_protection_failure() -> Result<(), DaemonError> {
    if INJECT_POST_PASSWORD_PROTECTION_FAILURE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err(DaemonError::LocalTransport {
            operation: "room_secret_observations",
            message: "injected failure after password protection before username registration"
                .into(),
        });
    }
    Ok(())
}

/// The entry `overwrite` replaces, set aside when it cannot be read. Without `overwrite` it stays
/// and the write is refused, as for every other entry.
pub(crate) fn replaced_unreadable(
    registry: &crate::credential::CharioxCredentialRegistry,
    id: &str,
    overwrite: bool,
) -> Result<Option<crate::credential::SetAsideEntry>, DaemonError> {
    if overwrite {
        registry.set_aside_unreadable(id)
    } else {
        Ok(None)
    }
}

/// Snapshot of what the Vault and credential registry held for an entry before a write, so any
/// post-write failure (observation protection, resource registration, or concurrent card close)
/// restores prior bytes and metadata atomically under the Vault lifecycle lock.
pub(crate) struct VaultEntryRollback {
    service: crate::secret::RuntimeSecretService,
    registry: crate::credential::CharioxCredentialRegistry,
    credential_id: String,
    vault_key: Option<String>,
    previous_entry: Option<crate::config::UserCredentialConfig>,
    previous_value: Option<zeroize::Zeroizing<String>>,
    /// The unreadable entry this write replaces: it goes back once the new one is gone again.
    pub(crate) replaced: Option<crate::credential::SetAsideEntry>,
}

impl VaultEntryRollback {
    pub(crate) fn capture(
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: &crate::config::UserCredentialConfig,
    ) -> Result<Self, DaemonError> {
        let vault_key = match &credential.source {
            crate::config::UserCredentialSourceConfig::Vault { key } => Some(key.clone()),
            _ => None,
        };
        let previous_value = match &vault_key {
            Some(key) => service.vault_secret_for_dictation(key)?,
            None => None,
        };
        Ok(Self {
            service: service.clone(),
            registry: registry.clone(),
            credential_id: credential.id.clone(),
            vault_key,
            previous_entry: registry.get(&credential.id)?,
            previous_value,
            replaced: None,
        })
    }

    pub(crate) fn restore(self) {
        let outcome = (|| -> Result<(), DaemonError> {
            match (&self.vault_key, &self.previous_value) {
                (Some(key), Some(value)) => self.service.set_vault_secret(key, value.as_str())?,
                (Some(key), None) => self.service.delete_vault_secret(key)?,
                (None, _) => {}
            }
            match self.previous_entry {
                Some(entry) => {
                    // Use `rebind` so rolling back a same-site `Secret -> SiteLogin` upgrade
                    // restores the exact previous `value_kind`, metadata, and description.
                    self.registry.rebind(entry)?;
                }
                None => {
                    self.registry.remove(&self.credential_id)?;
                }
            }
            Ok(())
        })();
        if let Err(error) = outcome {
            tracing::error!(%error, "a failed Vault write could not be rolled back cleanly");
        }
    }
}
