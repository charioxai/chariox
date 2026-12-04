use sha2::{Digest, Sha256};

use crate::config::DaemonConfig;
use crate::error::DaemonError;

use super::ProviderCredentialEnvironment;

pub(crate) const CLAUDE_OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

#[derive(Debug)]
pub(crate) struct StoredProviderAccountCredential {
    pub(crate) credential_id: String,
    pub(crate) replaced: bool,
}

/// Stable handle for the Chariox-vault credential assigned to one provider
/// account. The handle contains no provider secret or host-local path.
pub(crate) fn provider_account_credential_id(
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> String {
    let provider = provider.trim().to_ascii_lowercase();
    let identity = format!(
        "{}\0{}\0{}",
        owner_user_id.trim(),
        crate::provider::canonical_provider_family(&provider).unwrap_or(provider.as_str()),
        profile_id.trim()
    );
    let digest = Sha256::digest(identity.as_bytes());
    format!("provider-account-{}-{digest:x}", canonical_label(&provider))[..64].to_string()
}

pub(crate) fn resolve_provider_account_credentials(
    config: &DaemonConfig,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<ProviderCredentialEnvironment, DaemonError> {
    // Codex owns its native auth file and refresh. A transfer's Vault receipt
    // must never be injected or replayed over the provider's newer credentials.
    if crate::provider::canonical_provider_family(provider) == Some("codex") {
        return Ok(ProviderCredentialEnvironment::default());
    }
    let credential_id = provider_account_credential_id(owner_user_id, provider, profile_id);
    let credentials = crate::credential::load_user_credentials()?;
    if !credentials
        .iter()
        .any(|credential| credential.id == credential_id)
    {
        return Ok(ProviderCredentialEnvironment::default());
    }

    let env_name = match crate::provider::canonical_provider_family(provider) {
        Some("claude") => CLAUDE_OAUTH_TOKEN_ENV,
        _ => {
            return Err(DaemonError::InvalidConfig {
                field: "provider account credential",
                message: "vault-backed provider launch credentials are currently supported only for Claude",
            });
        }
    };
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        credentials,
        &config.user_config.credential_vault,
    )?;
    let mut environment = ProviderCredentialEnvironment::default();
    environment.insert(env_name, service.provider_secret_input(&credential_id)?);
    Ok(environment)
}

/// MP-08 / MP-11: an explicitly enrolled token runs every mode. Only accounts
/// without a registered token may use the provider's native login. In particular,
/// Authenticated alone cannot distinguish a macOS Keychain login from a token.
pub(crate) fn resolve_provider_account_credentials_for_launch(
    config: &DaemonConfig,
    profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    client_interface: crate::provider::ProviderClientInterface,
) -> Result<ProviderCredentialEnvironment, DaemonError> {
    let source_profile_id = if crate::provider::canonical_provider_family(provider).is_some() {
        profiles.credential_source_profile_id(owner_user_id, provider, profile_id)?
    } else {
        profile_id.to_string()
    };
    let profile_id = source_profile_id.as_str();
    if crate::provider::canonical_provider_family(provider) != Some("claude")
        || client_interface == crate::provider::ProviderClientInterface::NativeTui
        || provider_account_credential_registered(owner_user_id, provider, profile_id)?
    {
        return resolve_provider_account_credentials(config, owner_user_id, provider, profile_id);
    }
    if claude_login_runs_agents(profiles, owner_user_id, profile_id)? {
        return Ok(ProviderCredentialEnvironment::default());
    }
    Err(DaemonError::InvalidConfig {
        field: "provider account credential",
        message:
            "this Claude account is not signed in; open Provider Accounts and choose Log in on it",
    })
}

/// The account's own Claude login is usable by a background launch: a portable
/// credential file on Linux, a verified login-Keychain sign-in on macOS.
fn claude_login_runs_agents(
    profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    profile_id: &str,
) -> Result<bool, DaemonError> {
    match std::env::consts::OS {
        "linux" => profiles.has_portable_claude_credentials(owner_user_id, profile_id),
        "macos" => Ok(profiles
            .get(owner_user_id, "claude", profile_id)?
            .auth_state
            == crate::account_profile::ProviderAccountAuthState::Authenticated),
        _ => Ok(false),
    }
}

/// Whether a launch reads the account's Chariox-vault credential, by the same
/// rule as `resolve_provider_account_credentials_for_launch`: an enrolled
/// credential is resolved first, including when a native login is available.
pub(crate) fn launch_uses_vault_credential(
    profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    _client_interface: crate::provider::ProviderClientInterface,
) -> Result<bool, DaemonError> {
    if crate::provider::canonical_provider_family(provider) != Some("claude") {
        return Ok(false);
    }
    let source_profile_id = if crate::provider::canonical_provider_family(provider).is_some() {
        profiles.credential_source_profile_id(owner_user_id, provider, profile_id)?
    } else {
        profile_id.to_string()
    };
    provider_account_credential_uses_vault(owner_user_id, provider, &source_profile_id)
}

/// Whether a Chariox-held launch credential is registered for the account.
/// Reads only the registry; no secret is resolved.
pub(crate) fn provider_account_credential_registered(
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<bool, DaemonError> {
    let credential_id = provider_account_credential_id(owner_user_id, provider, profile_id);
    Ok(crate::credential::load_user_credentials()?
        .iter()
        .any(|credential| credential.id == credential_id))
}

pub(crate) fn provider_account_credential_uses_vault(
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<bool, DaemonError> {
    let credential_id = provider_account_credential_id(owner_user_id, provider, profile_id);
    Ok(crate::credential::load_user_credentials()?
        .iter()
        .find(|credential| credential.id == credential_id)
        .is_some_and(|credential| {
            matches!(
                credential.source,
                crate::config::UserCredentialSourceConfig::Vault { .. }
            )
        }))
}

pub(crate) fn store_provider_account_credential(
    config: &DaemonConfig,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    secret: &str,
    overwrite: bool,
) -> Result<StoredProviderAccountCredential, DaemonError> {
    let provider = validate_provider_account_credential_input(provider, secret)?;
    store_account_secret(
        config,
        owner_user_id,
        provider,
        profile_id,
        secret.trim(),
        overwrite,
    )
}

pub(crate) fn store_provider_account_copy_credential(
    config: &DaemonConfig,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    secret: &str,
) -> Result<StoredProviderAccountCredential, DaemonError> {
    if provider != "codex" {
        return store_provider_account_credential(
            config,
            owner_user_id,
            provider,
            profile_id,
            secret,
            true,
        );
    }
    store_account_secret(config, owner_user_id, provider, profile_id, secret, true)
}

fn store_account_secret(
    config: &DaemonConfig,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    secret: &str,
    overwrite: bool,
) -> Result<StoredProviderAccountCredential, DaemonError> {
    let credential_id = provider_account_credential_id(owner_user_id, provider, profile_id);
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    let existing = registry.get(&credential_id)?;
    let replaced = existing.is_some();
    let now_ms = crate::session::unix_epoch_ms();
    let created_at_ms = existing
        .as_ref()
        .and_then(|credential| credential.metadata.as_ref())
        .and_then(|metadata| metadata.created_at_ms)
        .unwrap_or(now_ms);
    let credential = crate::config::UserCredentialConfig {
        id: credential_id.clone(),
        description: Some(format!("{provider} account profile {profile_id}")),
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: credential_id.clone(),
        },
        allowed_hosts: Vec::new(),
        allowed_uses: vec![crate::config::UserCredentialUse::Provider],
        injection: crate::config::UserCredentialInjectionConfig::Provider,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            payment_card: None,
            use_binding: None,
            created_by_kind: Some("provider_account_profile".to_string()),
            created_by_id: Some(profile_id.to_string()),
            session_id: None,
            provider: Some(provider.to_string()),
            provider_run_id: None,
            vault_key: Some(credential_id.clone()),
            created_at_ms: Some(created_at_ms),
            updated_at_ms: Some(now_ms),
            copied_from: None,
        }),
    };
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )?;
    service.upsert_vault_backed_credential_with_secret(&registry, credential, secret, overwrite)?;
    Ok(StoredProviderAccountCredential {
        credential_id,
        replaced,
    })
}

/// Removes the account's Vault credential and its record, as an undone transfer leaves none.
pub(crate) fn remove_provider_account_credential(
    config: &DaemonConfig,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<(), DaemonError> {
    let credential_id = provider_account_credential_id(owner_user_id, provider, profile_id);
    if crate::managed_context::target_vault::target_vault_exists(config)? {
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            Vec::new(),
            &config.user_config.credential_vault,
        )?;
        if service.vault_slot_holds_value(&credential_id)? {
            service.delete_vault_secret(&credential_id)?;
        }
    }
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    if registry.get(&credential_id)?.is_some() {
        registry.remove(&credential_id)?;
    }
    Ok(())
}

/// The provider's own check that a login is accepted, run against the profile's root before
/// anything is stored. Claude is the only provider that holds a login in the Vault today.
pub(crate) fn verify_account_login(
    provider: &str,
    root_environment: &std::collections::BTreeMap<String, String>,
    secret: &str,
) -> Result<(), DaemonError> {
    validate_provider_account_credential_input(provider, secret)?;
    let mut environment = root_environment.clone();
    environment.insert(CLAUDE_OAUTH_TOKEN_ENV.into(), secret.trim().into());
    let checked = super::resolve_claude_executable().and_then(|executable| {
        super::verify_claude_setup_token(&executable, &environment).map_err(|error| match error {
            super::ClaudeCredentialCheckError::Rejected => DaemonError::LocalTransport {
                operation: "verify provider account login",
                message: "the provider rejected this login; sign in to the account again"
                    .to_string(),
            },
            super::ClaudeCredentialCheckError::Inconclusive(_) => DaemonError::LocalTransport {
                operation: "verify provider account login",
                message: "the provider could not check this login yet; try again".to_string(),
            },
        })
    });
    if let Some(value) = environment.get_mut(CLAUDE_OAUTH_TOKEN_ENV) {
        zeroize::Zeroize::zeroize(value);
    }
    checked
}

pub(crate) fn validate_provider_account_credential_input(
    provider: &str,
    secret: &str,
) -> Result<&'static str, DaemonError> {
    let provider =
        crate::provider::canonical_provider_family(provider).ok_or(DaemonError::InvalidConfig {
            field: "provider account credential",
            message: "unsupported provider",
        })?;
    if provider != "claude" {
        return Err(DaemonError::InvalidConfig {
            field: "provider account credential",
            message: "vault-backed account credentials are currently supported only for Claude",
        });
    }
    if secret.trim().is_empty() {
        return Err(DaemonError::InvalidConfig {
            field: "provider account credential",
            message: "Claude setup token must not be empty",
        });
    }
    Ok(provider)
}

fn canonical_label(provider: &str) -> &'static str {
    crate::provider::canonical_provider_family(provider).unwrap_or("provider")
}

#[cfg(test)]
mod tests {
    use super::*;

    // MP-08 / MP-09 / MP-10 / MP-11: adapter aliases must resolve the
    // canonical profile's existing Vault handle, never a second credential.
    #[test]
    fn claude_execution_aliases_reuse_the_enrolled_credential_handle() {
        let canonical = provider_account_credential_id("owner", "claude", "work");
        assert_eq!(
            canonical,
            "provider-account-claude-7c5263ec8de6df8703dc016fe277740a618d6110"
        );
        for provider in ["claude-p", "claude-headless"] {
            assert_eq!(
                provider_account_credential_id("owner", provider, "work"),
                canonical
            );
        }
        assert_ne!(
            provider_account_credential_id("other-owner", "claude-p", "work"),
            canonical
        );
        assert_ne!(
            provider_account_credential_id("owner", "claude-p", "other-profile"),
            canonical
        );
    }

    #[test]
    fn credential_handle_is_stable_and_registry_safe() {
        let first = provider_account_credential_id("local", "Claude", "Work account");
        let second = provider_account_credential_id("local", "claude", "Work account");

        assert_eq!(first, second);
        assert!(first.starts_with("provider-account-claude-"));
        assert!(first
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
        assert_eq!(first.len(), 64);
    }

    #[test]
    fn claude_setup_token_aliases_share_the_canonical_credential_handle() {
        let canonical = provider_account_credential_id("local", "claude", "work");
        for alias in ["claude", "claude-p", "claude-headless", " CLAUDE-P "] {
            assert_eq!(
                provider_account_credential_id("local", alias, "work"),
                canonical,
                "MP-08/MP-10/MP-11: launch and storage must share credential identity for {alias}"
            );
        }
        assert_ne!(
            canonical,
            provider_account_credential_id("another-owner", "claude-p", "work")
        );
    }

    #[test]
    fn distinct_account_profiles_have_distinct_credential_handles() {
        assert_ne!(
            provider_account_credential_id("local", "claude", "personal"),
            provider_account_credential_id("local", "claude", "work")
        );
    }

    #[test]
    fn credential_input_validation_rejects_invalid_requests_before_storage() {
        let unsupported = validate_provider_account_credential_input("codex", "token")
            .expect_err("non-Claude credentials should be rejected");
        assert!(unsupported.to_string().contains("only for Claude"));
        let empty = validate_provider_account_credential_input("claude", "  ")
            .expect_err("empty Claude credentials should be rejected");
        assert!(empty.to_string().contains("must not be empty"));
        assert_eq!(
            validate_provider_account_credential_input("Claude", " token ")
                .expect("valid Claude credential should pass"),
            "claude"
        );
    }

    #[test]
    fn vault_requirement_is_derived_from_the_registered_credential_source() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-account-vault-requirement-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("CHARIOX_HOME", &root);

        let credential_id = provider_account_credential_id("local", "claude", "work");
        assert!(
            !provider_account_credential_uses_vault("local", "claude", "work")
                .expect("missing credential should not require vault access")
        );
        crate::credential::CharioxCredentialRegistry::user()
            .expect("credential registry should resolve")
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id.clone(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: credential_id },
                allowed_hosts: Vec::new(),
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .expect("provider credential should register");
        assert!(
            provider_account_credential_uses_vault("local", "claude", "work")
                .expect("vault-backed credential should require vault access")
        );

        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn configured_provider_credential_resolves_only_into_secret_environment() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-account-credential-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("CHARIOX_HOME", &root);
        std::env::set_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN", "setup-token-secret");

        let credential_id = provider_account_credential_id("local", "claude", "work");
        crate::credential::CharioxCredentialRegistry::user()
            .expect("credential registry should resolve")
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id,
                description: None,
                source: crate::config::UserCredentialSourceConfig::Env {
                    name: "CHARIOX_TEST_CLAUDE_SETUP_TOKEN".to_string(),
                },
                allowed_hosts: Vec::new(),
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .expect("provider credential should register");

        let environment = resolve_provider_account_credentials(
            &crate::config::DaemonConfig::for_tests(),
            "local",
            "claude",
            "work",
        )
        .expect("provider credential should resolve");
        let values = environment.iter().collect::<Vec<_>>();
        assert_eq!(values, vec![(CLAUDE_OAUTH_TOKEN_ENV, "setup-token-secret")]);
        assert!(!format!("{environment:?}").contains("setup-token-secret"));

        std::env::remove_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN");
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn store_provider_credential_uses_vault_source_and_provider_policy() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-account-store-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("CHARIOX_HOME", &root);
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;

        let stored = store_provider_account_credential(
            &config,
            "local",
            "claude",
            "work",
            "  setup-token-secret  ",
            false,
        )
        .expect("provider credential should store");
        assert!(!stored.replaced);
        let credential = crate::credential::CharioxCredentialRegistry::user()
            .expect("registry should open")
            .get(&stored.credential_id)
            .expect("credential should read")
            .expect("credential should exist");
        assert_eq!(
            credential.source,
            crate::config::UserCredentialSourceConfig::Vault {
                key: stored.credential_id.clone()
            }
        );
        assert_eq!(
            credential.allowed_uses,
            vec![crate::config::UserCredentialUse::Provider]
        );
        assert_eq!(
            credential.injection,
            crate::config::UserCredentialInjectionConfig::Provider
        );
        let resolved = resolve_provider_account_credentials(&config, "local", "claude", "work")
            .expect("stored credential should resolve");
        assert_eq!(
            resolved.iter().collect::<Vec<_>>(),
            vec![(CLAUDE_OAUTH_TOKEN_ENV, "setup-token-secret")]
        );
        let profiles =
            crate::account_profile::ProviderAccountProfileRegistry::open(root.join("profiles"))
                .unwrap();
        let profile = profiles
            .create_managed("local", "claude", "aliases")
            .unwrap();
        store_provider_account_credential(
            &config,
            "local",
            "claude-p",
            &profile.profile_id,
            "setup-token-secret",
            false,
        )
        .unwrap();
        profiles
            .update_observation(
                "local",
                "claude",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        // MP-08/MP-11: an authenticated observation must not hide an explicitly
        // enrolled token, even if a previous native login remains on disk.
        let config_dir = profiles
            .resolve_environment("local", "claude", &profile.profile_id)
            .unwrap()["CLAUDE_CONFIG_DIR"]
            .clone();
        std::fs::write(
            std::path::Path::new(&config_dir).join(".credentials.json"),
            br#"{"claudeAiOauth":{"refreshToken":"synthetic-native-login"}}"#,
        )
        .unwrap();
        for alias in ["claude", "claude-p", "claude-headless"] {
            assert!(
                provider_account_credential_registered("local", alias, &profile.profile_id)
                    .unwrap()
            );
            assert!(
                provider_account_credential_uses_vault("local", alias, &profile.profile_id)
                    .unwrap()
            );
            for interface in [
                crate::provider::ProviderClientInterface::Chariox,
                crate::provider::ProviderClientInterface::NativeTui,
            ] {
                let env = resolve_provider_account_credentials_for_launch(
                    &config,
                    &profiles,
                    "local",
                    alias,
                    &profile.profile_id,
                    interface,
                )
                .unwrap();
                assert!(!env.is_empty(), "{alias} must resolve the stored token");
                assert!(!format!("{env:?}").contains("setup-token-secret"));
            }
        }
        let duplicate = store_provider_account_credential(
            &config,
            "local",
            "claude",
            "work",
            "replacement-token",
            false,
        )
        .expect_err("replacement should require explicit overwrite");
        assert!(duplicate.to_string().contains("overwrite=true"));
        let replacement = store_provider_account_credential(
            &config,
            "local",
            "claude",
            "work",
            "replacement-token",
            true,
        )
        .expect("explicit replacement should succeed");
        assert!(replacement.replaced);
        let resolved = resolve_provider_account_credentials(&config, "local", "claude", "work")
            .expect("replacement should resolve");
        assert_eq!(
            resolved.iter().collect::<Vec<_>>(),
            vec![(CLAUDE_OAUTH_TOKEN_ENV, "replacement-token")]
        );

        std::env::remove_var("CHARIOX_HOME");
        std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
        let _ = std::fs::remove_dir_all(root);
    }
}
