use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;

impl KernelRuntimeState {
    pub fn ensure_agent_can_manage_user_vault(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Err(DaemonError::LocalTransport {
                operation: "agent_vault_management_policy",
                message: "credential creation requires an agent-scoped provider run".to_string(),
            });
        };
        let session = self
            .owned
            .session_store
            .get_session(provider_run.session_id())?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.owner_user_id() == session.owner_user_id()
            && self.provider_account_authority_owner_user_id(session.owner_user_id())
                == crate::session::DEFAULT_LOCAL_USER_ID
        {
            return Ok(());
        }
        Err(crate::runtime::kernel_access::error(
            "only the owner's agents may create entries in this Vault",
        ))
    }

    pub fn ensure_agent_can_manage_user_vault_for_agent(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if agent.owner_user_id() == session.owner_user_id()
            && self.provider_account_authority_owner_user_id(session.owner_user_id())
                == crate::session::DEFAULT_LOCAL_USER_ID
        {
            return Ok(());
        }
        Err(crate::runtime::kernel_access::error(
            "only the owner's agents may create entries in this Vault",
        ))
    }
}

fn slugify_credential_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches(|c| c == '-' || c == '_').to_string()
}

/// Row 2989: agents naturally pick ids like `"maren-lind.example"` containing dots or punctuation.
/// Normalize any non-registry characters into a fitting Vault registry id before opening the card so
/// Save never fails on `CharioxCredentialRegistry::path_for`.
fn normalize_runtime_credential_id(
    raw: &str,
    target: &crate::config::VaultUseTarget,
) -> Result<String, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DaemonError::InvalidConfig {
            field: "credential id",
            message: "value must not be empty",
        });
    }
    if crate::mcp::validate_registry_name(trimmed, "credential id").is_ok() {
        return Ok(trimmed.to_string());
    }
    let normalized = slugify_credential_id(trimmed);
    if !normalized.is_empty() {
        return Ok(normalized);
    }
    let target_hint = match target {
        crate::config::VaultUseTarget::Site { origin }
        | crate::config::VaultUseTarget::HttpHeader { origin, .. }
        | crate::config::VaultUseTarget::CommandEnvironment { origin, .. }
        | crate::config::VaultUseTarget::CommandStdin { origin }
        | crate::config::VaultUseTarget::Totp { origin }
        | crate::config::VaultUseTarget::WebAuthn { origin, .. } => origin.as_str(),
        crate::config::VaultUseTarget::File { path } => path.as_str(),
        crate::config::VaultUseTarget::Wifi { ssid } => ssid.as_str(),
        crate::config::VaultUseTarget::AnySite
        | crate::config::VaultUseTarget::MachineLogin { .. } => "",
    };
    let from_target = slugify_credential_id(target_hint);
    if !from_target.is_empty() {
        Ok(from_target)
    } else {
        Ok("credential".to_string())
    }
}

fn same_entry_site_and_use(
    existing: &crate::config::UserCredentialConfig,
    next: &crate::config::UserCredentialConfig,
) -> bool {
    if crate::credential::made_by_sign_in(existing) {
        return false;
    }
    let mut existing_hosts = existing.allowed_hosts.clone();
    existing_hosts.sort();
    let mut next_hosts = next.allowed_hosts.clone();
    next_hosts.sort();
    if existing_hosts != next_hosts
        || existing.allowed_uses != next.allowed_uses
        || existing.injection != next.injection
    {
        return false;
    }
    let (Some(prev), Some(next_b)) = (
        existing
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref()),
        next.metadata.as_ref().and_then(|m| m.use_binding.as_ref()),
    ) else {
        return false;
    };
    if prev.target != next_b.target || prev.extra_targets != next_b.extra_targets {
        return false;
    }
    if prev.value_kind == next_b.value_kind {
        return true;
    }
    matches!(prev.target, crate::config::VaultUseTarget::Site { .. })
        && prev.extra_targets.is_empty()
        && matches!(
            (prev.value_kind, next_b.value_kind),
            (
                crate::config::VaultValueKind::Secret,
                crate::config::VaultValueKind::SiteLogin
            ) | (
                crate::config::VaultValueKind::SiteLogin,
                crate::config::VaultValueKind::Secret
            )
        )
}

/// Row 2989: when normalizing a non-registry agent id (e.g. `"a.b"` -> `"a-b"` or non-Latin ->
/// site name / `"credential"`), avoid silently overwriting an existing entry for another site/use
/// by choosing a free `"{base}-2"`, `"{base}-3"`, ... id. Updating an existing entry for the exact
/// same site and use reuses its id in place. Records `metadata.requested_id` whenever the stored id
/// differs from the requested spelling so lookups by the old spelling still find this exact entry.
pub fn resolve_runtime_credential_id_collisions(
    raw_id: &str,
    explicit_source: bool,
    credential: &mut crate::config::UserCredentialConfig,
    existing_entries: &[crate::config::UserCredentialConfig],
) {
    let raw_trimmed = raw_id.trim();
    if raw_trimmed == credential.id {
        return;
    }
    let vault_key_held_by_other = |key: &str, excluding_id: &str| {
        existing_entries.iter().any(|entry| {
            entry.id != excluding_id
                && matches!(
                    &entry.source,
                    crate::config::UserCredentialSourceConfig::Vault { key: used }
                        if used.trim() == key.trim()
                )
        })
    };
    let chosen = if let Some(prior) = existing_entries.iter().find(|entry| {
        (entry.id == raw_trimmed
            || entry
                .metadata
                .as_ref()
                .and_then(|m| m.requested_id.as_deref())
                == Some(raw_trimmed))
            && same_entry_site_and_use(entry, credential)
            && (explicit_source || !vault_key_held_by_other(&entry.id, &entry.id))
    }) {
        prior.id.clone()
    } else {
        let base_id = credential.id.as_str();
        let existing_by_id = existing_entries.iter().find(|entry| entry.id == base_id);
        let can_use_base = match existing_by_id {
            None => explicit_source || !vault_key_held_by_other(base_id, base_id),
            Some(existing) => {
                same_entry_site_and_use(existing, credential)
                    && (explicit_source || !vault_key_held_by_other(base_id, base_id))
            }
        };
        if can_use_base {
            base_id.to_string()
        } else {
            let mut suffix = 2u32;
            loop {
                let candidate = format!("{base_id}-{suffix}");
                let id_taken = existing_entries.iter().any(|entry| entry.id == candidate);
                let key_taken = !explicit_source && vault_key_held_by_other(&candidate, &candidate);
                if !id_taken && !key_taken {
                    break candidate;
                }
                suffix = suffix.saturating_add(1);
            }
        }
    };
    credential.id = chosen.clone();
    let metadata = credential.metadata.get_or_insert_default();
    if !explicit_source {
        credential.source = crate::config::UserCredentialSourceConfig::Vault {
            key: chosen.clone(),
        };
        metadata.vault_key = Some(chosen);
    }
    metadata.requested_id = if credential.id != raw_trimmed {
        Some(raw_trimmed.to_string())
    } else {
        None
    };
}

pub fn credential_from_runtime_input(
    input: crate::transport::runtime_tools::RuntimeCredentialConfigInput,
) -> Result<crate::config::UserCredentialConfig, DaemonError> {
    let id = normalize_runtime_credential_id(&input.id, &input.use_binding.target)?;
    let source = input
        .source
        .unwrap_or_else(|| crate::config::UserCredentialSourceConfig::Vault { key: id.clone() });
    if !matches!(
        source,
        crate::config::UserCredentialSourceConfig::Vault { .. }
    ) {
        return Err(DaemonError::LocalTransport {
            operation: "runtime_tool_credential_input",
            message: "runtime-created credentials must use a vault source".to_string(),
        });
    }
    if matches!(
        input.use_binding.target,
        crate::config::VaultUseTarget::MachineLogin { .. }
    ) {
        return Err(DaemonError::LocalTransport {
            operation: "runtime_tool_credential_input",
            message: "Machine login entries are created only by the owner in the Vault".to_string(),
        });
    }
    let credential = crate::config::UserCredentialConfig {
        id,
        description: input.description,
        source,
        allowed_hosts: input.allowed_hosts,
        allowed_uses: input.allowed_uses,
        injection: input.injection,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            use_binding: Some(input.use_binding),
            ..Default::default()
        }),
    };
    crate::credential::validate_credential_registration(&credential)?;
    Ok(credential)
}

/// Row 2989: prepares the Vault credential metadata and card input definition for
/// `chariox.request_credential_secret`. When `prompt.username` is requested, enforces a single-site
/// browser-only binding, upgrades `value_kind` to `SiteLogin`, derives `site_origin` strictly from
/// the kernel `use_binding` (never agent title/message), and avoids minimum-length barriers.
pub fn prepare_secret_card_credential_and_choice(
    mut credential: crate::config::UserCredentialConfig,
    prompt: &crate::transport::runtime_tools::RequestCredentialSecretPromptArgs,
) -> Result<
    (
        crate::config::UserCredentialConfig,
        crate::session::RuntimeInteractionCustomChoice,
    ),
    DaemonError,
> {
    if let Some(username_args) = &prompt.username {
        let site_origin = {
            let binding = credential
                .metadata
                .as_mut()
                .and_then(|metadata| metadata.use_binding.as_mut())
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message:
                        "A sign-in card with username and password requires a site browser entry."
                            .into(),
                })?;
            let origin = match &binding.target {
                crate::config::VaultUseTarget::Site { origin }
                    if binding.extra_targets.is_empty()
                        && binding.value_kind != crate::config::VaultValueKind::PaymentCard
                        && credential.injection
                            == crate::config::UserCredentialInjectionConfig::Browser
                        && credential.allowed_uses
                            == [crate::config::UserCredentialUse::Browser] =>
                {
                    origin.clone()
                }
                _ => {
                    return Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "A sign-in card with username and password is only for a site browser entry.".into(),
                    });
                }
            };
            binding.value_kind = crate::config::VaultValueKind::SiteLogin;
            origin
        };
        crate::credential::validate_credential_registration(&credential)?;

        let label = match username_args.label.as_deref().map(str::trim) {
            Some(text) if !text.is_empty() => {
                if text.chars().count() > 80 || text.chars().any(char::is_control) {
                    return Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "username label must be at most 80 characters with no control characters".into(),
                    });
                }
                text.to_owned()
            }
            _ => crate::session::runtime_card_copy("credential_secret", "username_label")
                .unwrap_or("Username")
                .to_owned(),
        };
        let placeholder = match username_args.placeholder.as_deref().map(str::trim) {
            Some(text) if !text.is_empty() => {
                if text.chars().count() > 120 || text.chars().any(char::is_control) {
                    return Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "username placeholder must be at most 120 characters with no control characters".into(),
                    });
                }
                Some(text.to_owned())
            }
            _ => None,
        };
        let value = match username_args.value.as_deref().map(str::trim) {
            Some(text) if !text.is_empty() => {
                if text.chars().count() > crate::config::MAX_SITE_LOGIN_USERNAME_CHARS
                    || text.chars().any(char::is_control)
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "runtime_tool_request_credential_secret",
                        message: "prefilled username must be at most 512 characters with no control characters".into(),
                    });
                }
                Some(text.to_owned())
            }
            _ => None,
        };
        let choice = crate::session::RuntimeInteractionCustomChoice::secret(
            "secret",
            crate::session::runtime_card_copy("credential_secret", "password_label")
                .unwrap_or("Password"),
            prompt.placeholder.clone(),
            // No minimum-length barrier on existing account passwords: only empty is refused.
            Some(1),
            prompt.max_length,
        )
        .with_username(crate::session::RuntimeInteractionUsernameField {
            label,
            placeholder,
            value,
            site_origin: Some(site_origin),
            action: username_args.action,
        });
        return Ok((credential, choice));
    }

    if crate::config::vault_kind::VaultKind::is_site_login(&credential) {
        return Err(DaemonError::LocalTransport {
            operation: "runtime_tool_request_credential_secret",
            message: "A site_login entry requires prompt.username on the sign-in card.".into(),
        });
    }
    let choice = crate::session::RuntimeInteractionCustomChoice::secret(
        "secret",
        "Secret",
        prompt.placeholder.clone(),
        prompt.min_length,
        prompt.max_length,
    );
    Ok((credential, choice))
}

pub fn stamp_runtime_credential_metadata(
    credential: crate::config::UserCredentialConfig,
    provider_run: &crate::provider::RuntimeProviderRun,
) -> crate::config::UserCredentialConfig {
    stamp_runtime_credential_metadata_for_agent(
        credential,
        provider_run.agent_instance_id(),
        provider_run.session_id(),
        provider_run.provider(),
        Some(provider_run.id()),
    )
}

pub fn stamp_runtime_credential_metadata_for_agent(
    mut credential: crate::config::UserCredentialConfig,
    agent_id: Option<&str>,
    session_id: &str,
    provider: &str,
    provider_run_id: Option<&str>,
) -> crate::config::UserCredentialConfig {
    let now_ms = crate::session::unix_epoch_ms();
    let vault_key = match &credential.source {
        crate::config::UserCredentialSourceConfig::Vault { key } => Some(key.clone()),
        crate::config::UserCredentialSourceConfig::Env { .. }
        | crate::config::UserCredentialSourceConfig::File { .. } => None,
    };
    credential.metadata = Some(crate::config::UserCredentialMetadataConfig {
        payment_card: None,
        use_binding: credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.clone()),
        created_by_kind: Some("agent".to_string()),
        created_by_id: agent_id.map(ToOwned::to_owned),
        session_id: Some(session_id.to_string()),
        provider: Some(provider.to_string()),
        provider_run_id: provider_run_id.map(ToOwned::to_owned),
        vault_key,
        created_at_ms: Some(now_ms),
        updated_at_ms: Some(now_ms),
        copied_from: None,
        requested_id: credential
            .metadata
            .as_ref()
            .and_then(|m| m.requested_id.clone()),
    });
    credential
}

pub fn secret_card_base(session_id: &str, agent_id: &str, vault_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(
        serde_json::to_vec(&(session_id, agent_id, vault_key)).expect("identities serialize"),
    );
    digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl KernelRuntimeState {
    /// Returns an already-open secret capture card for this agent targeting the same entry or Vault
    /// key so retries or alias changes never raise a second open card for one secret need.
    pub fn open_secret_card_for_need(
        &self,
        session_id: &str,
        agent_id: &str,
        entry_id: &str,
        vault_key: &str,
    ) -> Option<String> {
        let base_prefix = format!(
            "credential-secret-{}-",
            secret_card_base(session_id, agent_id, vault_key)
        );
        let session = self.owned.session_store.get_session(session_id).ok()?;
        session
            .active_interactions()
            .iter()
            .find(|card| {
                if !card.id().starts_with("credential-secret-") {
                    return false;
                }
                let card_agent = card.agent_id().or(card.related_agent_id());
                if card_agent != Some(agent_id) {
                    return false;
                }
                if card.id().starts_with(&base_prefix) {
                    return true;
                }
                card.secret_request().is_some_and(|req| {
                    req.credential.id == entry_id
                        || matches!(
                            &req.credential.source,
                            crate::config::UserCredentialSourceConfig::Vault { key }
                                if key == vault_key
                        )
                })
            })
            .map(|card| card.id().to_owned())
    }

    /// Row 539: one card per secret. The card for one Vault secret asked by one agent has one id; a
    /// repeat ask (same entry id or same Vault key) while that card is open returns the same ids
    /// (`deduplicated`), and only a settled ask makes the next ask a new card.
    pub async fn raise_secret_card(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        session_id: &str,
        agent_id: &str,
        entry_id: &str,
        vault_key: &str,
        build_interaction: impl FnOnce(String) -> crate::session::RuntimeInteraction,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if let Some(existing_id) =
            self.open_secret_card_for_need(session_id, agent_id, entry_id, vault_key)
        {
            let registration_id = self
                .owned
                .durable_state_store
                .agent_wake(&existing_id)?
                .filter(|wake| {
                    wake.kind == crate::runtime::state::interaction_wake::KIND
                        && wake.room_id == session_id
                        && wake.agent_id == agent_id
                        && matches!(wake.state.as_str(), "starting" | "running")
                })
                .map(|wake| wake.registration_id);
            let mut payload = serde_json::json!({
                "interaction_id": existing_id,
                "credential_id": entry_id,
                "status": "pending",
                "deduplicated": true,
            });
            if let Some(registration_id) = registration_id {
                payload["registration_id"] = registration_id.into();
            }
            return Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload });
        }
        let base = secret_card_base(session_id, agent_id, vault_key);
        let mut id = None;
        for generation in 0..1000u32 {
            let candidate = format!("credential-secret-{base}-{generation}");
            match self.owned.durable_state_store.agent_wake(&candidate)? {
                None => {
                    id = Some(candidate);
                    break;
                }
                Some(wake)
                    if wake.kind == crate::runtime::state::interaction_wake::KIND
                        && wake.room_id == session_id
                        && wake.agent_id == agent_id
                        && matches!(wake.state.as_str(), "starting" | "running") =>
                {
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({
                            "interaction_id": candidate,
                            "registration_id": wake.registration_id,
                            "credential_id": entry_id,
                            "status": "pending",
                            "deduplicated": true,
                        }),
                    });
                }
                Some(_) => {}
            }
        }
        let id = id.ok_or_else(|| DaemonError::LocalTransport {
            operation: "runtime_tool_request_credential_secret",
            message: "too many settled requests for this credential".to_string(),
        })?;
        let interaction = build_interaction(id.clone());
        let result = self.arm_interaction_wake_for_task(task, interaction)?;
        self.announce_child_decision(session_id, &id).await?;
        if let Ok(session) = self.owned.session_store.get_session(session_id) {
            if let Some(ask) = session
                .active_interactions()
                .iter()
                .find(|ask| ask.id() == id)
            {
                self.owned.alert_owner_of_ask(session_id, ask);
            }
        }
        let mut payload = result.payload;
        payload["credential_id"] = entry_id.into();
        payload["status"] = "pending".into();
        Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_credential_metadata_records_agent_provenance_without_secret() {
        let credential = crate::config::UserCredentialConfig {
            id: "gmail-login".to_string(),
            description: Some("Gmail credential".to_string()),
            source: crate::config::UserCredentialSourceConfig::Vault {
                key: "gmail-login".to_string(),
            },
            allowed_hosts: vec!["accounts.google.com".to_string()],
            allowed_uses: vec![crate::config::UserCredentialUse::Browser],
            injection: crate::config::UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        let provider_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-123",
            "session-123".to_string(),
            Some("agent-123".to_string()),
            "codex".to_string(),
        );

        let credential = stamp_runtime_credential_metadata(credential, &provider_run);
        let metadata = credential.metadata.expect("metadata");

        assert_eq!(metadata.created_by_kind.as_deref(), Some("agent"));
        assert_eq!(metadata.created_by_id.as_deref(), Some("agent-123"));
        assert_eq!(metadata.session_id.as_deref(), Some("session-123"));
        assert_eq!(metadata.provider.as_deref(), Some("codex"));
        assert_eq!(metadata.provider_run_id.as_deref(), Some("run-123"));
        assert_eq!(metadata.vault_key.as_deref(), Some("gmail-login"));
        assert!(metadata.created_at_ms.is_some());
        assert_eq!(metadata.updated_at_ms, metadata.created_at_ms);
    }
}
