// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1414: owner-only Browser "Save to Vault" dialog handling.
//!
//! When a sign-up or login form is submitted in the kernel Browser, the browser host holds the
//! password in memory behind an opaque `dialog_id` and surfaces only origin/username metadata as a
//! `save_password` dialog. Agents never see or answer `save_password` dialogs. When the owner
//! accepts, the kernel reads the password over `host.secret`, writes an origin-bound masked Vault
//! credential, protects the value against model observation, and discards the pending secret.

use super::kernel_browser_runtime::host_error;
use super::kernel_browser_secret_runtime::require_vault_owner;
use super::*;
use crate::config::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
    UserCredentialSourceConfig, UserCredentialUse, VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::local::KernelBrowserDialogAction;
use crate::runtime::kernel_browser_host::KernelBrowserHost;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PASSWORD_SAVE_KIND: &str = "browser_password_save";
const VALUE_LIMIT: usize = 16 * 1024;
const MAX_LABEL_CHARS: usize = 160;
const MAX_CREDENTIAL_ID_LEN: usize = 64;

/// Removes owner-only `save_password` prompts from any agent-facing browser reply.
pub fn strip_owner_only_dialogs(payload: &mut Value) {
    if let Some(dialogs) = payload.get_mut("dialogs").and_then(Value::as_array_mut) {
        dialogs
            .retain(|dialog| dialog.get("kind").and_then(Value::as_str) != Some("save_password"));
    }
}

pub struct PasswordSaveDialogRequest {
    pub tab_id: String,
    pub generation: u64,
    pub document_id: String,
    pub dialog_id: String,
    pub action: KernelBrowserDialogAction,
    pub prompt_text: Option<String>,
}

impl KernelRuntimeState {
    /// Answers a pending `save_password` dialog for the owner terminal.
    /// Returns `Ok(None)` when `dialog_id` is not a pending `save_password` dialog so the caller
    /// can dispatch ordinary page/permission dialogs through `host.browser`.
    pub async fn kernel_browser_try_answer_password_save(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        request: &PasswordSaveDialogRequest,
    ) -> Result<Option<Value>, DaemonError> {
        let (user, _actor) = self.kernel_browser_terminal_context(caller)?;
        let admission = self
            .owned
            .kernel_browser_host
            .admit_terminal(&user, caller.terminal_lifetime.clone().unwrap_or_default());
        let peek = self
            .kernel_browser_operation_admitted(
                &user,
                Some(admission.clone()),
                "host.secret",
                json!({
                    "op": "peek_password_save",
                    "tab_id": request.tab_id,
                    "generation": request.generation,
                    "document_id": request.document_id,
                    "dialog_id": request.dialog_id,
                }),
            )
            .await?;
        if peek.get("found").and_then(Value::as_bool) != Some(true) {
            return Ok(None);
        }

        // Only the owner's terminal may accept or dismiss a Save to Vault prompt.
        require_vault_owner(&user)?;
        self.owner_client_user_id(caller)?;

        if request.action == KernelBrowserDialogAction::Dismiss {
            let mut result = self
                .kernel_browser_operation_admitted(
                    &user,
                    Some(admission),
                    "host.secret",
                    json!({
                        "op": "discard_password_save",
                        "tab_id": request.tab_id,
                        "generation": request.generation,
                        "dialog_id": request.dialog_id,
                    }),
                )
                .await?;
            super::kernel_browser_favicons::name_favicons(&mut result, None);
            return Ok(Some(result));
        }

        let raw_origin = peek
            .get("origin")
            .and_then(Value::as_str)
            .ok_or_else(|| host_error("Save to Vault prompt is missing its site origin.".into()))?;
        let exact_origin = crate::config::vault_use::vault_origin(raw_origin)?;
        let username_masked = peek
            .get("username_masked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_prompt_masked = peek
            .get("default_prompt_masked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let label_inputs_masked = username_masked || default_prompt_masked;
        let username = if username_masked {
            ""
        } else {
            peek.get("username")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
        };
        let default_prompt = if label_inputs_masked {
            None
        } else {
            peek.get("default_prompt").and_then(Value::as_str)
        };
        let password = zeroize::Zeroizing::new(
            peek.get("password")
                .and_then(Value::as_str)
                .ok_or_else(|| host_error("Save to Vault prompt has no password to store.".into()))?
                .to_owned(),
        );
        validate_password(&password)?;

        let scope = KernelBrowserHost::profile_key(&user);
        let protection = &self.owned.kernel_browser_secret_observations;
        let clean_prompt_text = match request.prompt_text.as_deref() {
            Some(raw) => {
                let scrubbed = protection.scrub(&scope, raw.to_owned())?;
                if scrubbed != raw || (label_inputs_masked && scrubbed.contains("[redacted]")) {
                    None
                } else {
                    Some(scrubbed)
                }
            }
            None => None,
        };
        let label = choose_label(
            clean_prompt_text.as_deref(),
            default_prompt,
            &exact_origin,
            if label_inputs_masked { "" } else { username },
            &password,
        );
        let credential_id = browser_password_credential_id(&exact_origin, &request.dialog_id);
        let now = crate::session::unix_epoch_ms();
        let credential =
            build_saved_password_credential(&credential_id, &label, &exact_origin, &user, now);

        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let service = self.home_runtime_secret_service()?;
        let saved_label = {
            let _mutation = self.vault_observation_mutation_guard().await;
            let existing = registry.get(&credential_id)?;
            if let Some(existing) = existing.filter(|entry| {
                is_same_saved_browser_password(entry, &credential_id, &exact_origin)
            }) {
                let holds_value = service
                    .vault_slot_holds_value(&credential_id)
                    .map_err(map_locked_vault_error)?;
                if holds_value {
                    // A prior press for this dialog already stored the entry in the Vault.
                    // Ensure observation protection stays registered and do not create a second entry.
                    protection.register_credential_source(&scope, Some(&credential_id))?;
                    protection.register(&scope, password.as_str())?;
                    existing.description.unwrap_or(label)
                } else {
                    self.store_and_protect_browser_password(
                        &service,
                        &registry,
                        credential,
                        &scope,
                        password.as_str(),
                        true,
                    )
                    .await?;
                    label
                }
            } else {
                // If the Vault is locked, this fails before discarding the pending prompt so the
                // person can unlock the Vault and click Save to Vault again.
                self.store_and_protect_browser_password(
                    &service,
                    &registry,
                    credential,
                    &scope,
                    password.as_str(),
                    false,
                )
                .await?;
                label
            }
        };

        // The entry is now durably saved in the Vault and protected against observation.
        // Dismiss the host prompt best-effort: if discarding fails after saving, the reply must
        // still report success so the person is not told saving failed when the Vault already holds it.
        let mut result = match self
            .kernel_browser_operation_admitted(
                &user,
                Some(admission),
                "host.secret",
                json!({
                    "op": "discard_password_save",
                    "tab_id": request.tab_id,
                    "generation": request.generation,
                    "dialog_id": request.dialog_id,
                }),
            )
            .await
        {
            Ok(mut result) => {
                super::kernel_browser_favicons::name_favicons(&mut result, None);
                result
            }
            Err(_) => {
                tracing::warn!(
                    dialog_id = %request.dialog_id,
                    credential_id = %credential_id,
                    "saved browser password to Vault, but closing the browser prompt failed"
                );
                json!({})
            }
        };
        if let Some(object) = result.as_object_mut() {
            object.insert(
                "saved_to_vault".into(),
                json!({
                    "credential_id": credential_id,
                    "label": saved_label,
                    "origin": exact_origin,
                }),
            );
        }
        Ok(Some(result))
    }

    async fn store_and_protect_browser_password(
        &self,
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: UserCredentialConfig,
        scope: &str,
        password: &str,
        overwrite: bool,
    ) -> Result<(), DaemonError> {
        let credential_id = credential.id.clone();
        self.upsert_vault_credential_locked(service, registry, credential, password, overwrite)
            .await
            .map_err(map_locked_vault_error)?;

        // Protect the saved password against model observation atomically under the same Vault
        // mutation guard. `register_credential_value` rolls back only what it itself added on
        // failure, preserving pre-existing masks (including single-field masks whose Vault value
        // differs) and any concurrent fill.
        let protection = &self.owned.kernel_browser_secret_observations;
        if let Err(error) = protection.register_credential_value(scope, &credential_id, password) {
            let removed_meta = registry.remove(&credential_id);
            let removed_secret = service.delete_vault_secret(&credential_id);
            if removed_meta.is_err() || removed_secret.is_err() {
                tracing::warn!(
                    credential_id = %credential_id,
                    "failed to roll back newly saved browser password after observation protection failed"
                );
            }
            return Err(error);
        }
        Ok(())
    }
}

fn map_locked_vault_error(error: DaemonError) -> DaemonError {
    if crate::secret::is_chariox_vault_locked_error(&error) {
        host_error("The Vault is locked. Unlock the Vault, then click Save to Vault again.".into())
    } else {
        error
    }
}

fn is_same_saved_browser_password(
    existing: &UserCredentialConfig,
    credential_id: &str,
    exact_origin: &str,
) -> bool {
    existing.id == credential_id
        && matches!(
            &existing.source,
            UserCredentialSourceConfig::Vault { key } if key == credential_id
        )
        && existing.allowed_hosts.len() == 1
        && existing.allowed_hosts[0] == exact_origin
        && existing.allowed_uses == [UserCredentialUse::Browser]
        && existing.injection == UserCredentialInjectionConfig::Browser
        && existing
            .metadata
            .as_ref()
            .and_then(|meta| meta.created_by_kind.as_deref())
            == Some(PASSWORD_SAVE_KIND)
}

fn build_saved_password_credential(
    credential_id: &str,
    label: &str,
    exact_origin: &str,
    owner_user_id: &str,
    now_ms: u64,
) -> UserCredentialConfig {
    UserCredentialConfig {
        id: credential_id.to_owned(),
        description: Some(label.to_owned()),
        source: UserCredentialSourceConfig::Vault {
            key: credential_id.to_owned(),
        },
        allowed_hosts: vec![exact_origin.to_owned()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: Some(UserCredentialMetadataConfig {
            payment_card: None,
            use_binding: Some(VaultUseBinding {
                target: VaultUseTarget::Site {
                    origin: exact_origin.to_owned(),
                },
                extra_targets: Vec::new(),
                value_kind: VaultValueKind::Secret,
            }),
            created_by_kind: Some(PASSWORD_SAVE_KIND.into()),
            created_by_id: Some(owner_user_id.to_owned()),
            session_id: None,
            provider: None,
            provider_run_id: None,
            vault_key: Some(credential_id.to_owned()),
            created_at_ms: Some(now_ms),
            updated_at_ms: Some(now_ms),
            copied_from: None,
        }),
    }
}

fn validate_password(value: &str) -> Result<(), DaemonError> {
    if value.is_empty() || value.len() > VALUE_LIMIT {
        return Err(host_error(
            "The submitted password is empty or exceeds 16 KiB; nothing was stored.".into(),
        ));
    }
    if value.chars().count() >= 4
        && value
            .chars()
            .all(|c| matches!(c, '\u{2022}' | '\u{25CF}' | '\u{2219}' | '\u{00B7}' | '*'))
    {
        return Err(host_error(
            "The submitted password looks masked; nothing was stored.".into(),
        ));
    }
    Ok(())
}

fn sanitize_label(raw: &str, password: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() || cleaned == password || cleaned.contains(password) {
        return None;
    }
    Some(cleaned)
}

fn choose_label(
    prompt_text: Option<&str>,
    default_prompt: Option<&str>,
    exact_origin: &str,
    username: &str,
    password: &str,
) -> String {
    if let Some(custom) = prompt_text.and_then(|raw| sanitize_label(raw, password)) {
        return custom;
    }
    if let Some(default) = default_prompt.and_then(|raw| sanitize_label(raw, password)) {
        return default;
    }
    let site = url::Url::parse(exact_origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| exact_origin.to_owned());
    let fallback = if let Some(user) = sanitize_label(username, password) {
        format!("{site} ({user})")
    } else {
        site
    };
    fallback.chars().take(MAX_LABEL_CHARS).collect()
}

fn browser_password_credential_id(exact_origin: &str, dialog_id: &str) -> String {
    let host = url::Url::parse(exact_origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "site".to_owned());
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in host.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "site" } else { slug };
    let digest = Sha256::digest(
        [PASSWORD_SAVE_KIND, exact_origin, dialog_id]
            .join("\n")
            .as_bytes(),
    );
    let suffix = &format!("{digest:x}")[..10];
    let candidate = format!("browser-login-{slug}-{suffix}");
    candidate.chars().take(MAX_CREDENTIAL_ID_LEN).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    #[test]
    fn strip_owner_only_dialogs_removes_only_save_password_entries() {
        let mut payload = json!({
            "generation": 2,
            "dialogs": [
                {"dialog_id": "d1", "kind": "alert", "message": "Hi", "origin": "https://a.test"},
                {"dialog_id": "d2", "kind": "save_password", "message": "Save password for a.test to Vault?", "origin": "https://a.test"},
                {"dialog_id": "d3", "kind": "permission", "message": "geolocation", "origin": "https://a.test"}
            ]
        });
        strip_owner_only_dialogs(&mut payload);
        let kinds: Vec<&str> = payload["dialogs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["kind"].as_str())
            .collect();
        assert_eq!(kinds, vec!["alert", "permission"]);
    }

    #[test]
    fn password_validation_and_label_sanitization_guard_secrets() {
        assert!(validate_password("").is_err());
        assert!(validate_password("••••••••").is_err());
        assert!(validate_password("********").is_err());
        assert!(validate_password(&"a".repeat(VALUE_LIMIT + 1)).is_err());
        assert!(validate_password("MyStrongPass!2026").is_ok());
        assert!(validate_password("blue\u{00B7}river42!").is_ok());
        assert!(validate_password("pass\u{2022}word99").is_ok());

        let secret = "MyStrongPass!2026";
        assert_eq!(
            choose_label(
                Some("Work Account\n"),
                Some("example.com (alice)"),
                "https://example.com",
                "alice",
                secret
            ),
            "Work Account"
        );
        // Never allow the password itself into the Vault entry label.
        assert_eq!(
            choose_label(
                Some(secret),
                Some("example.com (alice)"),
                "https://example.com",
                "alice",
                secret
            ),
            "example.com (alice)"
        );
        let id = browser_password_credential_id("http://127.0.0.1:41234", "dlg-1");
        let id_repeat = browser_password_credential_id("http://127.0.0.1:41234", "dlg-1");
        let id_other = browser_password_credential_id("http://127.0.0.1:41234", "dlg-2");
        assert_eq!(id, id_repeat);
        assert_ne!(id, id_other);
        assert!(id.starts_with("browser-login-127-0-0-1-"));
        assert!(id.len() <= MAX_CREDENTIAL_ID_LEN);
        assert!(id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    }

    #[test]
    fn saved_password_is_origin_bound_and_respects_locked_vault() {
        let _environment = crate::env_lock::lock();
        let temp = TestTempDir::new("browser-password-save");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let prev_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &home);

        let vault_path = home.join("state").join("credential-vault.enc");
        let vault_config = crate::config::UserCredentialVaultConfig {
            path: vault_path.display().to_string(),
            backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
            ..Default::default()
        };
        crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "test-passphrase-1414")
            .unwrap();
        crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();

        let origin =
            crate::config::vault_use::vault_origin("https://accounts.example.com:8443/login")
                .unwrap();
        assert_eq!(origin, "https://accounts.example.com:8443");
        let cred_id = browser_password_credential_id(&origin, "dlg-1414");
        let credential = build_saved_password_credential(
            &cred_id,
            "accounts.example.com:8443 (alice@example.com)",
            &origin,
            "owner-1",
            1_700_000_000_000,
        );
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let locked_service =
            crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_config).unwrap();

        // Locked Vault refuses storage without writing registry metadata.
        let locked_err = locked_service
            .upsert_vault_backed_credential_with_secret(
                &registry,
                credential.clone(),
                "S3cr3t!1414",
                false,
            )
            .unwrap_err();
        assert!(
            crate::secret::is_chariox_vault_locked_error(&locked_err),
            "unexpected error while locked: {locked_err}"
        );
        assert!(registry.get(&cred_id).unwrap().is_none());

        // Unlock Vault -> store succeeds and is bound strictly to exact_origin.
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passphrase-1414",
            crate::secret::VaultUnlockLease::TtlMinutes(5),
        )
        .unwrap();
        let unlocked_service =
            crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_config).unwrap();
        unlocked_service
            .upsert_vault_backed_credential_with_secret(
                &registry,
                credential,
                "blue\u{00B7}river42!",
                false,
            )
            .unwrap();

        let stored = registry.get(&cred_id).unwrap().expect("stored credential");
        assert_eq!(stored.allowed_hosts, vec![origin.clone()]);
        assert_eq!(stored.allowed_uses, vec![UserCredentialUse::Browser]);
        assert!(matches!(
            stored.injection,
            UserCredentialInjectionConfig::Browser
        ));
        assert_eq!(
            stored
                .metadata
                .as_ref()
                .and_then(|m| m.use_binding.as_ref()),
            Some(&VaultUseBinding {
                target: VaultUseTarget::Site {
                    origin: origin.clone()
                },
                extra_targets: Vec::new(),
                value_kind: VaultValueKind::Secret,
            })
        );

        // Fill check: exact origin matches and resolves secret unchanged; other origin/port is refused without echoing secret.
        let reload = crate::secret::RuntimeSecretService::with_vault_config(
            crate::credential::load_user_credentials().unwrap(),
            &vault_config,
        )
        .unwrap();
        let resolved = reload
            .browser_secret_input_for_target_url(
                &cred_id,
                "https://accounts.example.com:8443/signin",
            )
            .unwrap();
        assert_eq!(resolved, "blue\u{00B7}river42!");
        let evil_err = reload
            .browser_secret_input_for_target_url(&cred_id, "https://evil.example.com/signin")
            .unwrap_err()
            .to_string();
        assert!(!evil_err.contains("blue\u{00B7}river42!"), "{evil_err}");
        let wrong_port_err = reload
            .browser_secret_input_for_target_url(&cred_id, "https://accounts.example.com/signin")
            .unwrap_err()
            .to_string();
        assert!(
            !wrong_port_err.contains("blue\u{00B7}river42!"),
            "{wrong_port_err}"
        );
        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);

        match prev_home {
            Some(v) => std::env::set_var("CHARIOX_HOME", v),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
}
