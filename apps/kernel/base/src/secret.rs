// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::config::vault_kind::VaultKind;
use crate::config::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialSourceConfig,
    UserCredentialUse, UserCredentialVaultConfig,
};
use crate::credential::CharioxCredentialRegistry;
use crate::error::DaemonError;

mod backup_codes;
pub mod http_boundary;
mod totp;
mod vault_activity;
pub use http_boundary::HttpSecretBoundary;
use http_boundary::{decode_http_response, http_error};
pub mod private_text;
mod vault;
pub use vault::chariox_encrypted_vault_unlock_snapshot;
pub use vault::chariox_vault_held_for_another;
pub use vault::chariox_vault_lock_reason;
pub use vault::chariox_vault_single_use_claim_active;
pub use vault::claim_chariox_vault_unlock_for_guard;
pub use vault::current_chariox_encrypted_vault_generation;
pub use vault::hold_chariox_vault_unlock_until;
pub use vault::lock_chariox_encrypted_vault_if_generation;
pub use vault::release_chariox_vault_single_use_claim;
pub use vault::remove_installed_transferred_vault;
pub use vault::restore_chariox_vault_single_use_unlock;
#[cfg(any(test, feature = "test-support"))]
pub use vault::take_chariox_vault_single_use_unlock;
use vault::vault_store_for_config;
pub use vault::vault_store_for_config as web_bot_auth_vault_store;
pub use vault::with_seed_import_vault_writes;
pub use vault::VaultGuardClaim;
pub use vault::VaultLockReason;
#[cfg(unix)]
pub use vault::{adopt_vault_unlocks, hand_over_vault_unlocks};
pub use vault::{
    change_chariox_encrypted_vault_passphrase, chariox_encrypted_vault_status,
    chariox_vault_single_use_unlocked, clear_chariox_encrypted_vault_unlock,
    clear_vault_unlock_at_start, create_or_reopen_vault_from_key_seed_marked,
    create_vault_from_key_seed, export_transferred_vault_snapshot,
    export_transferred_vault_snapshot_filtered, export_vault_key_seed,
    extend_chariox_encrypted_vault, finish_seed_vault_ownership, init_vault_process_started_at_ms,
    install_transferred_vault_snapshot, is_chariox_vault_locked_error,
    lock_chariox_encrypted_vault, process_memory_vault_status, restore_transferred_vault_unlock,
    restore_vault_unlock_at_start, rollback_seed_owned_vault, seal_vault_unlock_at_start,
    seed_vault_rollback_deletable, sync_chariox_encrypted_vault, unlock_chariox_encrypted_vault,
    unlock_existing_chariox_encrypted_vault, validate_installed_transferred_vault,
    validate_transferred_vault_snapshot_for_export, vault_owned_by_seed,
    vault_unlock_at_start_enabled, CharioxVaultUnlockStatus, CredentialVaultStore,
    SeedVaultImportOutcome, TransferredVaultSnapshot, TransferredVaultSourceBinding, VaultKeySeed,
    VaultLockCause, VaultLockedState, VaultPasskeyVerifier, VaultUnlockLease,
};
#[cfg(any(test, feature = "test-support"))]
pub use vault::{
    chariox_vault_locked_state, create_chariox_encrypted_vault_for_test,
    expire_chariox_encrypted_vault_for_test, fail_next_vault_dir_sync_for_test,
    CharioxEncryptedCredentialVaultStore,
};
pub use vault::{is_vault_companion, normalize_vault_path};

#[cfg(any(test, feature = "test-support"))]
pub fn set_chariox_encrypted_vault_secret_for_test(
    path: impl Into<PathBuf>,
    service: &str,
    key: &str,
    value: &str,
) -> Result<(), DaemonError> {
    vault::CharioxEncryptedCredentialVaultStore::new(path.into()).set_secret(service, key, value)
}

#[cfg(any(test, feature = "test-support"))]
pub fn get_chariox_encrypted_vault_secret_for_test(
    path: impl Into<PathBuf>,
    service: &str,
    key: &str,
) -> Result<String, DaemonError> {
    vault::CharioxEncryptedCredentialVaultStore::new(path.into()).get_secret(service, key)
}

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialHandleView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_uses: Vec<UserCredentialUse>,
    pub injection_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<CredentialHandleMetadataView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialHandleMetadataView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_binding: Option<crate::config::VaultUseBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
    /// Row 2989: true when this site browser entry also holds an encrypted username.
    /// Never contains the username itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_username: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialHttpRequest {
    pub credential_id: String,
    #[serde(default = "default_http_method")]
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_json: Option<serde_json::Value>,
    #[serde(default = "default_http_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_http_max_response_bytes")]
    pub max_response_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialHttpResponse {
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_json: Option<serde_json::Value>,
}

/// An admitted credential operation with its secret prepared locally; no runtime locks
/// travel with this value and execution may block on the remote endpoint.
/// Deliberately neither Debug nor serializable because the request contains secret material.
pub struct PreparedCredentialHttpRequest {
    request: ureq::Request,
    body: Option<String>,
    max_response_bytes: u64,
    boundary: HttpSecretBoundary,
}

impl PreparedCredentialHttpRequest {
    pub fn with_web_bot_auth(
        mut self,
        signer: Option<&crate::web_bot_auth::WebBotAuthSigner>,
    ) -> Result<Self, DaemonError> {
        if let Some(signer) = signer {
            // Sign the final URL, after credential query injection. Replace all
            // caller-supplied signature headers with the kernel's fresh signature.
            let headers = signer.sign_request(
                self.request.method(),
                self.request.url(),
                self.body.as_deref().map(str::as_bytes),
                crate::session::unix_epoch_ms() / 1000,
            )?;
            for (name, value) in headers {
                self.request = self.request.set(&name, &value);
            }
        }
        Ok(self)
    }

    pub fn execute(self) -> Result<CredentialHttpResponse, DaemonError> {
        let response = if let Some(body) = self.body {
            self.request.send_string(&body)
        } else {
            self.request.call()
        }
        .map_err(|error| http_error(error, self.max_response_bytes, &self.boundary))?;
        if matches!(response.status(), 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.header("location") {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "HTTP {} redirect to `{}` was not followed: the credential is only sent to its allowed hosts. Request that URL directly if the credential covers it",
                        response.status(),
                        self.boundary.scrub(location)
                    ),
                ));
            }
        }
        decode_http_response(response, self.max_response_bytes, &self.boundary)
    }
}

/// Issued by the kernel for one use, never serialized or returned to a model.
#[derive(Debug, Clone)]
pub struct VaultUseApproval {
    credential_id: String,
    binding: crate::config::VaultUseBinding,
    /// The one checkout field a structured payment card fills under this approval.
    card_field: Option<crate::config::PaymentCardField>,
    /// The saved card the owner approved; a replaced value fills nothing.
    card_revision: Option<VaultCardRevision>,
}

impl VaultUseApproval {
    pub fn new(
        credential_id: String,
        binding: crate::config::VaultUseBinding,
        card_field: Option<crate::config::PaymentCardField>,
        card_revision: Option<VaultCardRevision>,
    ) -> Self {
        Self {
            credential_id,
            binding,
            card_field,
            card_revision,
        }
    }
}

/// One saved payment-card value under one binding. Replacing either gives another revision.
/// Keyed per kernel process so a card number cannot be recovered from it. Kernel memory only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VaultCardRevision([u8; 32]);

impl VaultCardRevision {
    fn of(binding: &crate::config::VaultUseBinding, value: &str) -> Result<Self, DaemonError> {
        static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
        let binding = serde_json::to_vec(binding)
            .map_err(|error| secret_error("vault_card_revision", error.to_string()))?;
        let mut mac = HmacSha256::new_from_slice(KEY.get_or_init(rand::random))
            .map_err(|error| secret_error("vault_card_revision", error.to_string()))?;
        mac.update(&(binding.len() as u64).to_be_bytes());
        mac.update(&binding);
        mac.update(value.as_bytes());
        Ok(Self(mac.finalize().into_bytes().into()))
    }
}

impl std::fmt::Debug for VaultCardRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultCardRevision(..)")
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeSecretService {
    pub credentials: Vec<UserCredentialConfig>,
    pub vault_service: String,
    pub vault_backend: crate::config::CredentialVaultBackend,
    pub vault_path: String,
    pub vault_store: Arc<dyn CredentialVaultStore>,
    pub vault_use_approval: Option<VaultUseApproval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultCredentialUpsertResult {
    pub credential_id: String,
    pub vault_key: String,
    pub stored: bool,
    pub metadata_path: PathBuf,
    /// True when the normalized, persisted entry is a `SiteLogin` (holds an encrypted username + password).
    #[serde(default)]
    pub has_username: bool,
}

impl RuntimeSecretService {
    pub fn new(credentials: Vec<UserCredentialConfig>) -> Self {
        Self::with_vault_config(credentials, &UserCredentialVaultConfig::default())
            .expect("default credential vault config should be valid")
    }

    pub fn with_vault_service(
        credentials: Vec<UserCredentialConfig>,
        vault_service: impl Into<String>,
    ) -> Self {
        let vault_service = vault_service.into();
        let vault_config = UserCredentialVaultConfig {
            service: vault_service,
            ..UserCredentialVaultConfig::default()
        };
        Self::with_vault_config(credentials, &vault_config)
            .expect("default credential vault config should be valid")
    }

    pub fn with_vault_store(
        credentials: Vec<UserCredentialConfig>,
        vault_service: impl Into<String>,
        vault_store: Arc<dyn CredentialVaultStore>,
    ) -> Self {
        Self {
            credentials,
            vault_service: vault_service.into(),
            vault_backend: crate::config::CredentialVaultBackend::ProcessMemory,
            vault_path: UserCredentialVaultConfig::default().path,
            vault_store,
            vault_use_approval: None,
        }
    }

    pub fn with_vault_config(
        credentials: Vec<UserCredentialConfig>,
        vault_config: &UserCredentialVaultConfig,
    ) -> Result<Self, DaemonError> {
        Ok(Self {
            credentials,
            vault_service: vault_config.service.clone(),
            vault_backend: vault_config.backend,
            vault_path: vault_config.path.clone(),
            vault_store: vault_store_for_config(vault_config)?,
            vault_use_approval: None,
        })
    }

    pub fn with_vault_use_approval(mut self, approval: VaultUseApproval) -> Self {
        self.vault_use_approval = Some(approval);
        self
    }

    pub fn credential_env_names(&self) -> BTreeSet<String> {
        self.credentials
            .iter()
            .filter_map(|credential| match &credential.source {
                UserCredentialSourceConfig::Env { name } => Some(name.clone()),
                UserCredentialSourceConfig::File { .. }
                | UserCredentialSourceConfig::Vault { .. } => None,
            })
            .collect()
    }

    pub fn credential_env_names_from(credentials: &[UserCredentialConfig]) -> BTreeSet<String> {
        Self::new(credentials.to_vec()).credential_env_names()
    }

    pub fn list_handles(&self) -> Vec<CredentialHandleView> {
        self.credentials
            .iter()
            .map(|credential| CredentialHandleView {
                id: credential.id.clone(),
                description: credential.description.clone(),
                allowed_hosts: credential.allowed_hosts.clone(),
                allowed_uses: credential.allowed_uses.clone(),
                injection_kind: injection_kind(&credential.injection).to_string(),
                metadata: credential
                    .metadata
                    .as_ref()
                    .map(CredentialHandleMetadataView::from),
            })
            .collect()
    }

    pub fn http_request_with_credential(
        &self,
        request: CredentialHttpRequest,
    ) -> Result<CredentialHttpResponse, DaemonError> {
        self.prepare_http_request_with_credential(request)?
            .execute()
    }

    /// Everything an HTTP request with a handle needs checked before the
    /// secret is read, so a refusal never needs the Vault unlocked.
    pub fn validate_http_request_target(
        &self,
        credential_id: &str,
        url: &str,
    ) -> Result<(&UserCredentialConfig, url::Url), DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Http)?;
        let target = url::Url::parse(url).map_err(|error| {
            secret_error(
                "http_request_with_credential",
                format!("invalid url: {error}"),
            )
        })?;
        if credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
            .is_some()
        {
            let origin = crate::config::vault_use::vault_origin(target.as_str())?;
            self.http_injection_for_origin(credential, &origin)?;
        } else {
            self.ensure_host_allowed(credential, &target)?;
        }
        Ok((credential, target))
    }

    pub fn http_vault_target(
        &self,
        credential_id: &str,
        url: &str,
    ) -> Result<crate::config::VaultUseTarget, DaemonError> {
        let origin = crate::config::vault_use::vault_origin(url)?;
        if let Ok(credential) = self.credential(credential_id) {
            if let Some(binding) = credential
                .metadata
                .as_ref()
                .and_then(|m| m.use_binding.as_ref())
            {
                if let Some(found) = binding.all_targets().find(|t| {
                    matches!(t, crate::config::VaultUseTarget::HttpHeader { origin: bound, .. } if bound == &origin)
                }) {
                    return Ok(found.clone());
                }
            }
        }
        Ok(crate::config::VaultUseTarget::Site { origin })
    }

    fn http_injection_for_origin<'a>(
        &self,
        credential: &'a UserCredentialConfig,
        origin: &str,
    ) -> Result<std::borrow::Cow<'a, UserCredentialInjectionConfig>, DaemonError> {
        let Some(binding) = credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
        else {
            return Ok(std::borrow::Cow::Borrowed(&credential.injection));
        };
        binding.validate()?;
        if let Some(crate::config::VaultUseTarget::HttpHeader { name, value, .. }) =
            binding.all_targets().find(|t| {
                matches!(t, crate::config::VaultUseTarget::HttpHeader { origin: bound, .. } if bound == origin)
            })
        {
            return Ok(std::borrow::Cow::Owned(
                UserCredentialInjectionConfig::Header {
                    name: name.clone(),
                    value: value.clone(),
                },
            ));
        }
        if matches!(&binding.target, crate::config::VaultUseTarget::Site { origin: bound } if bound == origin)
            && is_http_injection(&credential.injection)
        {
            return Ok(std::borrow::Cow::Borrowed(&credential.injection));
        }
        let bound_http_origin = match &binding.target {
            crate::config::VaultUseTarget::Site { origin: bound }
                if is_http_injection(&credential.injection) =>
            {
                Some(bound.as_str())
            }
            crate::config::VaultUseTarget::HttpHeader { origin: bound, .. } => Some(bound.as_str()),
            _ => binding
                .extra_targets
                .iter()
                .find_map(|target| match target {
                    crate::config::VaultUseTarget::HttpHeader { origin: bound, .. } => {
                        Some(bound.as_str())
                    }
                    _ => None,
                }),
        };
        if let Some(bound) = bound_http_origin {
            return Err(secret_error(
                "credential_policy",
                format!(
                    "credential `{}` is bound to {bound}, requested {origin}; add an http_header use with `vault uses add` via chariox.room.run_command (see chariox.commands.docs) or create a separate entry for this destination",
                    credential.id
                ),
            ));
        }
        Err(secret_error(
            "credential_policy",
            VaultKind::refusal_for(credential, UserCredentialUse::Http).unwrap_or_else(|| {
                "this Vault entry was created for a different use; add an http_header use with `vault uses add` via chariox.room.run_command (see chariox.commands.docs) or create a separate entry for this destination".into()
            }),
        ))
    }

    /// An owner may bind a Vault entry to an App's credentialed destination
    /// only when it was created for HTTP use at exactly that origin and sends
    /// its value as the `Authorization` header.
    pub fn validate_app_account(
        &self,
        credential_id: &str,
        origin: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let (credential, _) =
            self.validate_http_request_target(credential_id, &format!("{origin}/"))?;
        let canonical = crate::config::vault_use::vault_origin(origin)?;
        let injection = self.http_injection_for_origin(credential, &canonical)?;
        match injection.as_ref() {
            UserCredentialInjectionConfig::Header { name, .. }
                if name.eq_ignore_ascii_case("authorization") =>
            {
                Ok(credential)
            }
            _ => Err(secret_error(
                "app_account",
                format!(
                    "credential `{credential_id}` must send its value as the Authorization header"
                ),
            )),
        }
    }

    /// The `Authorization` header value an account's entry sends to `origin`.
    /// The kernel adds it to the App's request; the App never sees it.
    pub fn app_account_authorization(
        &self,
        credential_id: &str,
        origin: &str,
    ) -> Result<Zeroizing<String>, DaemonError> {
        let credential = self.validate_app_account(credential_id, origin)?;
        let canonical = crate::config::vault_use::vault_origin(origin)?;
        let injection = self.http_injection_for_origin(credential, &canonical)?;
        let UserCredentialInjectionConfig::Header { value, .. } = injection.as_ref() else {
            unreachable!("validate_app_account checked the injection");
        };
        let secret = Zeroizing::new(self.resolve_secret(credential)?);
        Ok(Zeroizing::new(value.replace("${secret}", &secret)))
    }

    /// The bare token of an account's entry, for the one caller that cannot
    /// use the `Authorization` header: `git push` to the same origin's
    /// repositories. It goes to git by environment and is scrubbed from git's
    /// output; the App never sees it.
    pub fn app_account_token(
        &self,
        credential_id: &str,
        origin: &str,
    ) -> Result<Zeroizing<String>, DaemonError> {
        let credential = self.validate_app_account(credential_id, origin)?;
        Ok(Zeroizing::new(self.resolve_secret(credential)?))
    }

    /// Validates that a Vault entry may be bound to a brokered TCP/TLS App
    /// account (such as IMAP/SMTP app passwords or OAuth2 tokens) for the given
    /// `(host, port)` endpoints. Does not read or unlock the secret.
    pub fn validate_app_tcp_account(
        &self,
        credential_id: &str,
        endpoints: &[(String, u16)],
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.validate_app_tcp_account_config(credential, endpoints)
    }

    /// Resolves a Vault entry by canonical `id` or unique owner-given `description`
    /// and validates it for the given brokered TCP/TLS `(host, port)` endpoints.
    /// Does not read or unlock the secret.
    pub fn resolve_app_tcp_account<'a>(
        &'a self,
        credential_ref: &str,
        endpoints: &[(String, u16)],
    ) -> Result<&'a UserCredentialConfig, DaemonError> {
        let key = credential_ref.trim();
        if key.is_empty() {
            return Err(secret_error(
                "app_tcp_account",
                "Enter the Name in Vault for this password, then save the account again."
                    .to_string(),
            ));
        }
        if let Some(exact) = self
            .credentials
            .iter()
            .find(|credential| credential.id == key)
        {
            return self.validate_app_tcp_account_config(exact, endpoints);
        }
        let pick_unique = |matches: Vec<&'a UserCredentialConfig>| -> Result<Option<&'a UserCredentialConfig>, DaemonError> {
            match matches.as_slice() {
                [] => Ok(None),
                [only] => Ok(Some(*only)),
                _ => Err(secret_error(
                    "app_tcp_account",
                    format!(
                        "More than one Vault entry is named `{key}`. Rename one in Vault so the name is unique."
                    ),
                )),
            }
        };
        let by_exact_description: Vec<&UserCredentialConfig> = self
            .credentials
            .iter()
            .filter(|credential| credential.description.as_deref().map(str::trim) == Some(key))
            .collect();
        if let Some(found) = pick_unique(by_exact_description)? {
            return self.validate_app_tcp_account_config(found, endpoints);
        }
        let by_ci_description: Vec<&UserCredentialConfig> = self
            .credentials
            .iter()
            .filter(|credential| {
                credential
                    .description
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|desc| desc.eq_ignore_ascii_case(key))
            })
            .collect();
        if let Some(found) = pick_unique(by_ci_description)? {
            return self.validate_app_tcp_account_config(found, endpoints);
        }
        let by_slug_description: Vec<&UserCredentialConfig> = self
            .credentials
            .iter()
            .filter(|credential| {
                credential
                    .description
                    .as_deref()
                    .is_some_and(|desc| normalize_vault_account_slug(desc) == key)
            })
            .collect();
        if let Some(found) = pick_unique(by_slug_description)? {
            return self.validate_app_tcp_account_config(found, endpoints);
        }
        Err(secret_error(
            "app_tcp_account",
            format!(
                "No Vault password named `{key}` was found. Save it in Vault first, then save the account again."
            ),
        ))
    }

    fn validate_app_tcp_account_config<'a>(
        &self,
        credential: &'a UserCredentialConfig,
        endpoints: &[(String, u16)],
    ) -> Result<&'a UserCredentialConfig, DaemonError> {
        if endpoints.is_empty() {
            return Err(secret_error(
                "app_tcp_account",
                "TCP/TLS account binding requires at least one endpoint".to_string(),
            ));
        }
        self.ensure_use_allowed(credential, UserCredentialUse::Connector)?;
        let has_use_binding = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .is_some();
        if has_use_binding && credential.allowed_hosts.is_empty() {
            return Err(secret_error(
                "app_tcp_account",
                format!(
                    "credential `{}` is not allowed for any server host",
                    credential.id
                ),
            ));
        }
        if !credential.allowed_hosts.is_empty() {
            for (host, port) in endpoints {
                let allow_same_domain = has_use_binding && is_mail_tcp_port(*port);
                let allowed = credential
                    .allowed_hosts
                    .iter()
                    .any(|pattern| tcp_host_matches_for_port(pattern, host, allow_same_domain));
                if !allowed {
                    return Err(secret_error(
                        "app_tcp_account",
                        format!(
                            "credential `{}` is not allowed for host `{host}` (bound to {})",
                            credential.id,
                            credential.allowed_hosts.join(", "),
                        ),
                    ));
                }
            }
        }
        Ok(credential)
    }

    /// Reads the secret (and optional Basic username) for a brokered TCP/TLS
    /// App account after verifying exact host eligibility.
    pub fn app_tcp_account_secret(
        &self,
        credential_id: &str,
        host: &str,
        port: u16,
    ) -> Result<(Option<String>, Zeroizing<String>), DaemonError> {
        let credential =
            self.validate_app_tcp_account(credential_id, &[(host.to_owned(), port)])?;
        let username = match &credential.injection {
            UserCredentialInjectionConfig::Basic { username } if !username.is_empty() => {
                Some(username.clone())
            }
            _ => None,
        };
        let secret = Zeroizing::new(self.resolve_secret(credential)?);
        Ok((username, secret))
    }

    /// Updates the Vault-stored secret payload for an eligible brokered TCP/TLS
    /// App account (used to persist refreshed OAuth2 access/refresh tokens).
    pub fn update_app_tcp_account_secret(
        &self,
        credential_id: &str,
        host: &str,
        port: u16,
        new_secret: &str,
    ) -> Result<(), DaemonError> {
        let credential =
            self.validate_app_tcp_account(credential_id, &[(host.to_owned(), port)])?;
        match &credential.source {
            UserCredentialSourceConfig::Vault { key } => self.set_vault_secret(key, new_secret),
            _ => Err(secret_error(
                "app_tcp_account_update",
                format!(
                    "credential `{credential_id}` is not Vault-backed and cannot persist refreshed tokens"
                ),
            )),
        }
    }

    pub fn prepare_http_request_with_credential(
        &self,
        request: CredentialHttpRequest,
    ) -> Result<PreparedCredentialHttpRequest, DaemonError> {
        let (credential, target) =
            self.validate_http_request_target(&request.credential_id, &request.url)?;
        let secret = self.resolve_secret(credential)?;

        let mut boundary = HttpSecretBoundary::new(&secret);
        let method = request.method.trim().to_ascii_uppercase();
        let mut headers = request.headers;
        let body = request_body(request.body_text, request.body_json)?;
        let mut target = target;
        let injection = if credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
            .is_some()
        {
            let origin = crate::config::vault_use::vault_origin(target.as_str())?;
            self.http_injection_for_origin(credential, &origin)?
        } else {
            std::borrow::Cow::Borrowed(&credential.injection)
        };

        match injection.as_ref() {
            UserCredentialInjectionConfig::Header { name, value } => {
                let value = value.replace("${secret}", &secret);
                boundary.add(&value);
                headers.insert(name.clone(), value);
            }
            UserCredentialInjectionConfig::Query { name } => {
                target.query_pairs_mut().append_pair(name, &secret);
            }
            UserCredentialInjectionConfig::Basic { username } => {
                let basic = Zeroizing::new(format!("{username}:{secret}"));
                boundary.add(&basic);
                let value = base64::engine::general_purpose::STANDARD.encode(basic.as_bytes());
                boundary.add(&value);
                headers.insert("authorization".to_string(), format!("Basic {value}"));
            }
            UserCredentialInjectionConfig::Hmac {
                timestamp_header,
                signature_header,
            } => {
                let timestamp = crate::session::unix_epoch_ms() / 1000;
                let body_hash = sha256_hex(body.as_deref().unwrap_or(""));
                let path_and_query = target[url::Position::BeforePath..].to_string();
                let canonical = format!("{method}\n{path_and_query}\n{body_hash}\n{timestamp}");
                let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|error| {
                    secret_error(
                        "http_request_with_credential",
                        format!("failed to initialize hmac: {error}"),
                    )
                })?;
                mac.update(canonical.as_bytes());
                headers.insert(timestamp_header.clone(), timestamp.to_string());
                let signature = hex_bytes(&mac.finalize().into_bytes());
                boundary.add(&signature);
                headers.insert(signature_header.clone(), signature);
            }
            UserCredentialInjectionConfig::Totp(_) | UserCredentialInjectionConfig::BackupCodes => {
                return Err(secret_error(
                    "http_request_with_credential",
                    "TOTP and backup codes support only browser, stdin and env input".into(),
                ));
            }
            UserCredentialInjectionConfig::Pty => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "credential `{}` is configured for terminal input",
                        credential.id
                    ),
                ));
            }
            UserCredentialInjectionConfig::Wifi => {
                return Err(secret_error(
                    "http_request_with_credential",
                    "A Wi-Fi password can only join its network.".into(),
                ));
            }
            UserCredentialInjectionConfig::Env | UserCredentialInjectionConfig::File => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "credential `{}` is configured for workspace commands and files",
                        credential.id
                    ),
                ));
            }
            UserCredentialInjectionConfig::Browser => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "credential `{}` is configured for browser input",
                        credential.id
                    ),
                ));
            }
            UserCredentialInjectionConfig::Computer => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "credential `{}` is configured for computer input",
                        credential.id
                    ),
                ));
            }
            UserCredentialInjectionConfig::Provider => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!(
                        "credential `{}` is configured for provider launch",
                        credential.id
                    ),
                ));
            }
        }

        Self::prepare_outbound_http_request(
            request.timeout_ms,
            request.max_response_bytes,
            method,
            target,
            headers,
            body,
            boundary,
        )
    }

    pub fn prepare_plain_http_request(
        request: crate::transport::runtime_tools::HttpRequestArgs,
    ) -> Result<PreparedCredentialHttpRequest, DaemonError> {
        let target = url::Url::parse(&request.url)
            .map_err(|_| secret_error("http_request", "invalid URL".into()))?;
        if !matches!(target.scheme(), "http" | "https")
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return Err(secret_error(
                "http_request",
                "use an HTTP(S) URL without embedded credentials".into(),
            ));
        }
        Self::prepare_outbound_http_request(
            request.timeout_ms,
            request.max_response_bytes,
            request.method.trim().to_ascii_uppercase(),
            target,
            request.headers,
            request_body(request.body_text, request.body_json)?,
            HttpSecretBoundary::new(""),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_outbound_http_request(
        timeout_ms: u64,
        max_response_bytes: u64,
        method: String,
        target: url::Url,
        headers: BTreeMap<String, String>,
        body: Option<String>,
        boundary: HttpSecretBoundary,
    ) -> Result<PreparedCredentialHttpRequest, DaemonError> {
        if timeout_ms == 0 {
            return Err(secret_error(
                "http_request_with_credential",
                "timeout_ms must be greater than zero".to_string(),
            ));
        }
        if max_response_bytes == 0 {
            return Err(secret_error(
                "http_request_with_credential",
                "max_response_bytes must be greater than zero".to_string(),
            ));
        }
        // A redirect would resend a header credential to a host outside allowed_hosts.
        let agent = crate::outbound_dial::agent_builder()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .redirects(0)
            .build();
        let mut http_request = match method.as_str() {
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" => {
                agent.request(&method, target.as_str())
            }
            _ => {
                return Err(secret_error(
                    "http_request_with_credential",
                    format!("unsupported HTTP method `{method}`"),
                ));
            }
        };
        for (name, value) in headers {
            http_request = http_request.set(&name, &value);
        }
        Ok(PreparedCredentialHttpRequest {
            request: http_request,
            body,
            max_response_bytes,
            boundary,
        })
    }

    pub fn terminal_secret_input(&self, credential_id: &str) -> Result<String, DaemonError> {
        let credential = self.validate_terminal_secret_input(credential_id)?;
        self.resolve_input_secret(credential)
    }

    pub fn validate_workspace_secret_target(
        &self,
        credential_id: &str,
        target: &crate::config::VaultUseTarget,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        use crate::config::VaultUseTarget;
        target.validate()?;
        let requested = match target {
            VaultUseTarget::CommandEnvironment { .. }
            | VaultUseTarget::CommandStdin { .. }
            | VaultUseTarget::MachineLogin { .. } => UserCredentialUse::Env,
            VaultUseTarget::File { .. } => UserCredentialUse::File,
            VaultUseTarget::Wifi { .. } => UserCredentialUse::Wifi,
            _ => {
                return Err(secret_error(
                    "credential_policy",
                    "a workspace secret needs a command or file destination".into(),
                ));
            }
        };
        let credential = self.credential(credential_id)?;
        let binding = credential.metadata.as_ref().and_then(|m| m.use_binding.as_ref())
            .ok_or_else(|| secret_error("credential_policy", "this Vault entry has no declared use; capture it again for one exact destination".into()))?;
        binding.require(target).map_err(|refusal| {
            match VaultKind::refusal_for(credential, requested) {
                Some(message) => secret_error("credential_policy", message),
                None => refusal,
            }
        })?;
        self.ensure_use_allowed(credential, requested)?;
        if requested == UserCredentialUse::Wifi {
            if !matches!(credential.injection, UserCredentialInjectionConfig::Wifi)
                || !matches!(credential.source, UserCredentialSourceConfig::Vault { .. })
            {
                return Err(secret_error(
                    "credential_policy",
                    "Choose a Wi-Fi password from the Vault.".into(),
                ));
            }
        } else {
            let injection_ok = matches!(
                credential.injection,
                UserCredentialInjectionConfig::Env | UserCredentialInjectionConfig::File
            ) || binding.extra_targets.iter().any(|extra| extra == target);
            if !injection_ok {
                return Err(secret_error(
                    "credential_policy",
                    "this credential is not configured for workspace commands or files".into(),
                ));
            }
        }
        Ok(credential)
    }

    pub fn workspace_secret_input_for_target(
        &self,
        credential_id: &str,
        target: &crate::config::VaultUseTarget,
    ) -> Result<String, DaemonError> {
        self.resolve_secret(self.validate_workspace_secret_target(credential_id, target)?)
    }

    pub fn browser_vault_target(
        &self,
        credential_id: &str,
        url: &str,
    ) -> Result<crate::config::VaultUseTarget, DaemonError> {
        let origin = crate::config::vault_use::vault_origin(url)?;
        Ok(
            if matches!(
                self.credential(credential_id)?.injection,
                UserCredentialInjectionConfig::Totp(_)
            ) {
                crate::config::VaultUseTarget::Totp { origin }
            } else {
                crate::config::VaultUseTarget::Site { origin }
            },
        )
    }

    pub fn browser_secret_input(&self, credential_id: &str) -> Result<String, DaemonError> {
        let credential = self.credential(credential_id)?;
        if credential
            .metadata
            .as_ref()
            .is_some_and(|m| m.use_binding.is_some())
        {
            return Err(secret_error(
                "credential_policy",
                "a bound Vault entry needs an observed destination URL".into(),
            ));
        }
        self.ensure_use_allowed(credential, UserCredentialUse::Browser)?;
        if !matches!(
            credential.injection,
            UserCredentialInjectionConfig::Browser
                | UserCredentialInjectionConfig::Totp(_)
                | UserCredentialInjectionConfig::BackupCodes
        ) {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{credential_id}` is not configured for browser input"),
            ));
        }
        self.resolve_input_secret(credential)
    }

    pub fn computer_secret_input(&self, credential_id: &str) -> Result<String, DaemonError> {
        let credential = self.validate_computer_secret_input(credential_id)?;
        self.resolve_secret(credential)
    }

    pub fn validate_computer_secret_input(
        &self,
        credential_id: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Computer)?;
        if !matches!(
            credential.injection,
            UserCredentialInjectionConfig::Computer
        ) {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{credential_id}` is not configured for computer input"),
            ));
        }
        Ok(credential)
    }

    pub fn browser_secret_input_for_target_url(
        &self,
        credential_id: &str,
        target_url: &str,
    ) -> Result<String, DaemonError> {
        let credential =
            self.validate_browser_secret_input_for_target_url(credential_id, target_url)?;
        if credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .is_some_and(|binding| binding.value_kind == crate::config::VaultValueKind::SiteLogin)
        {
            let login = self.resolve_site_login(credential)?;
            return Ok(login.password().to_owned());
        }
        self.resolve_input_secret(credential)
    }

    /// Row 2989: validates that `credential_id` is a browser `SiteLogin` entry bound to `target_url`.
    /// Entries without a saved username refuse cleanly before Vault unlock and never fall back to the password.
    pub fn validate_browser_username_input_for_target_url(
        &self,
        credential_id: &str,
        target_url: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential =
            self.validate_browser_secret_input_for_target_url(credential_id, target_url)?;
        if !matches!(credential.injection, UserCredentialInjectionConfig::Browser) {
            return Err(secret_error(
                "credential_policy",
                "This Vault entry does not have a saved username.".into(),
            ));
        }
        let is_site_login = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .is_some_and(|binding| binding.value_kind == crate::config::VaultValueKind::SiteLogin);
        if !is_site_login {
            return Err(secret_error(
                "credential_policy",
                "This Vault entry does not have a saved username.".into(),
            ));
        }
        Ok(credential)
    }

    /// Row 2989: resolves a `SiteLogin` pair bound to `target_url` so callers can detect when
    /// username equals password and protect the filled value before browser insertion.
    pub fn browser_site_login_for_target_url(
        &self,
        credential_id: &str,
        target_url: &str,
    ) -> Result<crate::config::SiteLogin, DaemonError> {
        let credential =
            self.validate_browser_username_input_for_target_url(credential_id, target_url)?;
        self.resolve_site_login(credential)
    }

    /// Row 2989: resolves only the encrypted username for a `SiteLogin` entry bound to `target_url`.
    /// Entries without a saved username refuse cleanly and never fall back to the password.
    pub fn browser_username_input_for_target_url(
        &self,
        credential_id: &str,
        target_url: &str,
    ) -> Result<String, DaemonError> {
        let login = self.browser_site_login_for_target_url(credential_id, target_url)?;
        Ok(login.username().to_owned())
    }

    fn resolve_site_login(
        &self,
        credential: &UserCredentialConfig,
    ) -> Result<crate::config::SiteLogin, DaemonError> {
        let raw = Zeroizing::new(self.resolve_source(credential)?);
        crate::config::SiteLogin::parse(&raw)
    }

    pub fn validate_terminal_secret_input(
        &self,
        credential_id: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Pty)?;
        if !matches!(
            credential.injection,
            UserCredentialInjectionConfig::Pty
                | UserCredentialInjectionConfig::Totp(_)
                | UserCredentialInjectionConfig::BackupCodes
        ) {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{credential_id}` is not configured for terminal input"),
            ));
        }
        Ok(credential)
    }

    pub fn validate_browser_secret_input_for_target_url(
        &self,
        credential_id: &str,
        target_url: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Browser)?;
        let target = url::Url::parse(target_url).map_err(|error| {
            secret_error(
                "browser_secret_input",
                format!("invalid browser target url: {error}"),
            )
        })?;
        if let Some(binding) = credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
        {
            let origin = crate::config::vault_use::vault_origin(target.as_str())?;
            if matches!(credential.injection, UserCredentialInjectionConfig::Totp(_)) {
                binding.require(&crate::config::VaultUseTarget::Totp { origin })?;
            } else if binding.value_kind == crate::config::VaultValueKind::PaymentCard {
                binding.require(&crate::config::VaultUseTarget::Site { origin })?;
            } else {
                let primary_browser = matches!(
                    &binding.target,
                    crate::config::VaultUseTarget::Site { origin: bound } if bound == &origin
                ) && matches!(
                    credential.injection,
                    UserCredentialInjectionConfig::Browser
                        | UserCredentialInjectionConfig::BackupCodes
                );
                let extra_browser = binding.extra_targets.iter().any(|extra| {
                    matches!(
                        extra,
                        crate::config::VaultUseTarget::Site { origin: bound } if bound == &origin
                    )
                });
                if !(primary_browser || extra_browser) {
                    return Err(secret_error(
                        "credential_policy",
                        VaultKind::refusal_for(credential, UserCredentialUse::Browser)
                            .unwrap_or_else(|| {
                                "this Vault entry was created for a different use; add a site use with `vault uses add` via chariox.room.run_command (see chariox.commands.docs) or create a separate entry for this destination".into()
                            }),
                    ));
                }
            }
            return Ok(credential);
        }
        if !matches!(
            credential.injection,
            UserCredentialInjectionConfig::Browser
                | UserCredentialInjectionConfig::Totp(_)
                | UserCredentialInjectionConfig::BackupCodes
        ) {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{credential_id}` is not configured for browser input"),
            ));
        }
        self.ensure_host_allowed(credential, &target)?;
        Ok(credential)
    }

    pub fn resolve_connector_secret(
        &self,
        credential_id: &str,
    ) -> Result<(UserCredentialConfig, String), DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Connector)?;
        let secret = self.resolve_secret(credential)?;
        Ok((credential.clone(), secret))
    }

    pub fn resolve_mcp_secret(&self, credential_id: &str) -> Result<String, DaemonError> {
        let credential = self.credential(credential_id)?;
        if credential
            .metadata
            .as_ref()
            .is_some_and(|metadata| metadata.use_binding.is_some())
        {
            return Err(secret_error(
                "credential_policy",
                "a bound MCP credential needs an observed HTTP destination".into(),
            ));
        }
        self.ensure_use_allowed(credential, UserCredentialUse::Mcp)?;
        self.resolve_secret(credential)
    }

    pub fn resolve_http_mcp_secret(
        &self,
        credential_id: &str,
        url: &str,
    ) -> Result<String, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Mcp)?;
        let target = url::Url::parse(url)
            .map_err(|_| secret_error("credential_policy", "invalid MCP endpoint URL".into()))?;
        self.ensure_host_allowed(credential, &target)?;
        self.resolve_secret(credential)
    }

    pub fn provider_secret_input(
        &self,
        credential_id: &str,
    ) -> Result<Zeroizing<String>, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Provider)?;
        if !matches!(
            credential.injection,
            UserCredentialInjectionConfig::Provider
        ) {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{credential_id}` is not configured for provider launch"),
            ));
        }
        self.resolve_secret(credential).map(Zeroizing::new)
    }

    /// The checks before a Vault entry's value is typed into a provider's own
    /// login: a secret bound to exactly this site, for browser or HTTP use. Nothing
    /// else is a source, so no other Vault use widens.
    pub fn validate_provider_login_secret(
        &self,
        credential_id: &str,
        origin: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self
            .credential(credential_id)
            .map_err(|_| DaemonError::ProviderLoginVaultEntryUnavailable)?;
        let binding = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .ok_or_else(|| {
                secret_error(
                    "credential_policy",
                    format!(
                        "this Vault entry has no declared use; create it for the site {origin}"
                    ),
                )
            })?;
        let bound_origin_matches = binding.all_targets().any(|t| {
            matches!(
                t,
                crate::config::VaultUseTarget::Site { origin: bound }
                    | crate::config::VaultUseTarget::HttpHeader { origin: bound, .. }
                    if bound == origin
            )
        });
        if !bound_origin_matches || binding.value_kind != crate::config::VaultValueKind::Secret {
            return Err(secret_error(
                "credential_policy",
                format!(
                    "this sign-in takes a Vault entry bound to the site {origin}; pick or create that one"
                ),
            ));
        }
        // A person's entry allows Browser use; one `copy_for_use` made for the site allows Http.
        // Either was declared for this exact site, so either may sign in to it.
        self.ensure_use_allowed(credential, UserCredentialUse::Browser)
            .or_else(|_| self.ensure_use_allowed(credential, UserCredentialUse::Http))
            .map_err(|_| {
                secret_error(
                    "credential_policy",
                    format!("this Vault entry may not be used to sign in to {origin}"),
                )
            })?;
        Ok(credential)
    }

    pub fn provider_login_secret_input(
        &self,
        credential_id: &str,
        origin: &str,
    ) -> Result<Zeroizing<String>, DaemonError> {
        let credential = self.validate_provider_login_secret(credential_id, origin)?;
        let UserCredentialSourceConfig::Vault { key } = &credential.source else {
            return self.resolve_secret(credential).map(Zeroizing::new);
        };
        // An entry can still be listed when its value has been deleted or replaced.
        validate_vault_key(key)?;
        self.vault_store
            .find_secret(self.vault_service_name()?, key.trim())?
            .map(Zeroizing::new)
            .ok_or(DaemonError::ProviderLoginVaultEntryUnavailable)
    }

    pub fn credential_vault_key(&self, credential_id: &str) -> Result<Option<&str>, DaemonError> {
        Ok(match &self.credential(credential_id)?.source {
            UserCredentialSourceConfig::Vault { key } => Some(key.as_str()),
            _ => None,
        })
    }

    /// A kernel speech request resolves its owner-scoped handle just for this request.
    /// Do not populate or consult the process cache: relocking/deleting a Vault entry applies immediately.
    pub fn vault_secret_for_dictation(
        &self,
        key: &str,
    ) -> Result<Option<Zeroizing<String>>, DaemonError> {
        validate_vault_key(key)?;
        self.vault_store
            .find_secret(self.vault_service_name()?, key)
            .map(|value| value.map(Zeroizing::new))
    }

    /// Reads an optional Vault-held secret for an explicit owner-started cross-kernel copy.
    /// Never touches the process cache or env.
    pub fn vault_secret_for_owner_copy(
        &self,
        key: &str,
    ) -> Result<Option<Zeroizing<String>>, DaemonError> {
        validate_vault_key(key)?;
        self.vault_store
            .find_secret(self.vault_service_name()?, key)
            .map(|value| value.map(Zeroizing::new))
    }

    /// Reads an optional Vault-held OAuth client registration payload
    /// (`oauth-client-<provider_id>`). Never touches the process cache or env.
    ///
    /// Checks the direct Vault key first. When absent, falls back to a registered
    /// Vault-backed credential whose id or trimmed description matches `key` (for
    /// example, an entry created via `Vault -> New secret`, which receives a
    /// generated `owner-...` id and stores the user-given name in `description`).
    /// Multiple matches within the winning tier are refused instead of guessing.
    pub fn vault_secret_for_oauth_client(
        &self,
        key: &str,
    ) -> Result<Option<Zeroizing<String>>, DaemonError> {
        validate_vault_key(key)?;
        let service = self.vault_service_name()?;
        if let Some(value) = self.vault_store.find_secret(service, key)? {
            return Ok(Some(Zeroizing::new(value)));
        }
        let Some(matched_key) = self.resolve_oauth_client_vault_key(key)? else {
            return Ok(None);
        };
        validate_vault_key(matched_key)?;
        self.vault_store
            .find_secret(service, matched_key)
            .map(|value| value.map(Zeroizing::new))
    }

    fn resolve_oauth_client_vault_key<'a>(
        &'a self,
        key: &str,
    ) -> Result<Option<&'a str>, DaemonError> {
        let pick_unique = |matches: Vec<&'a str>| -> Result<Option<&'a str>, DaemonError> {
            match matches.as_slice() {
                [] => Ok(None),
                [only] => Ok(Some(*only)),
                _ => Err(secret_error(
                    "oauth_client_lookup",
                    format!(
                        "multiple Vault entries match `{key}`; remove duplicates so one entry is unambiguous"
                    ),
                )),
            }
        };
        let vault_entries = || {
            self.credentials
                .iter()
                .filter_map(|credential| match &credential.source {
                    UserCredentialSourceConfig::Vault { key: entry_key } if entry_key != key => {
                        Some((credential, entry_key.as_str()))
                    }
                    _ => None,
                })
        };

        let by_id: Vec<&str> = vault_entries()
            .filter(|(credential, _)| credential.id == key)
            .map(|(_, entry_key)| entry_key)
            .collect();
        if let Some(found) = pick_unique(by_id)? {
            return Ok(Some(found));
        }

        let by_exact_description: Vec<&str> = vault_entries()
            .filter(|(credential, _)| credential.description.as_deref().map(str::trim) == Some(key))
            .map(|(_, entry_key)| entry_key)
            .collect();
        if let Some(found) = pick_unique(by_exact_description)? {
            return Ok(Some(found));
        }

        let by_ci_description: Vec<&str> = vault_entries()
            .filter(|(credential, _)| {
                credential
                    .description
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|desc| desc.eq_ignore_ascii_case(key))
            })
            .map(|(_, entry_key)| entry_key)
            .collect();
        pick_unique(by_ci_description)
    }

    /// Internal signing only. Neither the key nor a Vault handle is returned to a client.
    pub fn app_dev_signing_key(
        &self,
        kernel_id: &str,
    ) -> Result<ed25519_dalek::SigningKey, DaemonError> {
        static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = CREATE.lock().map_err(|_| {
            secret_error("app_dev_identity", "Dev identity lock unavailable".into())
        })?;
        let service = self.vault_service_name()?;
        use sha2::Digest as _;
        let name = format!(
            "app-dev-signing-key-{:x}",
            sha2::Sha256::digest(kernel_id.as_bytes())
        );
        use base64::Engine as _;
        let value = match self.vault_store.find_secret(service, &name)? {
            Some(value) => zeroize::Zeroizing::new(value),
            None => {
                use rand::RngCore as _;
                let mut bytes = zeroize::Zeroizing::new([0u8; 32]);
                rand::rngs::OsRng.fill_bytes(bytes.as_mut());
                let value = zeroize::Zeroizing::new(
                    base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()),
                );
                self.vault_store.set_secret(service, &name, &value)?;
                value
            }
        };
        let bytes = zeroize::Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(value.as_bytes())
                .map_err(|_| {
                    secret_error(
                        "app_dev_identity",
                        "Stored dev identity is invalid; restore the kernel Vault".into(),
                    )
                })?,
        );
        let key: &[u8; 32] = bytes.as_slice().try_into().map_err(|_| {
            secret_error(
                "app_dev_identity",
                "Stored dev identity is invalid; restore the kernel Vault".into(),
            )
        })?;
        Ok(ed25519_dalek::SigningKey::from_bytes(key))
    }

    pub fn set_vault_secret(&self, key: &str, value: &str) -> Result<(), DaemonError> {
        validate_vault_key(key)?;
        if value.is_empty() {
            return Err(secret_error(
                "credential_vault",
                "credential value must not be empty".to_string(),
            ));
        }
        let service = self.vault_service_name()?;
        let key = key.trim();
        self.vault_store.set_secret(service, key, value)?;
        cache_vault_secret(self.vault_cache_key(key)?, value)?;
        Ok(())
    }

    pub fn delete_vault_secret(&self, key: &str) -> Result<(), DaemonError> {
        validate_vault_key(key)?;
        let service = self.vault_service_name()?;
        let key = key.trim();
        self.vault_store.delete_secret(service, key)?;
        forget_cached_vault_secret(self.vault_cache_key(key)?)?;
        Ok(())
    }

    /// Whether the Vault holds a value under `key`, whatever handle (if any) names it.
    pub fn vault_slot_holds_value(&self, key: &str) -> Result<bool, DaemonError> {
        validate_vault_key(key)?;
        Ok(self
            .vault_store
            .find_secret(self.vault_service_name()?, key.trim())?
            .is_some())
    }

    pub fn upsert_vault_backed_credential_with_secret(
        &self,
        registry: &CharioxCredentialRegistry,
        mut credential: UserCredentialConfig,
        secret: &str,
        overwrite: bool,
    ) -> Result<VaultCredentialUpsertResult, DaemonError> {
        let vault_key = match &credential.source {
            UserCredentialSourceConfig::Vault { key } => key.trim().to_string(),
            UserCredentialSourceConfig::Env { .. } | UserCredentialSourceConfig::File { .. } => {
                return Err(secret_error(
                    "credential_vault_upsert",
                    "runtime-created credentials must use a vault source".to_string(),
                ));
            }
        };
        validate_vault_key(&vault_key)?;
        let existing_entry = registry.get(&credential.id)?;
        if !overwrite && existing_entry.is_some() {
            return Err(secret_error(
                "credential_vault_upsert",
                format!(
                    "credential `{}` already exists; pass overwrite=true to replace it",
                    credential.id
                ),
            ));
        }
        let service = self.vault_service_name()?;
        let cache_key = self.vault_cache_key(&vault_key)?;
        let previous_secret = self
            .vault_store
            .find_secret(service, &vault_key)?
            .map(Zeroizing::new);

        // Row 2989: when a password-only update arrives for an existing same-site SiteLogin
        // entry, preserve the saved encrypted username and replace only the password.
        let preserved_login = if let Some(prev) = existing_entry.as_ref() {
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
                        && prev.injection == UserCredentialInjectionConfig::Browser
                        && credential.injection == UserCredentialInjectionConfig::Browser
                        && prev.allowed_uses == [UserCredentialUse::Browser]
                        && credential.allowed_uses == [UserCredentialUse::Browser]
            );
            if same_site_password_only {
                let prev_value = previous_secret.as_deref().ok_or_else(|| {
                    secret_error(
                        "credential_vault_upsert",
                        "This site login entry has no saved value; save username and password together.".into(),
                    )
                })?;
                let existing_login = crate::config::SiteLogin::parse(prev_value)?;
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
        };

        let incoming_secret = preserved_login
            .as_deref()
            .map(String::as_str)
            .unwrap_or(secret);
        let (credential, secret) = normalize_vault_credential_input(credential, incoming_secret)?;
        let secret = secret.as_str();
        crate::credential::validate_credential_registration(&credential)?;
        registry.validate_upsert(&credential)?;

        crate::config::validate_credentials(std::slice::from_ref(&credential))?;
        let _ = registry.path_for(&credential.id)?;
        serde_yaml::to_string(&credential).map_err(|error| DaemonError::LocalTransport {
            operation: "credential_vault_upsert",
            message: format!(
                "failed to serialize credential `{}` before vault write: {error}",
                credential.id
            ),
        })?;

        self.set_vault_secret(&vault_key, secret)?;
        match registry.upsert(credential.clone()) {
            Ok((_credential, path)) => Ok(VaultCredentialUpsertResult {
                has_username: crate::config::vault_kind::VaultKind::is_site_login(&credential),
                credential_id: credential.id,
                vault_key,
                stored: true,
                metadata_path: path,
            }),
            Err(error) => {
                let rollback = if let Some(previous_secret) = previous_secret {
                    self.vault_store
                        .set_secret(service, &vault_key, previous_secret.as_str())
                        .and_then(|_| cache_vault_secret(cache_key, previous_secret.as_str()))
                } else {
                    self.delete_vault_secret(&vault_key)
                };
                if rollback.is_err() {
                    let _ = forget_cached_vault_secret(self.vault_cache_key(&vault_key)?);
                    return Err(secret_error(
                        "credential_vault_upsert",
                        format!("{error}; Vault rollback failed; recovery required"),
                    ));
                }
                Err(error)
            }
        }
    }

    /// S2's env/stdin executor uses this after its normal elevation and target checks.
    pub fn environment_secret_input(&self, credential_id: &str) -> Result<String, DaemonError> {
        let credential = self.validate_environment_secret_input(credential_id)?;
        self.resolve_input_secret(credential)
    }

    pub fn validate_environment_secret_input(
        &self,
        credential_id: &str,
    ) -> Result<&UserCredentialConfig, DaemonError> {
        let credential = self.credential(credential_id)?;
        self.ensure_use_allowed(credential, UserCredentialUse::Env)?;
        Ok(credential)
    }

    fn resolve_input_secret(
        &self,
        credential: &UserCredentialConfig,
    ) -> Result<String, DaemonError> {
        match &credential.injection {
            UserCredentialInjectionConfig::Totp(config) => {
                let seed = Zeroizing::new(self.resolve_secret(credential)?);
                totp::code(&seed, config, crate::session::unix_epoch_ms() / 1000)
            }
            UserCredentialInjectionConfig::BackupCodes => {
                let UserCredentialSourceConfig::Vault { key } = &credential.source else {
                    return Err(secret_error(
                        "credential_backup_codes",
                        "backup codes require a Vault source".into(),
                    ));
                };
                backup_codes::take(self, key)
            }
            _ => self.resolve_secret(credential),
        }
    }

    pub fn credential(&self, id: &str) -> Result<&UserCredentialConfig, DaemonError> {
        self.credentials
            .iter()
            .find(|credential| credential.id == id)
            .ok_or_else(|| secret_error("credential_lookup", format!("unknown credential `{id}`")))
    }

    /// The registered entry and the revision of its saved payment-card value now.
    pub fn vault_card_revision(
        &self,
        id: &str,
    ) -> Result<(&UserCredentialConfig, VaultCardRevision), DaemonError> {
        let credential = self.credential(id)?;
        let binding = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .filter(|binding| binding.value_kind == crate::config::VaultValueKind::PaymentCard)
            .ok_or_else(|| {
                secret_error(
                    "vault_card_revision",
                    format!("credential `{id}` is not a payment card"),
                )
            })?;
        let value = Zeroizing::new(self.resolve_source(credential)?);
        Ok((credential, VaultCardRevision::of(binding, &value)?))
    }

    fn resolve_secret(&self, credential: &UserCredentialConfig) -> Result<String, DaemonError> {
        if credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .is_some_and(|binding| binding.value_kind == crate::config::VaultValueKind::SiteLogin)
        {
            return Err(secret_error(
                "credential_policy",
                "This Vault entry is a site sign-in and can only be filled in the Browser for its site."
                    .into(),
            ));
        }
        let Some(approval) = self.card_approval(credential)? else {
            return self.resolve_source(credential);
        };
        let mut value = Zeroizing::new(self.resolve_source(credential)?);
        // The value read now must be the card the owner approved.
        if approval.card_revision != Some(VaultCardRevision::of(&approval.binding, &value)?) {
            return Err(secret_error(
                "vault_card_approval",
                "this payment card was replaced after the owner approved it; nothing was filled. Fill again to ask the owner".into(),
            ));
        }
        let Some(field) = Self::approved_card_field(credential, approval)? else {
            return Ok(std::mem::take(&mut *value));
        };
        let card = crate::config::PaymentCard::parse(&value, crate::session::unix_epoch_ms())
            .map_err(|_| {
                secret_error(
                    "vault_card",
                    "this payment card has expired or its saved details are incomplete; the owner can replace it".into(),
                )
            })?;
        card.field(field)
            .map(|text| text.to_string())
            .ok_or_else(|| {
                secret_error(
                    "vault_card",
                    "this payment card was saved without a name; type the name on the card instead"
                        .into(),
                )
            })
    }

    /// A card value needs the owner's approval for this operation.
    fn card_approval(
        &self,
        credential: &UserCredentialConfig,
    ) -> Result<Option<&VaultUseApproval>, DaemonError> {
        let Some(binding) = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .filter(|binding| binding.value_kind == crate::config::VaultValueKind::PaymentCard)
        else {
            return Ok(None);
        };
        self.vault_use_approval
            .as_ref()
            .filter(|approval| {
                approval.credential_id == credential.id && &approval.binding == binding
            })
            .map(Some)
            .ok_or_else(|| {
                secret_error(
                    "vault_card_approval",
                    "payment card use requires the owner's approval for this operation".into(),
                )
            })
    }

    /// A structured card yields only the one field its approval names.
    fn approved_card_field(
        credential: &UserCredentialConfig,
        approval: &VaultUseApproval,
    ) -> Result<Option<crate::config::PaymentCardField>, DaemonError> {
        let structured = credential
            .metadata
            .as_ref()
            .is_some_and(|metadata| metadata.payment_card.is_some());
        match (structured, approval.card_field) {
            (true, Some(field)) => Ok(Some(field)),
            (false, None) => Ok(None),
            _ => Err(secret_error(
                "vault_card_field",
                "fill a saved card one checkout field at a time with card_field".into(),
            )),
        }
    }

    fn resolve_source(&self, credential: &UserCredentialConfig) -> Result<String, DaemonError> {
        match &credential.source {
            UserCredentialSourceConfig::Env { name } => std::env::var(name).map_err(|_| {
                secret_error(
                    "credential_resolve",
                    format!("credential `{}` env `{name}` is not set", credential.id),
                )
            }),
            UserCredentialSourceConfig::File { path } => {
                let path = expand_user_path(path);
                fs::read_to_string(&path)
                    .map(|value| value.trim_end().to_string())
                    .map_err(|error| {
                        secret_error(
                            "credential_resolve",
                            format!(
                                "failed to read credential `{}` file `{}`: {error}",
                                credential.id,
                                path.display()
                            ),
                        )
                    })
            }
            UserCredentialSourceConfig::Vault { key } => {
                validate_vault_key(key)?;
                let service = self.vault_service_name()?;
                let key = key.trim();
                self.ensure_vault_cache_available()?;
                if let Some(secret) = cached_vault_secret(self.vault_cache_key(key)?)? {
                    return Ok(secret);
                }
                let secret = self.vault_store.get_secret(service, key).map_err(|error| {
                    secret_error(
                        "credential_resolve",
                        format!(
                            "failed to resolve credential `{}` from vault key `{}`: {error}",
                            credential.id, key
                        ),
                    )
                })?;
                cache_vault_secret(self.vault_cache_key(key)?, &secret)?;
                Ok(secret)
            }
        }
    }

    fn vault_service_name(&self) -> Result<&str, DaemonError> {
        let service = self.vault_service.trim();
        if service.is_empty() {
            return Err(secret_error(
                "credential_vault",
                "credential vault service must not be empty".to_string(),
            ));
        }
        Ok(service)
    }

    fn ensure_vault_cache_available(&self) -> Result<(), DaemonError> {
        if self.vault_backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(());
        }
        let status = chariox_encrypted_vault_status(&self.vault_path)?;
        if status.unlocked {
            return Ok(());
        }
        clear_vault_secret_process_cache()?;
        Err(DaemonError::LocalTransport {
            operation: "credential_vault_locked",
            message: "Chariox vault is locked".to_string(),
        })
    }

    pub fn vault_cache_key(&self, key: &str) -> Result<VaultSecretCacheKey, DaemonError> {
        Ok(VaultSecretCacheKey {
            backend: match self.vault_backend {
                crate::config::CredentialVaultBackend::CharioxEncrypted => "chariox_encrypted",
                crate::config::CredentialVaultBackend::ProcessMemory => "process_memory",
            }
            .to_string(),
            path: expand_user_path(&self.vault_path)
                .to_string_lossy()
                .to_string(),
            service: self.vault_service_name()?.to_string(),
            key: key.trim().to_string(),
        })
    }

    fn ensure_use_allowed(
        &self,
        credential: &UserCredentialConfig,
        requested: UserCredentialUse,
    ) -> Result<(), DaemonError> {
        if let Some(binding) = credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
        {
            use crate::config::VaultUseTarget;
            let allowed_by_binding = match requested {
                UserCredentialUse::Browser => {
                    (matches!(binding.target, VaultUseTarget::Site { .. })
                        && matches!(
                            credential.injection,
                            UserCredentialInjectionConfig::Browser
                                | UserCredentialInjectionConfig::BackupCodes
                        ))
                        || matches!(
                            binding.target,
                            VaultUseTarget::Totp { .. } | VaultUseTarget::AnySite
                        )
                        || binding
                            .extra_targets
                            .iter()
                            .any(|t| matches!(t, VaultUseTarget::Site { .. }))
                }
                UserCredentialUse::Http => {
                    (matches!(binding.target, VaultUseTarget::Site { .. })
                        && is_http_injection(&credential.injection))
                        || binding
                            .all_targets()
                            .any(|t| matches!(t, VaultUseTarget::HttpHeader { .. }))
                }
                UserCredentialUse::Mcp => matches!(binding.target, VaultUseTarget::Site { .. }),
                UserCredentialUse::Env => binding.all_targets().any(|t| {
                    matches!(
                        t,
                        VaultUseTarget::CommandEnvironment { .. }
                            | VaultUseTarget::CommandStdin { .. }
                            | VaultUseTarget::MachineLogin { .. }
                    )
                }),
                UserCredentialUse::File => binding
                    .all_targets()
                    .any(|t| matches!(t, VaultUseTarget::File { .. })),
                UserCredentialUse::Wifi => binding
                    .all_targets()
                    .any(|t| matches!(t, VaultUseTarget::Wifi { .. })),
                UserCredentialUse::Connector => {
                    matches!(
                        VaultKind::of(credential),
                        Some(VaultKind::Password | VaultKind::ApiKey)
                    ) && binding
                        .all_targets()
                        .any(|t| matches!(t, VaultUseTarget::Site { .. }))
                }
                _ => false,
            };
            if !allowed_by_binding {
                return Err(secret_error(
                    "credential_policy",
                    VaultKind::refusal_for(credential, requested).unwrap_or_else(|| {
                        let requested_label = match requested {
                            UserCredentialUse::Browser => "browser fill",
                            UserCredentialUse::Http => "HTTP requests",
                            UserCredentialUse::Env => "a command environment or stdin",
                            UserCredentialUse::File => "a workspace file",
                            UserCredentialUse::Wifi => "joining Wi-Fi",
                            UserCredentialUse::Mcp => "MCP requests",
                            UserCredentialUse::Connector => "connector use",
                            UserCredentialUse::Provider => "provider authentication",
                            UserCredentialUse::Pty => "terminal input",
                            UserCredentialUse::Computer => "computer use",
                        };
                        format!(
                            "this Vault entry was created for a different use (bound to {}, requested {requested_label})",
                            binding.target.summary(),
                        )
                    }),
                ));
            }
            if requested == UserCredentialUse::Connector {
                return Ok(());
            }
        }
        if credential.allowed_uses.is_empty() || credential.allowed_uses.contains(&requested) {
            return Ok(());
        }
        Err(secret_error(
            "credential_policy",
            VaultKind::refusal_for(credential, requested).unwrap_or_else(|| {
                format!(
                    "credential `{}` is not allowed for {:?}",
                    credential.id, requested
                )
            }),
        ))
    }

    pub fn ensure_host_allowed(
        &self,
        credential: &UserCredentialConfig,
        target: &url::Url,
    ) -> Result<(), DaemonError> {
        if let Some(binding) = credential
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref())
        {
            return binding.require(&self.browser_vault_target(&credential.id, target.as_str())?);
        }
        // MP-08/MP-10/MP-11 A06: generated credentials authorize one exact
        // origin, including scheme and effective port. Legacy host-only generated
        // entries fail closed; the owner can regenerate for the intended origin.
        // VAUDIT S3: a value captured from a page for browser use lists the
        // exact origins where it may be filled.
        let kind = credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.created_by_kind.as_deref());
        let requested_origin = target.origin().ascii_serialization();
        if matches!(kind, Some("vault_generate" | "agent_auth")) {
            return if credential.allowed_hosts == [requested_origin.as_str()] {
                Ok(())
            } else {
                let bound = if credential.allowed_hosts.is_empty() {
                    "none".to_string()
                } else {
                    credential.allowed_hosts.join(", ")
                };
                Err(secret_error(
                    "credential_policy",
                    format!(
                        "credential `{}` is not allowed for this origin (bound to {bound}, requested {requested_origin})",
                        credential.id,
                    ),
                ))
            };
        }
        if kind == Some("vault_capture")
            && matches!(credential.injection, UserCredentialInjectionConfig::Browser)
        {
            return if credential.allowed_hosts.contains(&requested_origin) {
                Ok(())
            } else {
                Err(secret_error(
                    "credential_policy",
                    format!(
                        "credential `{}` may only be filled on {} (requested {requested_origin})",
                        credential.id,
                        credential.allowed_hosts.join(", ")
                    ),
                ))
            };
        }
        if credential.allowed_hosts.is_empty() {
            return Ok(());
        }
        let Some(host) = target.host_str() else {
            return Err(secret_error(
                "credential_policy",
                format!("credential `{}` target has no host", credential.id),
            ));
        };
        let host_with_port = match target.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        // The URL parser drops a scheme's default port, so an entry that names it
        // (`api.example.com:443`) is compared with the effective port as well.
        let host_with_effective_port = target
            .port_or_known_default()
            .map(|port| format!("{host}:{port}"));
        if credential.allowed_hosts.iter().any(|allowed| {
            allowed == host
                || allowed == &host_with_port
                || Some(allowed) == host_with_effective_port.as_ref()
        }) {
            return Ok(());
        }
        Err(secret_error(
            "credential_policy",
            format!(
                "credential `{}` is not allowed for host `{host_with_port}` (bound to {}, requested {requested_origin})",
                credential.id,
                credential.allowed_hosts.join(", "),
            ),
        ))
    }
}

impl From<&crate::config::UserCredentialMetadataConfig> for CredentialHandleMetadataView {
    fn from(metadata: &crate::config::UserCredentialMetadataConfig) -> Self {
        Self {
            use_binding: metadata.use_binding.clone(),
            created_by_kind: metadata.created_by_kind.clone(),
            created_by_id: metadata.created_by_id.clone(),
            session_id: metadata.session_id.clone(),
            provider: metadata.provider.clone(),
            created_at_ms: metadata.created_at_ms,
            updated_at_ms: metadata.updated_at_ms,
            has_username: metadata.use_binding.as_ref().is_some_and(|binding| {
                binding.value_kind == crate::config::VaultValueKind::SiteLogin
            }),
        }
    }
}

pub fn secret_like_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_TOKEN")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PASS")
        || upper.ends_with("_API_KEY")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.ends_with("_ACCESS_KEY")
        || matches!(
            upper.as_str(),
            "TOKEN"
                | "SECRET"
                | "PASSWORD"
                | "API_KEY"
                | "PRIVATE_KEY"
                | "ACCESS_KEY"
                | "GITHUB_TOKEN"
                | "GH_TOKEN"
                | "OPENAI_API_KEY"
                | "ANTHROPIC_API_KEY"
        )
}

fn default_http_method() -> String {
    "GET".to_string()
}

fn default_http_timeout_ms() -> u64 {
    30_000
}

fn default_http_max_response_bytes() -> u64 {
    1_048_576
}

fn request_body(
    body_text: Option<String>,
    body_json: Option<serde_json::Value>,
) -> Result<Option<String>, DaemonError> {
    match (body_text, body_json) {
        (Some(text), None) => Ok(Some(text)),
        (None, Some(json)) => serde_json::to_string(&json).map(Some).map_err(|error| {
            secret_error(
                "http_request_with_credential",
                format!("failed to encode JSON request body: {error}"),
            )
        }),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(secret_error(
            "http_request_with_credential",
            "body_text and body_json are mutually exclusive".to_string(),
        )),
    }
}

fn sha256_hex(value: &str) -> String {
    hex_bytes(&Sha256::digest(value.as_bytes()))
}

pub fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// See `totp::locate`: the setup key inside the text a page element shows.
pub fn locate_totp_key(text: &str) -> Option<Zeroizing<String>> {
    totp::locate(text)
}

pub fn normalize_vault_credential_input(
    mut credential: UserCredentialConfig,
    value: &str,
) -> Result<(UserCredentialConfig, Zeroizing<String>), DaemonError> {
    if credential
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.use_binding.as_ref())
        .is_some_and(|binding| binding.value_kind == crate::config::VaultValueKind::SiteLogin)
    {
        let login = crate::config::SiteLogin::parse(value)?;
        return Ok((credential, login.canonical()));
    }
    let value = match &credential.injection {
        UserCredentialInjectionConfig::Totp(config) => {
            let (seed, config) = totp::normalize(value, config)?;
            credential.injection = UserCredentialInjectionConfig::Totp(config);
            seed
        }
        UserCredentialInjectionConfig::BackupCodes => backup_codes::normalize(value)?,
        _ => Zeroizing::new(value.to_string()),
    };
    Ok((credential, value))
}

fn is_http_injection(injection: &UserCredentialInjectionConfig) -> bool {
    matches!(
        injection,
        UserCredentialInjectionConfig::Header { .. }
            | UserCredentialInjectionConfig::Query { .. }
            | UserCredentialInjectionConfig::Basic { .. }
            | UserCredentialInjectionConfig::Hmac { .. }
    )
}

fn injection_kind(injection: &UserCredentialInjectionConfig) -> &'static str {
    match injection {
        UserCredentialInjectionConfig::Header { .. } => "header",
        UserCredentialInjectionConfig::Query { .. } => "query",
        UserCredentialInjectionConfig::Basic { .. } => "basic",
        UserCredentialInjectionConfig::Hmac { .. } => "hmac",
        UserCredentialInjectionConfig::Pty => "pty",
        UserCredentialInjectionConfig::Env => "env",
        UserCredentialInjectionConfig::File => "file",
        UserCredentialInjectionConfig::Wifi => "wifi",
        UserCredentialInjectionConfig::Browser => "browser",
        UserCredentialInjectionConfig::Computer => "computer",
        UserCredentialInjectionConfig::Provider => "provider",
        UserCredentialInjectionConfig::Totp(_) => "totp",
        UserCredentialInjectionConfig::BackupCodes => "backup_codes",
    }
}

fn expand_user_path(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

pub const VAULT_ACTIVITY_KEY: &str = "chariox-vault-activity";

fn validate_vault_key(key: &str) -> Result<(), DaemonError> {
    if key.trim() == VAULT_ACTIVITY_KEY {
        return Err(secret_error(
            "credential_vault",
            "Vault Activity is not a credential value.".into(),
        ));
    }
    if key.trim().is_empty() {
        return Err(secret_error(
            "credential_vault",
            "credential key must not be empty".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VaultSecretCacheKey {
    backend: String,
    path: String,
    service: String,
    key: String,
}

pub fn cached_vault_secret(cache_key: VaultSecretCacheKey) -> Result<Option<String>, DaemonError> {
    Ok(vault_secret_process_cache()
        .lock()
        .map_err(|error| {
            secret_error("credential_vault", format!("vault cache poisoned: {error}"))
        })?
        .get(&cache_key)
        .map(|value| value.to_string()))
}

fn cache_vault_secret(cache_key: VaultSecretCacheKey, value: &str) -> Result<(), DaemonError> {
    vault_secret_process_cache()
        .lock()
        .map_err(|error| {
            secret_error("credential_vault", format!("vault cache poisoned: {error}"))
        })?
        .insert(cache_key, Zeroizing::new(value.to_string()));
    Ok(())
}

fn forget_cached_vault_secret(cache_key: VaultSecretCacheKey) -> Result<(), DaemonError> {
    vault_secret_process_cache()
        .lock()
        .map_err(|error| {
            secret_error("credential_vault", format!("vault cache poisoned: {error}"))
        })?
        .remove(&cache_key);
    Ok(())
}

/// A provider can echo a Vault credential without the variable name or a token prefix.
pub fn redact_cached_vault_values(text: &str) -> std::borrow::Cow<'_, str> {
    let Ok(cache) = vault_secret_process_cache().lock() else {
        return "[redacted]".into();
    };
    let mut values: Vec<_> = cache
        .values()
        .map(|value| value.as_str())
        .filter(|value| !value.is_empty() && text.contains(value))
        .collect();
    values.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
    let mut text = std::borrow::Cow::Borrowed(text);
    for value in values {
        if text.contains(value) {
            text = text.replace(value, "[redacted]").into();
        }
    }
    text
}

pub fn clear_vault_secret_process_cache() -> Result<(), DaemonError> {
    vault_secret_process_cache()
        .lock()
        .map_err(|error| {
            secret_error("credential_vault", format!("vault cache poisoned: {error}"))
        })?
        .clear();
    Ok(())
}

fn vault_secret_process_cache() -> &'static Mutex<BTreeMap<VaultSecretCacheKey, Zeroizing<String>>>
{
    static CACHE: OnceLock<Mutex<BTreeMap<VaultSecretCacheKey, Zeroizing<String>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn secret_error(operation: &'static str, message: String) -> DaemonError {
    DaemonError::LocalTransport { operation, message }
}

fn normalize_vault_account_slug(value: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in value.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(lower);
        } else if !slug.is_empty() {
            pending_dash = true;
        }
    }
    slug.truncate(32);
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

fn normalize_tcp_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn is_mail_tcp_port(port: u16) -> bool {
    matches!(port, 143 | 465 | 587 | 993 | 2525)
}

fn pattern_host(pattern: &str) -> String {
    let raw = pattern.trim();
    if let Ok(url) = url::Url::parse(raw) {
        if let Some(url_host) = url.host_str() {
            return normalize_tcp_host(url_host);
        }
    }
    normalize_tcp_host(raw)
}

/// Registrable domain (eTLD+1) for DNS hostnames; returns `None` for IP literals,
/// `localhost`, single-label names, or bare public suffixes so those stay exact-only.
pub fn registrable_domain(host: &str) -> Option<String> {
    let normalized = normalize_tcp_host(host);
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    let labels: Vec<&str> = normalized.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| label.is_empty()) {
        return None;
    }
    let last2 = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    const TWO_LABEL_PUBLIC_SUFFIXES: &[&str] = &[
        "ac.uk",
        "co.il",
        "co.in",
        "co.jp",
        "co.kr",
        "co.nz",
        "co.uk",
        "co.za",
        "com.ar",
        "com.au",
        "com.br",
        "com.cn",
        "com.es",
        "com.hk",
        "com.mx",
        "com.pl",
        "com.sg",
        "com.tr",
        "com.tw",
        "com.ua",
        "edu.au",
        "edu.cn",
        "gov.au",
        "gov.uk",
        "ne.jp",
        "net.au",
        "nom.es",
        "or.jp",
        "org.au",
        "org.uk",
        // Multi-tenant hosting domains: distinct subdomains belong to different tenants.
        "amazonaws.com",
        "appspot.com",
        "azurewebsites.net",
        "cloudfront.net",
        "firebaseapp.com",
        "github.io",
        "herokuapp.com",
        "netlify.app",
        "pages.dev",
        "vercel.app",
        "web.app",
    ];
    if TWO_LABEL_PUBLIC_SUFFIXES.contains(&last2.as_str()) {
        if labels.len() < 3 {
            return None;
        }
        Some(format!("{}.{last2}", labels[labels.len() - 3]))
    } else {
        Some(last2)
    }
}

fn tcp_host_matches_for_port(
    pattern: &str,
    host: &str,
    allow_same_registered_domain: bool,
) -> bool {
    let normalized = normalize_tcp_host(host);
    if normalized.is_empty() {
        return false;
    }
    let raw = pattern.trim();
    if let Ok(url) = url::Url::parse(raw) {
        if let Some(url_host) = url.host_str() {
            let pat_host = normalize_tcp_host(url_host);
            if normalized == pat_host {
                return true;
            }
            if allow_same_registered_domain {
                if let (Some(a), Some(b)) = (
                    registrable_domain(&pat_host),
                    registrable_domain(&normalized),
                ) {
                    return a == b;
                }
            }
            return false;
        }
    }
    let pat = normalize_tcp_host(raw);
    if let Some(suffix) = pat.strip_prefix("*.") {
        return normalized.ends_with(&format!(".{suffix}")) && normalized.len() > suffix.len() + 1;
    }
    if normalized == pat {
        return true;
    }
    if allow_same_registered_domain {
        let pat_host = pattern_host(raw);
        if let (Some(a), Some(b)) = (
            registrable_domain(&pat_host),
            registrable_domain(&normalized),
        ) {
            return a == b;
        }
    }
    false
}

/// MP-08: Kernel-only scoped Project resolution; no client receives the store or values.
pub fn project_environment_vault(
    config: &crate::config::DaemonConfig,
) -> Result<Arc<dyn CredentialVaultStore>, DaemonError> {
    vault_store_for_config(&config.user_config.credential_vault)
}
