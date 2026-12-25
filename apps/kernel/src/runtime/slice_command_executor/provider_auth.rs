use crate::account_profile::{
    ProviderAccountMaterializationState, ProviderAccountMaterializationStatus,
    ProviderAccountMaterializationTargetKind, ProviderAccountProfile,
};
use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;
use crate::slice_provider_auth::{SliceProviderAuthState, SliceProviderAuthSummary};

const WORKER_LOST_COPY: &str = "the worker no longer holds the account copy";

/// Row 583: install every authenticated owner provider account onto a newly started local Docker
/// slice through the tracked account-copy path, recording `Copy/Materialized` and updating
/// `slice.provider_auth`. Accounts already installed at `discovered.kernel_id` are reused without
/// re-copying; zero owner accounts is a clean no-op.
pub(super) async fn install_owner_provider_accounts_on_local_docker_slice(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    slice: &crate::slice::SliceRecord,
    discovered: &chariox_relay::protocol::RelayKernelPresence,
) -> Result<(), DaemonError> {
    let owner = runtime_state.provider_account_authority_owner_user_id(owner_user_id);
    let registry = runtime_state.provider_account_profile_registry().clone();
    let accounts = crate::runtime::provider_account_portability::all_authenticated_owner_accounts(
        &registry, &owner,
    )?;
    if accounts.is_empty() {
        return Ok(());
    }
    let config = runtime_state.config_snapshot().await;
    let target_key_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&discovered.public_key);
    let mut provider_auth = runtime_state.resolve_slice(&slice.id)?.provider_auth;
    let mut provider_auth_changed = false;

    for account in accounts {
        let profile = registry.get(&owner, &account.provider, &account.account_profile)?;
        if !profile.is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            &discovered.kernel_id,
        ) {
            runtime_state.record_slice_audit_event(
                slice,
                "auth.install",
                "accepted",
                Some(&account.provider),
                None,
            )?;
            let recovery =
                lost_slice_copy_generation(&profile.materializations, &discovered.kernel_id);
            let operation_id = slice_install_copy_operation_id(
                &config.daemon_id,
                &account.provider,
                &profile.profile_id,
                &discovered.kernel_id,
                recovery,
            );
            let copy_request = crate::local::CopyProviderAccountToKernelRequest {
                provider: account.provider.clone(),
                account_profile: profile.profile_id.clone(),
                operation_id,
                target_kernel_id: discovered.kernel_id.clone(),
                target_key_thumbprint: target_key_thumbprint.clone(),
                replace: false,
            };
            let copy_result = runtime_state
                .copy_provider_account_to_kernel(owner_user_id, copy_request)
                .await
                .map_err(|error| {
                    map_slice_install_copy_error(error, &account.provider, &profile.profile_id)
                });
            let installed = copy_result.is_ok();
            if installed || recovery.is_none() {
                registry.update_materialization_status(
                    &owner,
                    &account.provider,
                    &profile.profile_id,
                    ProviderAccountMaterializationStatus {
                        target_kind: ProviderAccountMaterializationTargetKind::Copy,
                        target_ref: discovered.kernel_id.clone(),
                        state: if installed {
                            ProviderAccountMaterializationState::Materialized
                        } else {
                            ProviderAccountMaterializationState::Error
                        },
                        observed_at_ms: crate::session::unix_epoch_ms(),
                        last_error: copy_result
                            .as_ref()
                            .err()
                            .map(|_| "the account copy to the slice did not finish".to_string()),
                    },
                )?;
            }
            if let Err(error) = copy_result {
                if provider_auth_changed {
                    let _ = runtime_state.set_slice_provider_auth(&slice.id, provider_auth);
                }
                let _ = runtime_state.record_slice_audit_event(
                    slice,
                    "auth.install",
                    "failed",
                    Some(&account.provider),
                    Some(&error.to_string()),
                );
                return Err(error);
            }
            runtime_state.record_slice_audit_event(
                slice,
                "auth.install",
                "completed",
                Some(&account.provider),
                None,
            )?;
        }

        let summary = slice_provider_auth_summary_from_profile(&profile);
        let updated = merge_profile_scoped_provider_auth(
            provider_auth.clone(),
            &profile.provider,
            &profile.profile_id,
            vec![summary],
        );
        if updated != provider_auth {
            provider_auth = updated;
            provider_auth_changed = true;
        }
    }

    if provider_auth_changed {
        runtime_state.set_slice_provider_auth(&slice.id, provider_auth)?;
    }
    Ok(())
}

fn slice_install_copy_operation_id(
    home_kernel_id: &str,
    provider: &str,
    home_profile_id: &str,
    worker_kernel_id: &str,
    recovery: Option<u64>,
) -> String {
    use sha2::Digest;
    let mut input = format!("{home_kernel_id}\0{provider}\0{home_profile_id}\0{worker_kernel_id}");
    if let Some(recorded_at_ms) = recovery {
        input.push_str(&format!("\0recovery-{recorded_at_ms}"));
    }
    format!(
        "slice-install-{}",
        &format!("{:x}", sha2::Sha256::digest(input))[..32]
    )
}

fn lost_slice_copy_generation(
    materializations: &[ProviderAccountMaterializationStatus],
    worker_kernel_id: &str,
) -> Option<u64> {
    materializations
        .iter()
        .find(|status| {
            status.target_kind == ProviderAccountMaterializationTargetKind::Copy
                && status.target_ref == worker_kernel_id
                && status.state == ProviderAccountMaterializationState::Error
                && status.last_error.as_deref() == Some(WORKER_LOST_COPY)
        })
        .map(|status| status.observed_at_ms)
}

fn slice_provider_auth_summary_from_profile(
    profile: &ProviderAccountProfile,
) -> SliceProviderAuthSummary {
    let email = profile
        .identity_summary
        .as_deref()
        .filter(|value| value.contains('@'))
        .map(str::to_string);
    let account_id = profile
        .identity_summary
        .as_deref()
        .filter(|value| !value.contains('@'))
        .map(str::to_string);
    SliceProviderAuthSummary {
        provider: profile.provider.clone(),
        account_profile: profile.profile_id.clone(),
        state: SliceProviderAuthState::Authenticated,
        auth_type: None,
        account_id,
        email,
        organization_id: None,
        organization_name: None,
        subscription_type: profile.plan.clone(),
        source: "provider_account_copy".to_string(),
    }
}

fn map_slice_install_copy_error(
    error: DaemonError,
    provider: &str,
    profile_id: &str,
) -> DaemonError {
    match error {
        DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_profile",
            ..
        } => DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_profile",
            message: format!(
                "your {provider} account `{profile_id}` cannot be copied as it is. Sign in to it again in Provider Accounts so its login can travel, then start the slice again."
            ),
            retryable: false,
        },
        other => other,
    }
}

pub(super) fn normalized_slice_provider(provider: &str) -> Result<String, DaemonError> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err(DaemonError::LocalTransport {
            operation: "slice.auth.provider",
            message: "provider must not be empty".to_string(),
        });
    }
    if provider == "all" {
        return Ok(provider.to_string());
    }
    if provider == "github" {
        return Ok(provider.to_string());
    }
    if let Some(provider_family) = crate::provider::canonical_provider_family(provider) {
        return Ok(provider_family.to_string());
    }
    match provider {
        value if value.starts_with("opencode:") && value.len() > "opencode:".len() => {
            Ok(value.to_string())
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "slice.auth.provider",
            message: format!("unsupported slice provider `{provider}`"),
        }),
    }
}

pub(super) fn scoped_provider_auth_summaries(
    provider: &str,
    summaries: Vec<SliceProviderAuthSummary>,
) -> Vec<SliceProviderAuthSummary> {
    summaries
        .into_iter()
        .filter(|summary| slice_auth_summary_matches_provider(&summary.provider, provider))
        .collect()
}

pub(super) fn merge_profile_scoped_provider_auth(
    existing: Vec<SliceProviderAuthSummary>,
    provider: &str,
    account_profile: &str,
    imported: Vec<SliceProviderAuthSummary>,
) -> Vec<SliceProviderAuthSummary> {
    let mut merged = existing
        .into_iter()
        .filter(|summary| {
            !slice_auth_summary_matches_provider(&summary.provider, provider)
                || summary.account_profile != account_profile
        })
        .collect::<Vec<_>>();
    merged.extend(imported);
    merged
}

pub(super) fn merge_detected_provider_auth(
    existing: Vec<SliceProviderAuthSummary>,
    detected: Vec<SliceProviderAuthSummary>,
) -> Vec<SliceProviderAuthSummary> {
    let failed_providers = existing
        .iter()
        .filter(|summary| summary.source == "provider_auth_failure")
        .map(|summary| summary.provider.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let detected = detected.into_iter().filter(|summary| {
        !failed_providers.contains(&summary.provider)
            || summary.source != "slice_provider_auth_file"
    });
    crate::slice_provider_auth::merge_provider_auth_summaries(
        existing.into_iter().chain(detected).collect(),
    )
}

pub(super) fn slice_auth_summary_matches_provider(
    summary_provider: &str,
    requested_provider: &str,
) -> bool {
    if requested_provider == "all" {
        return true;
    }
    if requested_provider == "opencode" {
        return summary_provider == "opencode" || summary_provider.starts_with("opencode:");
    }
    summary_provider == requested_provider
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use crate::slice_provider_auth::{SliceProviderAuthState, SliceProviderAuthSummary};

    use super::{merge_detected_provider_auth, normalized_slice_provider};

    #[test]
    fn normalizes_claude_provider_modes_to_slice_auth_provider() {
        assert_eq!(
            normalized_slice_provider("claude-headless").unwrap(),
            "claude"
        );
        assert_eq!(normalized_slice_provider("claude-p").unwrap(), "claude");
        assert_eq!(
            normalized_slice_provider("antigravity").unwrap(),
            "antigravity"
        );
        assert_eq!(normalized_slice_provider("github").unwrap(), "github");
    }

    #[test]
    fn detected_slice_auth_adds_new_provider_without_losing_existing_metadata() {
        let existing = SliceProviderAuthSummary {
            provider: "claude".to_string(),
            account_profile: "default".to_string(),
            state: SliceProviderAuthState::Authenticated,
            auth_type: Some("claude.ai".to_string()),
            account_id: Some("claude-account".to_string()),
            email: Some("work@example.com".to_string()),
            organization_id: None,
            organization_name: None,
            subscription_type: None,
            source: "existing".to_string(),
        };
        let detected = SliceProviderAuthSummary {
            provider: "opencode".to_string(),
            account_profile: "default".to_string(),
            state: SliceProviderAuthState::Configured,
            auth_type: None,
            account_id: None,
            email: None,
            organization_id: None,
            organization_name: None,
            subscription_type: None,
            source: "slice_provider_auth_file".to_string(),
        };

        let merged = merge_detected_provider_auth(vec![existing], vec![detected]);

        assert_eq!(merged.len(), 2);
        let claude = merged
            .iter()
            .find(|summary| summary.provider == "claude")
            .unwrap();
        assert_eq!(claude.email.as_deref(), Some("work@example.com"));
        assert!(merged.iter().any(|summary| summary.provider == "opencode"));
    }

    #[test]
    fn auth_file_presence_does_not_override_a_runtime_auth_failure() {
        let failed = SliceProviderAuthSummary {
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
            state: SliceProviderAuthState::NotConfigured,
            auth_type: None,
            account_id: None,
            email: None,
            organization_id: None,
            organization_name: None,
            subscription_type: None,
            source: "provider_auth_failure".to_string(),
        };
        let detected = SliceProviderAuthSummary {
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
            state: SliceProviderAuthState::Configured,
            auth_type: None,
            account_id: None,
            email: None,
            organization_id: None,
            organization_name: None,
            subscription_type: None,
            source: "slice_provider_auth_file".to_string(),
        };

        let merged = merge_detected_provider_auth(vec![failed], vec![detected]);

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].state, SliceProviderAuthState::NotConfigured);
        assert_eq!(merged[0].source, "provider_auth_failure");
    }
}
