// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Transaction boundary for an independent account copy. Receipts and profile
//! publication share one atomic registry write; credential bytes stay in Vault.
use super::*;
use crate::provider_account_copy::{
    failure, AccountCopyInstall, ProviderAccountCopyBinding, ProviderAccountCopyCredential,
    ProviderAccountCopyReceipt, MAX_COPY_CREDENTIAL_BYTES,
};
use sha2::{Digest, Sha256};

#[path = "account_profile_copy/native.rs"]
pub mod native;

/// Versioned bundle used when a native login spans multiple portable files.
const NATIVE_COPY_BUNDLE_VERSION: u8 = 1;

pub type NativeCopyFiles = BTreeMap<String, zeroize::Zeroizing<Vec<u8>>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeCopyBundle {
    version: u8,
    files: BTreeMap<String, String>,
}

fn encode_native_copy_credential(
    provider: &str,
    materialization: &ProviderAccountMaterialization,
) -> Result<ProviderAccountCopyCredential, DaemonError> {
    let paths = native_login_relative_paths(provider)
        .ok_or_else(|| crate::provider_account_copy::unsupported_provider_copy(provider))?;
    if paths.len() == 1 {
        let path = paths[0];
        let file = materialization
            .files
            .iter()
            .find(|file| file.relative_path == path)
            .ok_or_else(|| failure("provider_account_copy_profile"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.contents_base64)
            .map_err(|_| failure("provider_account_copy_profile"))?;
        let value =
            String::from_utf8(bytes).map_err(|_| failure("provider_account_copy_profile"))?;
        if value.is_empty() {
            return Err(failure("provider_account_copy_profile"));
        }
        if value.len() > MAX_COPY_CREDENTIAL_BYTES {
            return Err(failure("provider_account_copy_credential_too_large"));
        }
        return Ok(ProviderAccountCopyCredential::new(value));
    }

    let mut files = BTreeMap::new();
    let mut raw_total = 0usize;
    for file in &materialization.files {
        if !paths.contains(&file.relative_path.as_str()) {
            return Err(failure("provider_account_copy_profile"));
        }
        let decoded = zeroize::Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(&file.contents_base64)
                .map_err(|_| failure("provider_account_copy_profile"))?,
        );
        if file.relative_path == paths[0] && decoded.is_empty() {
            return Err(failure("provider_account_copy_profile"));
        }
        raw_total = raw_total.saturating_add(decoded.len());
        if raw_total > MAX_COPY_CREDENTIAL_BYTES {
            return Err(failure("provider_account_copy_credential_too_large"));
        }
        files.insert(
            file.relative_path.clone(),
            base64::engine::general_purpose::STANDARD.encode(decoded.as_slice()),
        );
    }
    if !files.contains_key(paths[0]) {
        return Err(failure("provider_account_copy_profile"));
    }
    let value = serde_json::to_string(&NativeCopyBundle {
        version: NATIVE_COPY_BUNDLE_VERSION,
        files,
    })
    .map_err(|_| failure("provider_account_copy_profile"))?;
    if value.len() > MAX_COPY_CREDENTIAL_BYTES {
        return Err(failure("provider_account_copy_credential_too_large"));
    }
    Ok(ProviderAccountCopyCredential::new(value))
}

pub fn decode_native_copy_files(
    provider: &str,
    credential: &ProviderAccountCopyCredential,
) -> Result<NativeCopyFiles, DaemonError> {
    let paths = native_login_relative_paths(provider)
        .ok_or_else(|| crate::provider_account_copy::unsupported_provider_copy(provider))?;
    if credential.value().is_empty() {
        return Err(failure("provider_account_copy_rejected"));
    }
    if paths.len() == 1 {
        let mut files = NativeCopyFiles::new();
        files.insert(
            paths[0].to_string(),
            zeroize::Zeroizing::new(credential.value().as_bytes().to_vec()),
        );
        return Ok(files);
    }
    let bundle: NativeCopyBundle = serde_json::from_str(credential.value())
        .map_err(|_| failure("provider_account_copy_rejected"))?;
    if bundle.version != NATIVE_COPY_BUNDLE_VERSION || bundle.files.is_empty() {
        return Err(failure("provider_account_copy_rejected"));
    }
    let mut files = NativeCopyFiles::new();
    for (relative_path, mut contents_base64) in bundle.files {
        let decoded = base64::engine::general_purpose::STANDARD.decode(&contents_base64);
        zeroize::Zeroize::zeroize(&mut contents_base64);
        let decoded = zeroize::Zeroizing::new(
            decoded.map_err(|_| failure("provider_account_copy_rejected"))?,
        );
        if !paths.contains(&relative_path.as_str()) {
            return Err(failure("provider_account_copy_rejected"));
        }
        if relative_path == paths[0] && decoded.is_empty() {
            return Err(failure("provider_account_copy_rejected"));
        }
        files.insert(relative_path, decoded);
    }
    if !files.contains_key(paths[0]) {
        return Err(failure("provider_account_copy_rejected"));
    }
    Ok(files)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountCopyRecord {
    binding: ProviderAccountCopyBinding,
    credential_sha256: String,
    #[serde(default)]
    phase: AccountCopyPhase,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AccountCopyPhase {
    Prepared,
    #[default]
    Installed,
}

/// Legacy auto-generated labels like `Copied account 41a700be` or `Linked account 41a700be`
/// that carry no account name and should be replaced whenever real metadata is known.
pub(crate) fn is_generated_copy_label(label: &str, profile_id: &str) -> bool {
    let trimmed = label.trim();
    if let Some(short) = profile_id
        .strip_prefix("copy-")
        .and_then(|rest| rest.get(..8))
    {
        if trimmed.eq_ignore_ascii_case(&format!("Copied account {short}"))
            || trimmed.eq_ignore_ascii_case(&format!("Linked account {short}"))
        {
            return true;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    let hex_rest = lower
        .strip_prefix("copied account ")
        .or_else(|| lower.strip_prefix("linked account "));
    hex_rest
        .is_some_and(|rest| rest.len() >= 6 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Legacy `<Provider> copy` (and optional `-2` suffix) auto-generated labels.
pub(crate) fn is_legacy_provider_copy_label(label: &str, provider: &str) -> bool {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    let display =
        crate::provider_account_copy::provider_display_name(provider).to_ascii_lowercase();
    let prefixes = [
        format!("{display} copy"),
        format!("{} copy", provider.to_ascii_lowercase()),
        "chatgpt copy".to_string(),
    ];
    prefixes.iter().any(|prefix| {
        lower == *prefix
            || lower
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|num| !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Strip a legacy ` (<machine>)` suffix from an automatic copied account label.
pub(crate) fn strip_legacy_machine_suffix<'a>(label: &'a str, machine: &str) -> Option<&'a str> {
    let trimmed = label.trim();
    let machine = machine.trim();
    if machine.is_empty() {
        return None;
    }
    let suffix = format!(" ({machine})");
    if trimmed.len() <= suffix.len() {
        return None;
    }
    let split_at = trimmed.len() - suffix.len();
    if !trimmed.is_char_boundary(split_at) {
        return None;
    }
    let (base, tail) = trimmed.split_at(split_at);
    if tail.eq_ignore_ascii_case(&suffix) {
        Some(base.trim())
    } else {
        None
    }
}

fn clean_copy_label_part(raw: Option<&str>, profile_id: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_generated_copy_label(trimmed, profile_id.unwrap_or("")) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Formats a copied account's name without appending a machine suffix.
/// When the source account name is absent, returns empty string so callers fall back
/// to the account's email identity or numbered short alias (`claude1`, `chatgpt1`, `antigravity1`, `opencode1`).
pub(crate) fn format_copied_account_label(
    account_name: Option<&str>,
    machine_name: Option<&str>,
    provider: &str,
) -> String {
    let Some(acct) = clean_copy_label_part(account_name, None) else {
        return String::new();
    };
    let stripped = machine_name
        .and_then(|machine| strip_legacy_machine_suffix(&acct, machine))
        .unwrap_or(acct.as_str())
        .trim();
    if stripped.is_empty()
        || is_generated_copy_label(stripped, "")
        || is_legacy_provider_copy_label(stripped, provider)
        || stripped.eq_ignore_ascii_case(
            crate::provider_account_copy::provider_display_name(provider).as_ref(),
        )
    {
        return String::new();
    }
    stripped.to_string()
}

fn inferred_copied_label_source(
    label: &str,
    provider: &str,
    identity_summary: Option<&str>,
) -> ProviderAccountLabelSource {
    if is_short_automatic_alias(label, provider) || is_legacy_hyphenated_alias(label, provider) {
        ProviderAccountLabelSource::AutomaticAlias
    } else if split_email_identity(identity_summary).is_some_and(|(full, local, _)| {
        label.eq_ignore_ascii_case(local) || label.eq_ignore_ascii_case(full)
    }) {
        ProviderAccountLabelSource::AutomaticIdentity
    } else {
        ProviderAccountLabelSource::Explicit
    }
}

fn unique_automatic_profile_label(
    document: &RegistryDocument,
    owner: &str,
    provider: &str,
    desired: &str,
    exclude_index: Option<usize>,
) -> String {
    let taken = |candidate: &str| {
        document.profiles.iter().enumerate().any(|(idx, stored)| {
            exclude_index != Some(idx)
                && stored.public.owner_user_id == owner
                && stored.public.provider == provider
                && stored.public.label.eq_ignore_ascii_case(candidate)
        })
    };
    let mut candidate = desired.to_string();
    let mut suffix = 2_u64;
    while taken(&candidate) {
        candidate = format!("{desired}-{suffix}");
        suffix += 1;
    }
    candidate
}

impl ProviderAccountProfileRegistry {
    /// Read a committed operation fact, without opening a credential or reinstalling a profile.
    pub fn committed_account_copy_receipt(
        &self,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
        credential: Option<&ProviderAccountCopyCredential>,
    ) -> Result<Option<ProviderAccountCopyReceipt>, DaemonError> {
        binding.validate()?;
        let guard = self
            .read_document()
            .map_err(|_| failure("provider_account_copy_install_failed"))?;
        let Some(recorded) = guard.account_copies.iter().find(|copy| {
            copy.binding.source_kernel_id == binding.source_kernel_id
                && copy.binding.source_key_thumbprint == binding.source_key_thumbprint
                && copy.binding.operation_id == binding.operation_id
        }) else {
            return Ok(None);
        };
        if recorded.binding != *binding {
            return Err(recorded_operation_conflict(&recorded.binding, binding));
        }
        if recorded.phase != AccountCopyPhase::Installed {
            return Ok(None);
        }
        if !guard.profiles.iter().any(|stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == binding.provider
                && stored.public.profile_id == binding.target_profile_id()
        }) {
            return Err(failure("provider_account_copy_conflict"));
        }
        // A normal non-native Install proves the original transfer digest without
        // opening today's Vault value. The receipt-only request carries no value.
        // Native installed receipts already survive official-tool credential refresh.
        if native_login_relative_paths(&binding.provider).is_none() {
            if let Some(credential) = credential {
                let digest = format!("{:x}", Sha256::digest(credential.value().as_bytes()));
                if digest != recorded.credential_sha256 {
                    return Err(failure("provider_account_copy_conflict"));
                }
            }
        }
        Ok(Some(ProviderAccountCopyReceipt::installed(binding)))
    }

    pub fn ensure_copy_source_profile(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let document = self.read_document()?;
        let stored = match normalize_provider(provider) {
            Ok(normalized) => find_stored_profile(&document, owner, normalized, profile_id),
            Err(_) => document.profiles.iter().find(|stored| {
                stored.public.owner_user_id == owner
                    && stored.public.provider == provider
                    && stored.public.profile_id == profile_id
            }),
        }
        .ok_or_else(|| failure("provider_account_copy_profile"))?;
        if stored.public.profile_id != profile_id
            || stored.public.auth_state != ProviderAccountAuthState::Authenticated
        {
            return Err(failure("provider_account_copy_profile"));
        }
        if !crate::provider_account_copy::provider_supports_account_copy(&stored.public.provider) {
            return Err(crate::provider_account_copy::unsupported_provider_copy(
                &stored.public.provider,
            ));
        }
        Ok(project_usage_freshness(stored.public.clone()))
    }

    pub fn export_account_copy_credential(
        &self,
        config: &crate::config::DaemonConfig,
        owner: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountCopyCredential, DaemonError> {
        if !crate::provider_account_copy::provider_supports_account_copy(provider) {
            self.ensure_copy_source_profile(owner, provider, profile_id)?;
            return Err(crate::provider_account_copy::unsupported_provider_copy(
                provider,
            ));
        }
        let copy_logout_gate =
            self.copy_logout_gate(owner, provider, profile_id, super::CopyLogoutRole::Export)?;
        let _copy_logout_guard = copy_logout_gate
            .as_ref()
            .map(|gate| gate.lock(self))
            .transpose()?;
        let source = self.credential_source_profile_id(owner, provider, profile_id)?;
        if native_login_relative_paths(provider).is_some() {
            let materialization = self
                .export_managed_context_materialization_checked(owner, provider, &source)
                .map_err(|error| {
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(gate) = &copy_logout_gate {
                        gate.source_read_failure_for_test(error.as_daemon_error());
                    }
                    match error {
                        AccountMaterializationExportError::SizeLimit(_) => {
                            failure("provider_account_copy_credential_too_large")
                        }
                        AccountMaterializationExportError::Other(_) => {
                            failure("provider_account_copy_profile")
                        }
                    }
                })?;
            let credential = encode_native_copy_credential(provider, &materialization)?;
            #[cfg(any(test, feature = "test-support"))]
            if let Some(gate) = &copy_logout_gate {
                gate.phase_for_test(super::CopyLogoutPhase::ExportRead);
            }
            // Persist source provenance before renewable bytes can leave this kernel.
            // A lost handoff reply cannot prove that no other holder received them.
            self.record_credential_issued(owner, &materialization)?;
            return Ok(credential);
        }
        if provider == "claude" {
            let selected = crate::provider::resolve_provider_account_credentials(
                config, owner, provider, &source,
            )
            .map_err(|error| crate::provider_account_copy::credential_read_failure(&error))?;
            let value = selected
                .iter()
                .find(|(name, _)| *name == crate::provider::CLAUDE_OAUTH_TOKEN_ENV)
                .map(|(_, value)| value.to_string())
                .ok_or_else(|| failure("provider_account_copy_profile"))?;
            // The copy ends its year on the same day as the token it was made from.
            let issued_at_ms =
                crate::provider::provider_account_credential_issued_at_ms(owner, provider, &source)
                    .map_err(|_| failure("provider_account_copy_profile"))?;
            return Ok(ProviderAccountCopyCredential::new(value).issued_at(issued_at_ms));
        }
        Err(crate::provider_account_copy::unsupported_provider_copy(
            provider,
        ))
    }

    /// Ensures the source profile has a stable `lineage_id` and returns the safe account
    /// name/identity metadata carried by `InstallProviderAccountCopy`.
    pub fn export_account_copy_metadata(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<crate::provider_account_copy::ProviderAccountCopyMetadata, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner, provider, profile_id)?;
        let holder_id = document
            .name_holder(&document.profiles[index])
            .public
            .profile_id
            .clone();
        let holder_index = document
            .profiles
            .iter()
            .position(|stored| {
                stored.public.owner_user_id == owner
                    && stored.public.provider == provider
                    && stored.public.profile_id == holder_id
            })
            .unwrap_or(index);
        if document.profiles[holder_index].lineage_id.is_none() {
            document.profiles[holder_index].lineage_id = Some(rename::generate_lineage_id());
            self.persist_locked(&document)?;
        }
        let stored = &document.profiles[holder_index];
        let provider_account_id = stored
            .provider_account_id
            .clone()
            .or_else(|| stored.locator.claude_account_id())
            .or_else(|| stored.locator.codex_account_id());
        let identity_summary = stored
            .public
            .identity_summary
            .clone()
            .or_else(|| stored.locator.claude_email_identity());
        Ok(crate::provider_account_copy::ProviderAccountCopyMetadata {
            label: Some(stored.public.label.clone()),
            label_source: stored.label_source,
            label_stamp: stored.label_stamp.clone(),
            identity_summary,
            provider_account_id,
            lineage_id: stored.lineage_id.clone(),
        })
    }

    pub fn install_account_copy(
        &self,
        config: &crate::config::DaemonConfig,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
        credential: &ProviderAccountCopyCredential,
    ) -> Result<AccountCopyInstall, DaemonError> {
        self.install_account_copy_with_metadata(
            config, owner, binding, credential, None, None, None,
        )
    }

    pub fn install_account_copy_with_origin_labels(
        &self,
        config: &crate::config::DaemonConfig,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
        credential: &ProviderAccountCopyCredential,
        source_account_label: Option<&str>,
        source_machine_label: Option<&str>,
    ) -> Result<AccountCopyInstall, DaemonError> {
        self.install_account_copy_with_metadata(
            config,
            owner,
            binding,
            credential,
            source_account_label,
            source_machine_label,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn install_account_copy_with_metadata(
        &self,
        config: &crate::config::DaemonConfig,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
        credential: &ProviderAccountCopyCredential,
        source_account_label: Option<&str>,
        source_machine_label: Option<&str>,
        account_metadata: Option<&crate::provider_account_copy::ProviderAccountCopyMetadata>,
    ) -> Result<AccountCopyInstall, DaemonError> {
        binding.validate()?;
        let map_storage = |_| failure("provider_account_copy_install_failed");
        let mut guard = self.write_document().map_err(map_storage)?;
        let digest = format!("{:x}", Sha256::digest(credential.value().as_bytes()));
        let profile_id = binding.target_profile_id();
        guard.check_removal(owner, &binding.provider, &profile_id)?;
        let existing = guard.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == binding.provider
                && stored.public.profile_id == profile_id
        });
        let operation = guard.account_copies.iter().position(|copy| {
            copy.binding.source_kernel_id == binding.source_kernel_id
                && copy.binding.source_key_thumbprint == binding.source_key_thumbprint
                && copy.binding.operation_id == binding.operation_id
        });
        if let Some(index) = operation {
            let recorded = &guard.account_copies[index];
            if recorded.binding != *binding {
                return Err(recorded_operation_conflict(&recorded.binding, binding));
            }
            if recorded.phase == AccountCopyPhase::Installed {
                return installed_receipt(config, owner, binding, credential, existing.is_some())
                    .map(AccountCopyInstall::Replay);
            }
            if recorded.credential_sha256 != digest {
                return Err(failure("provider_account_copy_conflict"));
            }
        }
        if existing.is_some() && !binding.replace {
            return Err(failure("provider_account_copy_conflict"));
        }
        let root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner))
            .join(&binding.provider)
            .join(&profile_id);
        let locator =
            ProviderAccountLocator::managed(&binding.provider, &root).map_err(map_storage)?;
        if existing.is_some_and(|index| guard.profiles[index].locator != locator) {
            return Err(failure("provider_account_copy_conflict"));
        }
        // Reserve the immutable operation before verification or Vault writes.
        // A crash must not let the same operation name a different account.
        if operation.is_none() {
            let mut prepared = guard.clone();
            prepared.account_copies.push(AccountCopyRecord {
                binding: binding.clone(),
                credential_sha256: digest.clone(),
                phase: AccountCopyPhase::Prepared,
            });
            self.persist_locked(&prepared).map_err(map_storage)?;
            *guard = prepared;
        }
        let expected_profile = existing.map(|index| guard.profiles[index].clone());
        drop(guard);
        let native_auth = match binding.provider.as_str() {
            "codex" => Some(native::verify_codex_copy(&root, credential)?),
            "opencode" => Some(native::verify_opencode_copy(&root, credential)?),
            "antigravity" => Some(native::verify_antigravity_copy(&root, credential)?),
            "claude" => {
                create_private_roots(&locator).map_err(map_storage)?;
                let mut environment = locator.environment();
                environment.insert(
                    crate::provider::CLAUDE_OAUTH_TOKEN_ENV.into(),
                    credential.value().into(),
                );
                let checked = crate::provider::resolve_claude_executable()
                    .map_err(native::cli_missing_or_failed)
                    .and_then(|executable| {
                        crate::provider::verify_claude_setup_token(&executable, &environment)
                            .map_err(|error| match error {
                                crate::provider::ClaudeCredentialCheckError::Rejected => {
                                    failure("provider_account_copy_rejected")
                                }
                                crate::provider::ClaudeCredentialCheckError::Confinement {
                                    nested: true,
                                    ..
                                } => failure("provider_account_copy_nested_confinement"),
                                crate::provider::ClaudeCredentialCheckError::Confinement {
                                    nested: false,
                                    ..
                                } => failure("provider_account_copy_confinement_unavailable"),
                                crate::provider::ClaudeCredentialCheckError::Inconclusive(_) => {
                                    failure("provider_account_copy_verification_failed")
                                }
                            })
                    });
                if let Some(value) = environment.get_mut(crate::provider::CLAUDE_OAUTH_TOKEN_ENV) {
                    zeroize::Zeroize::zeroize(value);
                }
                checked?;
                None
            }
            other => {
                return Err(crate::provider_account_copy::unsupported_provider_copy(
                    other,
                ))
            }
        };
        let mut guard = self.write_document().map_err(map_storage)?;
        guard.check_removal(owner, &binding.provider, &profile_id)?;
        let operation = guard
            .account_copies
            .iter()
            .position(|copy| {
                copy.binding.source_kernel_id == binding.source_kernel_id
                    && copy.binding.source_key_thumbprint == binding.source_key_thumbprint
                    && copy.binding.operation_id == binding.operation_id
            })
            .ok_or_else(|| failure("provider_account_copy_conflict"))?;
        let recorded = &guard.account_copies[operation];
        if recorded.binding != *binding {
            return Err(recorded_operation_conflict(&recorded.binding, binding));
        }
        let existing = guard.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == binding.provider
                && stored.public.profile_id == profile_id
        });
        // An identical retry may have published while this verifier was running.
        if recorded.phase == AccountCopyPhase::Installed {
            return installed_receipt(config, owner, binding, credential, existing.is_some())
                .map(AccountCopyInstall::Replay);
        }
        if recorded.credential_sha256 != digest {
            return Err(failure("provider_account_copy_conflict"));
        }
        if existing.map(|index| &guard.profiles[index]) != expected_profile.as_ref() {
            return Err(failure("provider_account_copy_conflict"));
        }
        // Never publish an authenticated account until its own credential exists.
        // An orphan credential after a crash is overwritten by the same retry; it
        // has no registered profile and therefore cannot be selected for launch.
        // Native Codex, OpenCode and Antigravity logins live only in their own stores and need no Vault.
        if crate::provider_account_copy::copy_uses_target_vault(&binding.provider) {
            crate::provider::store_provider_account_credential_with_issued_at(
                config,
                owner,
                &binding.provider,
                &profile_id,
                credential.value(),
                true,
                credential.token_issued_at_ms(),
            )
            .map_err(|error| vault_store_failure(&error))?;
        }
        if let Some(files) = native_auth {
            create_private_roots(&locator).map_err(map_storage)?;
            if let ProviderAccountLocator::Codex { codex_home } = &locator {
                enforce_codex_file_credentials(codex_home).map_err(map_storage)?;
            }
            for (relative_path, contents) in &files {
                let destination =
                    materialization_destination(&locator, relative_path).map_err(map_storage)?;
                atomic_write_private(&destination, contents).map_err(map_storage)?;
            }
            // When replacing an existing native profile with a bundle that omits
            // an optional file (e.g. Antigravity `jetski_state.pbtxt`), remove any
            // stale file from the previous account so credentials never mix.
            if let Some(table_paths) = native_login_relative_paths(&binding.provider) {
                for relative_path in table_paths {
                    if !files.contains_key(*relative_path) {
                        let destination = materialization_destination(&locator, relative_path)
                            .map_err(map_storage)?;
                        match fs::remove_file(&destination) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(_) => {
                                return Err(failure("provider_account_copy_install_failed"));
                            }
                        }
                    }
                }
            }
        }
        let mut next = guard.clone();
        let meta_label = account_metadata.and_then(|meta| meta.label.as_deref());
        let meta_identity = account_metadata.and_then(|meta| meta.identity_summary.clone());
        let meta_provider_account_id =
            account_metadata.and_then(|meta| meta.provider_account_id.clone());
        let meta_lineage_id = account_metadata.and_then(|meta| meta.lineage_id.clone());
        let meta_label_source = account_metadata.and_then(|meta| meta.label_source);
        let meta_label_stamp = account_metadata.and_then(|meta| meta.label_stamp.clone());
        if let Some(stamp) = &meta_label_stamp {
            next.observe_hlc_stamp(stamp);
        }

        let clean_account = clean_copy_label_part(
            meta_label.or(source_account_label),
            Some(&binding.source_profile_id),
        );
        let clean_machine = clean_copy_label_part(source_machine_label, None);
        let formatted_source = format_copied_account_label(
            clean_account.as_deref(),
            clean_machine.as_deref(),
            &binding.provider,
        );
        let email_derived = identity_label_base(meta_identity.as_deref()).map(str::to_string);
        let (desired_label, label_source) = if meta_label_source
            == Some(ProviderAccountLabelSource::Explicit)
            && meta_label.is_some_and(|label| !label.trim().is_empty())
        {
            (
                meta_label.unwrap().trim().to_string(),
                ProviderAccountLabelSource::Explicit,
            )
        } else if !formatted_source.is_empty() {
            let inferred = meta_label_source.unwrap_or_else(|| {
                inferred_copied_label_source(
                    &formatted_source,
                    &binding.provider,
                    meta_identity.as_deref(),
                )
            });
            (formatted_source, inferred)
        } else if let Some(email_base) = email_derived {
            (email_base, ProviderAccountLabelSource::AutomaticIdentity)
        } else {
            (
                next_automatic_label(&next, owner, &binding.provider),
                ProviderAccountLabelSource::AutomaticAlias,
            )
        };
        let mut public = existing
            .map(|index| next.profiles[index].public.clone())
            .unwrap_or_else(|| {
                let unique_label = unique_automatic_profile_label(
                    &next,
                    owner,
                    &binding.provider,
                    &desired_label,
                    None,
                );
                new_public_profile(
                    owner,
                    &binding.provider,
                    &profile_id,
                    &unique_label,
                    ProviderAccountProfileOrigin::CharioxCreated,
                    false,
                )
            });
        public.auth_state = ProviderAccountAuthState::Authenticated;
        public.auth_error = None;
        public.identity_summary = meta_identity.or_else(|| public.identity_summary.clone());
        public.plan = None;
        public.services.clear();
        public.usage = ProviderAccountUsageSnapshot::unavailable(&profile_id, &binding.provider);
        public.last_validated_at_ms = Some(crate::session::unix_epoch_ms());
        let observed_provider_account_id = locator
            .claude_account_id()
            .or_else(|| locator.codex_account_id())
            .or(meta_provider_account_id);
        let observed_antigravity_id = locator.antigravity_account_id();
        // A remote launch from the source kernel with this account runs on this copy.
        let transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: binding.source_kernel_id.clone(),
            source_profile_id: binding.source_profile_id.clone(),
            source_account_label: clean_account.clone(),
            source_machine_label: clean_machine.clone(),
        });
        let target_index = if let Some(index) = existing {
            let can_update_label = next.profiles[index]
                .label_source
                .is_none_or(|source| source.is_automatic())
                || is_generated_copy_label(&public.label, &profile_id)
                || meta_label_stamp.as_ref().is_some_and(|incoming| {
                    next.profiles[index].label_stamp.as_ref() < Some(incoming)
                });
            if can_update_label && !desired_label.is_empty() {
                public.label = unique_automatic_profile_label(
                    &next,
                    owner,
                    &binding.provider,
                    &desired_label,
                    Some(index),
                );
                next.profiles[index].label_source = Some(label_source);
                if meta_label_stamp.is_some() {
                    next.profiles[index].label_stamp = meta_label_stamp.clone();
                }
            }
            next.profiles[index].public = public;
            next.profiles[index].provider_account_id = observed_provider_account_id
                .or_else(|| next.profiles[index].provider_account_id.clone());
            next.profiles[index].antigravity_account_id = observed_antigravity_id;
            next.profiles[index].transferred_from = transferred_from;
            next.profiles[index].local_credential_source = None;
            if meta_lineage_id.is_some() {
                next.profiles[index].lineage_id = meta_lineage_id;
            }
            index
        } else {
            next.profiles.push(StoredProviderAccountProfile {
                public,
                locator,
                provider_account_id: observed_provider_account_id,
                antigravity_account_id: observed_antigravity_id,
                label_source: Some(label_source),
                materialized_replica: false,
                pending_native_validation: false,
                legacy_unpinned_replica: false,
                replica_previous_default_profile_id: None,
                replica_root_identity: None,
                managed_context_replica: None,
                transferred_from,
                local_credential_source: None,
                signed_in_once: Some(true),
                lineage_id: meta_lineage_id,
                label_stamp: meta_label_stamp,
            });
            next.profiles.len() - 1
        };
        if next.profiles[target_index]
            .label_source
            .is_some_and(|source| source.is_automatic())
            && next.profiles[target_index]
                .public
                .identity_summary
                .is_some()
        {
            refresh_automatic_label(&mut next, target_index, None);
        }
        next.account_copies[operation].phase = AccountCopyPhase::Installed;
        self.persist_locked(&next).map_err(map_storage)?;
        *guard = next;
        Ok(AccountCopyInstall::Fresh(
            ProviderAccountCopyReceipt::installed(binding),
        ))
    }

    pub fn apply_copied_account_labels(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
        source_account_label: Option<&str>,
        source_machine_label: Option<&str>,
    ) -> Result<bool, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let Some(index) = document.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == provider
                && stored.public.profile_id == profile_id
        }) else {
            return Ok(false);
        };
        let clean_account = clean_copy_label_part(source_account_label, Some(profile_id));
        let clean_machine = clean_copy_label_part(source_machine_label, None);
        if clean_account.is_none() && clean_machine.is_none() {
            return Ok(false);
        }
        let had_source_account_label = document.profiles[index]
            .transferred_from
            .as_ref()
            .and_then(|o| o.source_account_label.as_deref())
            .is_some();
        let mut changed = false;
        if let Some(origin) = document.profiles[index].transferred_from.as_mut() {
            if clean_account.is_some() && origin.source_account_label != clean_account {
                origin.source_account_label = clean_account.clone();
                changed = true;
            }
            if clean_machine.is_some() && origin.source_machine_label != clean_machine {
                origin.source_machine_label = clean_machine.clone();
                changed = true;
            }
        }
        let is_generated_placeholder =
            is_generated_copy_label(&document.profiles[index].public.label, profile_id);
        let keep_authoritative_automatic_identity = had_source_account_label
            && !is_generated_placeholder
            && document.profiles[index].label_source
                == Some(ProviderAccountLabelSource::AutomaticIdentity);
        let can_relabel = !keep_authoritative_automatic_identity
            && (document.profiles[index]
                .label_source
                .is_none_or(|source| source.is_automatic())
                || is_generated_placeholder);
        if can_relabel {
            let effective_account = clean_account
                .or_else(|| {
                    document.profiles[index]
                        .transferred_from
                        .as_ref()
                        .and_then(|o| o.source_account_label.clone())
                })
                .or_else(|| {
                    identity_label_base(document.profiles[index].public.identity_summary.as_deref())
                        .map(str::to_string)
                });
            let effective_machine = clean_machine.or_else(|| {
                document.profiles[index]
                    .transferred_from
                    .as_ref()
                    .and_then(|o| o.source_machine_label.clone())
            });
            let formatted = format_copied_account_label(
                effective_account.as_deref(),
                effective_machine.as_deref(),
                provider,
            );
            let desired = if !formatted.is_empty() {
                formatted
            } else {
                next_automatic_label(&document, owner, provider)
            };
            let before_labels: Vec<String> = document
                .profiles
                .iter()
                .map(|stored| stored.public.label.clone())
                .collect();
            let before_source = document.profiles[index].label_source;
            let unique =
                unique_automatic_profile_label(&document, owner, provider, &desired, Some(index));
            document.profiles[index].public.label = unique;
            if effective_account.is_some() {
                document.profiles[index].label_source = Some(inferred_copied_label_source(
                    &desired,
                    provider,
                    document.profiles[index].public.identity_summary.as_deref(),
                ));
            }
            if document.profiles[index]
                .label_source
                .is_some_and(|source| source.is_automatic())
                && document.profiles[index].public.identity_summary.is_some()
            {
                refresh_automatic_label(&mut document, index, None);
            }
            if document.profiles[index].label_source != before_source
                || document
                    .profiles
                    .iter()
                    .map(|stored| stored.public.label.as_str())
                    .ne(before_labels.iter().map(String::as_str))
            {
                changed = true;
            }
        }
        if changed {
            self.persist_locked(&document)?;
        }
        Ok(changed)
    }

    pub fn install_account_link(
        &self,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
    ) -> Result<ProviderAccountCopyReceipt, DaemonError> {
        binding.validate()?;
        let mut document = self.write_document()?;
        let source = find_stored_profile(
            &document,
            owner,
            &binding.provider,
            &binding.source_profile_id,
        )
        .filter(|source| {
            source.public.profile_id == binding.source_profile_id
                && source.public.auth_state == ProviderAccountAuthState::Authenticated
        })
        .cloned()
        .ok_or_else(|| failure("provider_account_copy_profile"))?;
        let id = binding.target_profile_id();
        document.check_removal(owner, &binding.provider, &id)?;
        let existing = document.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == binding.provider
                && stored.public.profile_id == id
        });
        if let Some(recorded) = document.account_copies.iter().find(|recorded| {
            recorded.binding.source_kernel_id == binding.source_kernel_id
                && recorded.binding.source_key_thumbprint == binding.source_key_thumbprint
                && recorded.binding.operation_id == binding.operation_id
        }) {
            if recorded.binding == *binding
                && recorded.phase == AccountCopyPhase::Installed
                && existing.is_some_and(|index| document.profiles[index].locator == source.locator)
            {
                return Ok(ProviderAccountCopyReceipt::installed(binding));
            }
            return Err(failure("provider_account_copy_conflict"));
        }
        if existing.is_some() && !binding.replace {
            return Err(failure("provider_account_copy_conflict"));
        }
        let source_label = source.public.label.clone();
        let linked_desired = format!("{source_label} (linked)");
        let linked_label = unique_automatic_profile_label(
            &document,
            owner,
            &binding.provider,
            &linked_desired,
            existing,
        );
        let mut linked = source;
        linked.public.profile_id = id.clone();
        linked.public.label = linked_label;
        linked.public.origin = ProviderAccountProfileOrigin::Linked;
        linked.public.is_default = false;
        linked.public.usage.profile_id = id;
        linked.public.materializations.clear();
        linked.label_source = Some(ProviderAccountLabelSource::AutomaticIdentity);
        linked.materialized_replica = false;
        linked.pending_native_validation = false;
        linked.legacy_unpinned_replica = false;
        linked.replica_previous_default_profile_id = None;
        linked.replica_root_identity = None;
        linked.managed_context_replica = None;
        linked.local_credential_source = Some(binding.source_profile_id.clone());
        linked.transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: binding.source_kernel_id.clone(),
            source_profile_id: binding.source_profile_id.clone(),
            source_account_label: Some(source_label),
            source_machine_label: None,
        });
        if let Some(index) = existing {
            document.profiles[index] = linked;
        } else {
            document.profiles.push(linked);
        }
        document.account_copies.push(AccountCopyRecord {
            binding: binding.clone(),
            credential_sha256: String::new(),
            phase: AccountCopyPhase::Installed,
        });
        self.persist_locked(&document)?;
        Ok(ProviderAccountCopyReceipt::installed(binding))
    }

    pub fn credential_source_profile_id(
        &self,
        owner: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<String, DaemonError> {
        let document = self.read_document()?;
        let provider = normalize_provider(provider)?;
        Ok(
            credential_source_in_document(&document, owner, provider, profile_id)?
                .public
                .profile_id
                .clone(),
        )
    }
}

/// The receiving Vault would not take the login: a locked Vault is the owner's to
/// unlock, anything else (an unreadable or damaged Vault file) is not.
pub fn vault_store_failure(error: &DaemonError) -> DaemonError {
    if crate::secret::is_chariox_vault_locked_error(error) {
        failure("provider_account_copy_vault_locked")
    } else {
        failure("provider_account_copy_vault_unreadable")
    }
}

/// The recorded operation differs from the retry; name the one difference an
/// owner can act on instead of the generic conflict.
pub fn recorded_operation_conflict(
    recorded: &ProviderAccountCopyBinding,
    retry: &ProviderAccountCopyBinding,
) -> DaemonError {
    let mut same_but_replace = recorded.clone();
    same_but_replace.replace = retry.replace;
    if same_but_replace == *retry && recorded.replace != retry.replace {
        failure("provider_account_copy_replace_differs")
    } else {
        failure("provider_account_copy_conflict")
    }
}

fn installed_receipt(
    config: &crate::config::DaemonConfig,
    owner: &str,
    binding: &ProviderAccountCopyBinding,
    credential: &ProviderAccountCopyCredential,
    profile_exists: bool,
) -> Result<ProviderAccountCopyReceipt, DaemonError> {
    if !profile_exists {
        return Err(failure("provider_account_copy_conflict"));
    }
    if native_login_relative_paths(&binding.provider).is_some() {
        // Installed receipts are immutable. The official provider or a fresh
        // login may already have replaced the transferred credential.
        return Ok(ProviderAccountCopyReceipt::installed(binding));
    }
    let selected = crate::provider::resolve_provider_account_credentials(
        config,
        owner,
        &binding.provider,
        &binding.target_profile_id(),
    )
    .map_err(|error| crate::provider_account_copy::credential_read_failure(&error))?;
    if !selected.iter().any(|(name, value)| {
        name == crate::provider::CLAUDE_OAUTH_TOKEN_ENV && value == credential.value()
    }) {
        return Err(failure("provider_account_copy_conflict"));
    }
    Ok(ProviderAccountCopyReceipt::installed(binding))
}

pub fn credential_source_in_document<'a>(
    document: &'a RegistryDocument,
    owner: &str,
    provider: &str,
    profile_id: &str,
) -> Result<&'a StoredProviderAccountProfile, DaemonError> {
    let mut source = resolve_stored_profile(document, owner, provider, profile_id)?;
    let mut visited = std::collections::BTreeSet::new();
    while let Some(source_id) = &source.local_credential_source {
        if !visited.insert(source.public.profile_id.as_str()) {
            return Err(registry_error(
                "resolve linked account",
                "the linked account forms a cycle; remove the link and create it again",
            ));
        }
        source = find_stored_profile(document, owner, provider, source_id)
                .filter(|candidate| candidate.locator.same_credential_scope(&source.locator))
                .ok_or_else(|| registry_error("resolve linked account", format!(
                    "source account `{}` is unavailable; sign in again to that account on this machine, or remove this link and create it again", source_id,
                )))?;
    }
    Ok(source)
}
