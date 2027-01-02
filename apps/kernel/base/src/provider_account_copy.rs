// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Explicit, independent copies of provider accounts.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

pub const PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY: &str = "provider_account_copy_pull_v1";

pub const PROVIDER_ACCOUNT_COPY_CAPABILITY: &str = "provider_account_copy_v1";
/// A receiver that installs a native OpenCode login. Without it the source
/// refuses an OpenCode copy before it exports anything.
pub const PROVIDER_ACCOUNT_COPY_OPENCODE_CAPABILITY: &str = "provider_account_copy_opencode_v1";
/// A receiver that installs a native Antigravity login bundle. Without it the
/// source refuses an Antigravity copy before it exports anything, so an older
/// kernel can never mistake the bundle for a Claude setup token.
pub const PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY: &str =
    "provider_account_copy_antigravity_v1";

/// The most credential text one copy carries, for every provider.
pub const MAX_COPY_CREDENTIAL_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAccountCopyBinding {
    pub operation_id: String,
    pub provider: String,
    pub source_profile_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub replace: bool,
}

impl ProviderAccountCopyBinding {
    pub fn validate(&self) -> Result<(), crate::error::DaemonError> {
        if ![
            self.provider.as_str(),
            self.operation_id.as_str(),
            self.source_profile_id.as_str(),
            self.source_kernel_id.as_str(),
            self.target_kernel_id.as_str(),
        ]
        .into_iter()
        .all(valid_id)
            || ![&self.source_key_thumbprint, &self.target_key_thumbprint]
                .into_iter()
                .all(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
            || (self.source_kernel_id == self.target_kernel_id
                && self.source_key_thumbprint != self.target_key_thumbprint)
        {
            return Err(failure("invalid_request"));
        }
        Ok(())
    }

    pub fn target_profile_id(&self) -> String {
        copy_profile_id(
            &self.source_kernel_id,
            &self.source_key_thumbprint,
            &self.provider,
            &self.source_profile_id,
            &self.target_kernel_id,
        )
    }
}

pub fn provider_supports_account_copy(provider: &str) -> bool {
    provider == "claude" || crate::account_profile::native_login_relative_paths(provider).is_some()
}

/// Whether installing a copy of `provider` stores a credential record in the target Vault.
/// Native Codex, OpenCode and Antigravity logins live only in their isolated native file stores.
pub fn copy_uses_target_vault(provider: &str) -> bool {
    provider == "claude"
}

pub fn provider_display_name(provider: &str) -> std::borrow::Cow<'_, str> {
    if let Some(descriptor) = crate::provider::provider_descriptor(provider) {
        return std::borrow::Cow::Borrowed(descriptor.display_name);
    }
    match provider.chars().next() {
        Some(first) if first.is_ascii_lowercase() => std::borrow::Cow::Owned(format!(
            "{}{}",
            first.to_ascii_uppercase(),
            &provider[first.len_utf8()..]
        )),
        _ => std::borrow::Cow::Borrowed(provider),
    }
}

pub fn unsupported_provider_copy(provider: &str) -> crate::error::DaemonError {
    crate::error::DaemonError::ProviderAccountCopy {
        code: "provider_account_copy_provider_unsupported",
        message: format!(
            "copying {} accounts is not supported yet",
            provider_display_name(provider)
        ),
        retryable: false,
    }
}

/// Whether a kernel that advertised these capabilities handles a copy of this
/// provider's login. Claude and Codex ride the base capability; a provider added
/// later needs its own, so an older kernel refuses before anything is exported.
pub fn kernel_handles_copy_of(provider: &str, capabilities: &[String]) -> bool {
    let has = |wanted: &str| capabilities.iter().any(|capability| capability == wanted);
    match provider {
        "opencode" => has(PROVIDER_ACCOUNT_COPY_OPENCODE_CAPABILITY),
        "antigravity" => has(PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY),
        _ => true,
    }
}

/// Accept a receiving kernel at the same or newer relay peer protocol version
/// and return its reported peer protocol version; refuse an older receiver with
/// the concrete protocol mismatch.
pub fn check_target_peer_protocol(
    expected_daemon_id: &str,
    probe: &crate::transport::relay_peer::RelayPeerResponse,
    required_peer_protocol: u32,
) -> Result<u32, crate::error::DaemonError> {
    match probe {
        crate::transport::relay_peer::RelayPeerResponse::Pong {
            daemon_id,
            relay_peer_protocol_version: Some(version),
            ..
        } if daemon_id == expected_daemon_id && *version >= required_peer_protocol => Ok(*version),
        crate::transport::relay_peer::RelayPeerResponse::Pong {
            daemon_id,
            relay_peer_protocol_version: Some(version),
            ..
        } if daemon_id == expected_daemon_id => Err(failure_with_message(
            "provider_account_copy_unsupported",
            format!(
                "The target kernel uses relay peer protocol {version}, which is older than the required {required_peer_protocol}; upgrade the target kernel before retrying."
            ),
        )),
        crate::transport::relay_peer::RelayPeerResponse::Pong {
            daemon_id,
            relay_peer_protocol_version: None,
            ..
        } if daemon_id == expected_daemon_id => Err(failure_with_message(
            "provider_account_copy_unsupported",
            format!(
                "The target kernel did not report a relay peer protocol version (requires {required_peer_protocol} or newer); upgrade the target kernel before retrying."
            ),
        )),
        crate::transport::relay_peer::RelayPeerResponse::Pong { .. } => Err(failure_with_message(
            "provider_account_copy_unsupported",
            "The target kernel ping returned a different kernel identity; retry the account copy.",
        )),
        _ => Err(failure_with_message(
            "provider_account_copy_unsupported",
            "The target kernel returned an unexpected response to the account copy compatibility probe; upgrade the target kernel before retrying.",
        )),
    }
}

/// Map a failed peer RPC in provider account copy: an undecodable reply means
/// the peer was reachable and answered with a payload this kernel cannot decode
/// (typically a newer Chariox release), so report `PEER_RESPONSE_UNREADABLE`
/// naming the update instead of misleadingly saying the target is unavailable
/// or older.
pub fn peer_request_failure(
    error: &crate::error::DaemonError,
    peer_protocol: Option<u32>,
    local_protocol: u32,
) -> crate::error::DaemonError {
    if crate::boundary_helpers::peer_reply_unreadable(error) {
        let message = match peer_protocol {
            Some(peer) if peer > local_protocol => format!(
                "The peer kernel runs a newer Chariox release (relay peer protocol {peer} vs {local_protocol}) and returned an answer this kernel cannot decode; update this kernel before retrying."
            ),
            _ => "The peer kernel runs a newer Chariox release and returned an answer this kernel cannot decode; update this kernel before retrying.".to_owned(),
        };
        return failure_with_message(PEER_RESPONSE_UNREADABLE, message);
    }
    failure("provider_account_copy_unavailable")
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

pub enum AccountCopyInstall {
    Fresh(ProviderAccountCopyReceipt),
    Replay(ProviderAccountCopyReceipt),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_source: Option<crate::account_profile::ProviderAccountLabelSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_stamp: Option<crate::account_profile::AccountLabelStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_mode: Option<crate::account_profile::ClaudeAccountMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_mode_stamp: Option<crate::account_profile::AccountLabelStamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyReceipt {
    pub operation_id: String,
    pub provider: String,
    pub source_profile_id: String,
    pub target_kernel_id: String,
    pub account_profile: String,
}

impl ProviderAccountCopyReceipt {
    pub fn installed(binding: &ProviderAccountCopyBinding) -> Self {
        Self {
            operation_id: binding.operation_id.clone(),
            provider: binding.provider.clone(),
            source_profile_id: binding.source_profile_id.clone(),
            target_kernel_id: binding.target_kernel_id.clone(),
            account_profile: binding.target_profile_id(),
        }
    }
}

/// Serialized only inside the encrypted kernel-to-kernel request. The binding's
/// provider identifies a Claude setup token, a single native auth file, or a
/// versioned bundle of native login files.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderAccountCopyCredential {
    value: String,
    /// When a setup token was issued. The request carries it beside the credential
    /// (`token_issued_at_ms`), because the credential itself is one opaque string.
    #[serde(skip)]
    token_issued_at_ms: Option<u64>,
}

impl ProviderAccountCopyCredential {
    pub fn new(value: String) -> Self {
        Self {
            value,
            token_issued_at_ms: None,
        }
    }
    pub fn issued_at(mut self, token_issued_at_ms: Option<u64>) -> Self {
        self.token_issued_at_ms = token_issued_at_ms;
        self
    }
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn token_issued_at_ms(&self) -> Option<u64> {
        self.token_issued_at_ms
    }
}
impl std::fmt::Debug for ProviderAccountCopyCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}
impl Drop for ProviderAccountCopyCredential {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

pub fn failure(code: &'static str) -> crate::error::DaemonError {
    failure_with_message(code, failure_message(code))
}

pub fn failure_with_message(
    code: &'static str,
    message: impl Into<String>,
) -> crate::error::DaemonError {
    crate::error::DaemonError::ProviderAccountCopy {
        code,
        message: message.into(),
        retryable: matches!(
            code,
            "provider_account_copy_unavailable"
                | "provider_account_copy_vault_locked"
                | "provider_account_copy_target_vault_locked"
                | "provider_account_copy_vault_unreadable"
                | "provider_account_copy_target_vault_unreadable"
                | "provider_account_copy_target_credential_unreadable"
                | "provider_account_copy_cli_missing"
                | "provider_account_copy_install_failed"
                | TRANSFER_SIGN_IN_REQUIRED
        ),
    }
}

/// Why the Vault gave no stored login: a locked Vault is the owner's to unlock.
/// Anything else (a missing record, an unreadable file) is a different problem
/// and must not be reported as a lock.
pub fn credential_read_failure(error: &crate::error::DaemonError) -> crate::error::DaemonError {
    if crate::secret::is_chariox_vault_locked_error(error) {
        failure("provider_account_copy_vault_locked")
    } else {
        failure("provider_account_copy_credential_unreadable")
    }
}

pub fn failure_message(code: &str) -> &'static str {
    match code {
        "provider_account_copy_unauthorized" => "Account copy requires enrolled kernels with the same owner, realm and pinned keys.",
        "provider_account_copy_profile" => "Select an exact authenticated account on the source kernel. If it is missing or signed out, sign in there and retry the copy.",

        "provider_account_copy_unavailable" => "The target kernel is unavailable; reconnect it and retry the same operation.",
        "provider_account_copy_unsupported" => "Upgrade the target kernel to support provider account copy before retrying.",
        PEER_RESPONSE_UNREADABLE => "The peer kernel runs a newer Chariox release and returned an answer this kernel cannot decode; update this kernel before retrying.",
        "provider_account_copy_provider_unsupported" => "Copying accounts for this provider is not supported yet.",
        "provider_account_copy_vault_locked" => "Unlock the kernel Vault through Chariox, then retry the same account copy.",
        "provider_account_copy_target_vault_locked" => "The receiving kernel's Vault is locked; unlock it, then retry the same account copy. Nothing was copied.",
        "provider_account_copy_vault_unreadable" => "The kernel Vault could not be read; check that its file is present and readable, then retry the same account copy.",
        "provider_account_copy_target_vault_unreadable" => "The receiving kernel's Vault could not be read; check that its file is present and readable, then retry the same account copy. Nothing was copied.",
        "provider_account_copy_credential_unreadable" => "The account's stored login could not be read from the Vault; sign in to the account again, then retry.",
        "provider_account_copy_target_credential_unreadable" => "The receiving kernel could not read the copied login back from its Vault; retry the same account copy.",
        "provider_account_copy_cli_missing" => "The provider's command-line tool is not installed on the receiving kernel; install it there, then retry the same account copy. Nothing was copied.",
        "provider_account_copy_nested_confinement" => "The receiving kernel is already inside Bubblewrap (nested confinement) and cannot run the provider check. Start the receiving kernel outside Bubblewrap (for example as a host service or on a separate machine), then retry the account copy. Nothing was copied.",
        "provider_account_copy_confinement_unavailable" => "Provider confinement could not start on the receiving kernel, so the copied account could not be checked. Check Bubblewrap and user-namespace permissions on the receiving machine, then retry the account copy. Nothing was copied.",
        "provider_account_copy_replace_differs" => "This operation was already used with a different replace setting; start a new operation to copy with that setting.",
        "provider_account_copy_credential_too_large" => "The account's login is larger than an account copy carries (16 KiB). Nothing was copied.",

        "provider_account_copy_cancelled" => "Account copy was cancelled or expired; no login was transferred.",
        "provider_account_copy_conflict" => "A target profile or operation already exists; use a new operation with explicit replacement to replace the profile.",
        "provider_account_copy_rejected" => "The official provider rejected the account; sign in to the source account again.",
        "provider_account_copy_verification_failed" => "The official provider could not check the account; check its availability and retry.",
        "provider_account_copy_install_failed" => "Account installation did not finish; retry the same operation to recover.",
        TRANSFER_TARGET_NOT_OWNED => "This worker is not enrolled as your own kernel, so the Claude account was not copied to it. Enroll it under Machines, then send the prompt again.",
        TRANSFER_WORKER_OUTDATED => "This worker runs an older Chariox that cannot hold a copied Claude login. Update it, then send the prompt again. Nothing was sent.",
        TRANSFER_SIGN_IN_REQUIRED => "Claude needs a sign-in. Use the sign-in card in Chariox; your prompt continues afterwards.",
        _ => "Invalid provider account copy request.",
    }
}

/// A peer answered with a newer-release payload this kernel cannot decode.
/// Kept distinct from `provider_account_copy_unsupported` (an older target)
/// so callers never tell the user to upgrade the peer or claim nothing was sent.
pub const PEER_RESPONSE_UNREADABLE: &str = "provider_account_copy_peer_newer";

/// Row 577: the refusals a leased Claude launch can give, each naming one step.
pub const TRANSFER_TARGET_NOT_OWNED: &str = "provider_account_transfer_target_not_owned";
pub const TRANSFER_WORKER_OUTDATED: &str = "provider_account_transfer_worker_outdated";
pub const TRANSFER_SIGN_IN_REQUIRED: &str = "provider_account_transfer_sign_in_required";

pub fn is_public_code(code: &str) -> bool {
    matches!(
        code,
        TRANSFER_TARGET_NOT_OWNED
            | TRANSFER_WORKER_OUTDATED
            | TRANSFER_SIGN_IN_REQUIRED
            | PEER_RESPONSE_UNREADABLE
            | "provider_account_copy_unauthorized"
            | "provider_account_copy_profile"
            | "provider_account_copy_cancelled"
            | "provider_account_copy_unavailable"
            | "provider_account_copy_unsupported"
            | "provider_account_copy_provider_unsupported"
            | "provider_account_copy_vault_locked"
            | "provider_account_copy_target_vault_locked"
            | "provider_account_copy_vault_unreadable"
            | "provider_account_copy_target_vault_unreadable"
            | "provider_account_copy_credential_unreadable"
            | "provider_account_copy_target_credential_unreadable"
            | "provider_account_copy_cli_missing"
            | "provider_account_copy_nested_confinement"
            | "provider_account_copy_confinement_unavailable"
            | "provider_account_copy_replace_differs"
            | "provider_account_copy_credential_too_large"
            | "provider_account_copy_conflict"
            | "provider_account_copy_rejected"
            | "provider_account_copy_verification_failed"
            | "provider_account_copy_install_failed"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyOffer {
    pub source_kernel_id: String,
    pub source_machine_id: String,
    pub source_label: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub provider: String,
    pub account_profile: String,
    pub label: String,
}

/// A peer machine or kernel whose account-copy offers could not be checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyUnavailablePeer {
    pub machine_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kernel_ids: Vec<String>,
    pub peer_label: String,
    pub code: String,
    pub message: String,
}

pub fn copy_profile_id(
    source_kernel: &str,
    source_key: &str,
    provider: &str,
    source_profile: &str,
    target_kernel: &str,
) -> String {
    let digest = Sha256::digest(format!(
        "{source_kernel}\0{source_key}\0{provider}\0{source_profile}\0{target_kernel}"
    ));
    format!("copy-{digest:x}")[..45].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_kernel_with_the_opencode_capability_handles_an_opencode_copy() {
        let base = vec![PROVIDER_ACCOUNT_COPY_CAPABILITY.to_string()];
        let with = vec![
            PROVIDER_ACCOUNT_COPY_CAPABILITY.to_string(),
            PROVIDER_ACCOUNT_COPY_OPENCODE_CAPABILITY.to_string(),
        ];
        for provider in ["claude", "codex"] {
            assert!(kernel_handles_copy_of(provider, &base));
        }
        assert!(!kernel_handles_copy_of("opencode", &base));
        assert!(kernel_handles_copy_of("opencode", &with));
    }

    #[test]
    fn only_a_kernel_with_the_antigravity_capability_handles_an_antigravity_copy() {
        let base = vec![PROVIDER_ACCOUNT_COPY_CAPABILITY.to_string()];
        let opencode_only = vec![
            PROVIDER_ACCOUNT_COPY_CAPABILITY.to_string(),
            PROVIDER_ACCOUNT_COPY_OPENCODE_CAPABILITY.to_string(),
        ];
        let with = vec![
            PROVIDER_ACCOUNT_COPY_CAPABILITY.to_string(),
            PROVIDER_ACCOUNT_COPY_ANTIGRAVITY_CAPABILITY.to_string(),
        ];
        assert!(!kernel_handles_copy_of("antigravity", &base));
        assert!(!kernel_handles_copy_of("antigravity", &opencode_only));
        assert!(kernel_handles_copy_of("antigravity", &with));
    }

    #[test]
    fn the_new_refusals_are_public_and_say_what_to_do() {
        for code in [
            "provider_account_copy_vault_unreadable",
            "provider_account_copy_target_vault_unreadable",
            "provider_account_copy_credential_unreadable",
            "provider_account_copy_target_credential_unreadable",
            "provider_account_copy_cli_missing",
            "provider_account_copy_nested_confinement",
            "provider_account_copy_confinement_unavailable",
            "provider_account_copy_replace_differs",
            "provider_account_copy_credential_too_large",
        ] {
            assert!(is_public_code(code), "{code}");
            assert_ne!(
                failure_message(code),
                failure_message("invalid_request"),
                "{code}"
            );
        }
        assert!(!failure_message("provider_account_copy_cli_missing").contains("Claude"));
    }

    #[test]
    fn an_opencode_copy_between_two_kernels_is_a_valid_binding() {
        let binding = ProviderAccountCopyBinding {
            operation_id: "op".into(),
            provider: "opencode".into(),
            source_profile_id: "profile".into(),
            source_kernel_id: "source".into(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: "target".into(),
            target_key_thumbprint: "b".repeat(64),
            replace: false,
        };
        binding.validate().unwrap();
    }

    #[test]
    fn target_peer_protocol_accepts_equal_or_newer_and_refuses_older_with_reason() {
        let required = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        let pong = |daemon_id: &str, version: Option<u32>| {
            crate::transport::relay_peer::RelayPeerResponse::Pong {
                value: "provider-account-copy".into(),
                daemon_id: daemon_id.into(),
                relay_peer_protocol_version: version,
            }
        };

        // Equal and newer target peer protocols are accepted.
        assert!(
            check_target_peer_protocol("target", &pong("target", Some(required)), required).is_ok()
        );
        assert!(check_target_peer_protocol(
            "target",
            &pong("target", Some(required + 1)),
            required
        )
        .is_ok());

        // Older target peer protocol is refused with the real version mismatch.
        let older =
            check_target_peer_protocol("target", &pong("target", Some(required - 1)), required)
                .expect_err("older target peer protocol must be refused");
        match older {
            crate::error::DaemonError::ProviderAccountCopy {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, "provider_account_copy_unsupported");
                assert!(!retryable);
                assert!(
                    message.contains(&format!("{}", required - 1))
                        && message.contains(&format!("{required}")),
                    "expected concrete peer protocol mismatch in message: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Missing version and mismatched daemon_id are also refused with concrete reasons.
        let missing = check_target_peer_protocol("target", &pong("target", None), required)
            .expect_err("missing peer protocol must be refused");
        assert!(
            missing
                .to_string()
                .contains("did not report a relay peer protocol version"),
            "unexpected message: {missing}"
        );

        let wrong_id =
            check_target_peer_protocol("target", &pong("other", Some(required)), required)
                .expect_err("mismatched daemon_id must be refused");
        assert!(
            wrong_id.to_string().contains("different kernel identity"),
            "unexpected message: {wrong_id}"
        );
    }

    #[test]
    fn undecodable_peer_reply_reports_newer_release_update_instead_of_unavailable() {
        let local = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
        let newer_unknown = serde_json::json!({
            "FutureProviderAccountCopyStatus": { "reason": "target_vault_locked" }
        })
        .to_string();
        let decode_err = crate::transport::relay_peer::open_peer_plaintext::<
            crate::transport::relay_peer::RelayPeerResponse,
        >(newer_unknown.as_bytes())
        .expect_err("unknown future variant must fail decode");
        let transport_err = crate::error::DaemonError::LocalTransport {
            operation: "decode relay peer response",
            message: decode_err.to_string(),
        };

        let mapped = peer_request_failure(&transport_err, Some(local + 5), local);
        match mapped {
            crate::error::DaemonError::ProviderAccountCopy {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, PEER_RESPONSE_UNREADABLE);
                assert!(!retryable);
                assert!(
                    message.contains("newer Chariox release")
                        && message.contains("update this kernel")
                        && message.contains(&format!("{}", local + 5))
                        && !message.to_ascii_lowercase().contains("unavailable"),
                    "unexpected decode failure message: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Temporary peer connection decode failure without prior Ping version also names newer release.
        let temp_decode_err = crate::error::DaemonError::LocalTransport {
            operation: "decode temporary relay peer response",
            message: "unknown variant".into(),
        };
        let mapped_temp = peer_request_failure(&temp_decode_err, None, local);
        match mapped_temp {
            crate::error::DaemonError::ProviderAccountCopy { code, message, .. } => {
                assert_eq!(code, PEER_RESPONSE_UNREADABLE);
                assert!(message.contains("newer Chariox release"));
                assert!(message.contains("update this kernel"));
                assert!(!message.to_ascii_lowercase().contains("unavailable"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Genuine transport errors still map to retryable provider_account_copy_unavailable.
        let net_err = crate::error::DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "connection reset".into(),
        };
        let mapped_net = peer_request_failure(&net_err, Some(local + 5), local);
        match mapped_net {
            crate::error::DaemonError::ProviderAccountCopy {
                code, retryable, ..
            } => {
                assert_eq!(code, "provider_account_copy_unavailable");
                assert!(retryable);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn only_claude_account_copy_uses_target_vault() {
        assert!(copy_uses_target_vault("claude"));
        for provider in ["codex", "opencode", "antigravity"] {
            assert!(
                !copy_uses_target_vault(provider),
                "{provider} account copy lives in its native store and must not depend on target Vault"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyWait {
    pub operation_id: String,
    pub source_kernel_id: String,
    pub target_kernel_id: String,
    pub target_label: String,
    pub expires_at_ms: u64,
}

impl ProviderAccountCopyWait {
    pub fn matches(&self, binding: &ProviderAccountCopyBinding) -> bool {
        self.operation_id == binding.operation_id
            && self.source_kernel_id == binding.source_kernel_id
            && self.target_kernel_id == binding.target_kernel_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderAccountCopyProgress {
    WaitingForUnlock { wait: ProviderAccountCopyWait },
    Installed { receipt: ProviderAccountCopyReceipt },
    Failed { operation_id: String, code: String },
}

pub enum ProviderAccountCopyOutcome {
    Installed(ProviderAccountCopyReceipt),
    Waiting(ProviderAccountCopyWait),
}

impl ProviderAccountCopyOutcome {
    pub fn into_response(self) -> crate::local::LocalDaemonResponse {
        match self {
            Self::Installed(receipt) => {
                crate::local::LocalDaemonResponse::ProviderAccountCopied { receipt }
            }
            Self::Waiting(wait) => {
                crate::local::LocalDaemonResponse::ProviderAccountCopyWaiting { wait }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountCopyUnlockRequest {
    pub interaction_id: String,
    pub expires_at_ms: u64,
}
