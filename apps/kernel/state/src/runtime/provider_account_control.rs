// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::PathBuf;

use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::provider::ProviderRunState;
use crate::runtime::state::KernelRuntimeState;

pub async fn execute_provider_account_request(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let owner_user_id = match &request {
        LocalDaemonRequest::GetProviderAccountProfile(request) => runtime_state
            .provider_account_owner_for_profile_read(
                owner_user_id,
                &request.provider,
                &request.account_profile,
            )?,
        _ => runtime_state.provider_account_authority_owner_user_id(owner_user_id),
    };
    let invalidates_catalog = !matches!(
        request,
        LocalDaemonRequest::ListProviderAccountProfiles(_)
            | LocalDaemonRequest::GetProviderUsageSnapshot(_)
            | LocalDaemonRequest::GetProviderAccountProfile(_)
    );
    // A reading older than five minutes is renewed before the answer, so
    // callers that pick accounts from it never act on a stale meter.
    match &request {
        LocalDaemonRequest::ListProviderAccountProfiles(listed) => {
            runtime_state
                .provider_usage_refresher()
                .refresh_stale_for_request(&owner_user_id, listed.provider.as_deref())
                .await;
        }
        LocalDaemonRequest::GetProviderUsageSnapshot(_) => {
            runtime_state
                .provider_usage_refresher()
                .refresh_stale_for_request(&owner_user_id, None)
                .await;
        }
        _ => {}
    }
    let registry = runtime_state.provider_account_profile_registry().clone();
    let config = runtime_state.config_snapshot().await;
    let runtime_for_checks = runtime_state.clone();
    let response = match request {
        LocalDaemonRequest::RemoveProviderAccountProfile(request) => {
            execute_profile_removal(
                runtime_state,
                &registry,
                &owner_user_id,
                request.provider,
                request.account_profile,
                None,
            )
            .await
        }
        LocalDaemonRequest::UndoRemoveProviderAccountProfile(request) => {
            execute_undo_profile_removal(&registry, &owner_user_id, request.removal_id).await
        }
        LocalDaemonRequest::DeleteProviderAccountProfileData(request) => {
            execute_profile_removal(
                runtime_state,
                &registry,
                &owner_user_id,
                request.provider,
                request.account_profile,
                Some(request.confirmation_profile_id),
            )
            .await
        }
        request => tokio::task::spawn_blocking(move || {
            match request {
        LocalDaemonRequest::GetProviderUsageSnapshot(_) => {
            let mut accounts = registry.usage_accounts(&owner_user_id, &config.host_machine_id)?;
            let history = runtime_for_checks.operational_history_store();
            let now_ms = crate::session::unix_epoch_ms();
            for account in &mut accounts {
                let since_ms =
                    crate::history::usage_rates::primary_rolling_meter(&account.usage, now_ms).map(
                        |meter| {
                            let (window_start_ms, _) =
                                crate::history::usage_rates::current_window_bounds(meter, now_ms);
                            window_start_ms.min(now_ms.saturating_sub(
                                crate::history::usage_rates::RATE_WINDOW_SECS * 1_000,
                            ))
                        },
                    );
                let turns = history
                    .account_usage_turn_records(&account.provider, &account.profile_id, since_ms)
                    .unwrap_or_default();
                let samples = history
                    .account_usage_samples(&owner_user_id, &account.provider, &account.profile_id)
                    .unwrap_or_default();
                account.summary = crate::history::usage_rates::compute_account_summary(
                    &account.usage,
                    &turns,
                    &samples,
                    now_ms,
                );
                if let Some(summary) = account.summary.as_mut() {
                    for entry in &mut summary.top_agents {
                        let (session_alias, agent_label) = runtime_for_checks
                            .usage_agent_and_session_labels(&entry.session_id, &entry.agent_id);
                        entry.session_alias = session_alias;
                        entry.agent_label = agent_label;
                    }
                }
                account.alert = runtime_for_checks
                    .durable_state_store()
                    .usage_alert_rule_for_target(
                        &owner_user_id,
                        &crate::local::UsageAlertTarget::Account {
                            provider: account.provider.clone(),
                            profile_id: account.profile_id.clone(),
                        },
                    )
                    .ok()
                    .flatten()
                    .map(|rule| rule.to_public());
            }
            Ok(LocalDaemonResponse::ProviderUsageSnapshot { accounts })
        }
        LocalDaemonRequest::ListProviderAccountProfiles(request) => {
            let mut profiles = registry.list(&owner_user_id, request.provider.as_deref())?;
            crate::runtime::provider_account_portability::mark_context_transfer(
                &owner_user_id,
                &registry,
                &config.user_config.credential_vault,
                &mut profiles,
            )?;
            crate::runtime::provider_account_portability::mark_preferred_login_method(
                &owner_user_id,
                &registry,
                runtime_for_checks.runs_on_managed_machine(),
                &mut profiles,
            );
            Ok(LocalDaemonResponse::ProviderAccountProfilesListed {
                profiles,
                copies: runtime_for_checks.provider_account_copy_progress(&owner_user_id),
                pending_removals: registry.list_pending_removals(
                    &owner_user_id,
                    request.provider.as_deref(),
                    crate::session::unix_epoch_ms(),
                )?,
            })
        }
        LocalDaemonRequest::GetProviderAccountProfile(request) => {
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile: registry.get(
                    &owner_user_id,
                    &request.provider,
                    &request.account_profile,
                )?,
            })
        }
        LocalDaemonRequest::CreateProviderAccountProfile(request) => {
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile: registry.create_managed(
                    &owner_user_id,
                    &request.provider,
                    &request.label,
                )?,
            })
        }
        LocalDaemonRequest::LinkProviderAccountProfile(request) => {
            let path = PathBuf::from(request.path);
            let profile =
                registry.link_existing(&owner_user_id, &request.provider, &request.label, &path)?;
            // Other kernels of this OS user can reuse a root that lives outside any
            // kernel's private home. Failing to publish it never fails the link.
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                let private_root = config
                    .account_profile_registry_path()
                    .parent()
                    .map(PathBuf::from)
                    .unwrap_or_default();
                if let Err(error) = crate::provider_discovery::record_machine_location(
                    &home,
                    &private_root,
                    &request.provider,
                    &path,
                ) {
                    crate::logging::warn_with_fields(
                        "daemon.account_profile",
                        "linked account location was not published for other kernels",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
            }
            Ok(LocalDaemonResponse::ProviderAccountProfile { profile })
        }
        LocalDaemonRequest::ImportNativeProviderAccountProfile(request) => {
            let native_owner = runtime_for_checks
                .provider_account_authority_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
            if owner_user_id != native_owner {
                return Err(DaemonError::LocalTransport {
                    operation: "import native account profile",
                    message:
                        "only the provider-account authority owner may import a host-native account"
                            .to_string(),
                });
            }
            let home = std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "import native account profile",
                    message: "the kernel host HOME must be an absolute path".to_string(),
                })?;
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile: registry.import_native_default(
                    &owner_user_id,
                    &request.provider,
                    &home,
                )?,
            })
        }
        LocalDaemonRequest::RenameProviderAccountProfile(request) => {
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile: registry.rename(
                    &owner_user_id,
                    &request.provider,
                    &request.account_profile,
                    &request.label,
                )?,
            })
        }
        LocalDaemonRequest::SetDefaultProviderAccountProfile(request) => {
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile: registry.set_default(
                    &owner_user_id,
                    &request.provider,
                    &request.account_profile,
                )?,
            })
        }
        LocalDaemonRequest::RefreshProviderAccountProfile(request) => {
            Ok(LocalDaemonResponse::ProviderAccountProfile {
                profile:
                    crate::local::provider_requests::refresh_provider_account_profile_explicitly(
                        &registry,
                        &owner_user_id,
                        &request.provider,
                        &request.account_profile,
                        &config,
                    )?,
            })
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "provider account request",
            message: "unsupported provider account request".to_string(),
        }),
        }
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "provider account request",
            message: error.to_string(),
        })?,
    };
    if invalidates_catalog {
        runtime_state
            .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        runtime_state.record_room_list_change();
    }
    if let Err(error) = &response {
        crate::logging::warn_with_fields(
            "daemon.account_profile",
            "Provider account request failed",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    if let Ok(
        LocalDaemonResponse::ProviderAccountProfile { profile }
        | LocalDaemonResponse::ProviderAccountProfileRemovalUndone { profile, .. },
    ) = &response
    {
        runtime_state
            .reconcile_provider_account_sign_in_notice(profile)
            .await?;
    }
    if let Ok(
        LocalDaemonResponse::ProviderAccountProfileRemoved {
            profile,
            pending_removal: None,
        }
        | LocalDaemonResponse::ProviderAccountProfileDataDeleted { profile },
    ) = &response
    {
        runtime_state.clear_provider_account_sign_in_notice(profile)?;
    }
    if let Ok(LocalDaemonResponse::ProviderAccountProfilesListed { profiles, .. }) = &response {
        for profile in profiles {
            runtime_state
                .reconcile_provider_account_sign_in_notice(profile)
                .await?;
        }
    }
    response
}

fn invalidate_profile_endpoint(owner_user_id: &str, provider: &str, account_profile: &str) {
    if let Some(descriptor) = crate::provider::canonical_provider_family(provider)
        .and_then(crate::provider::provider_descriptor)
    {
        (descriptor.invalidate_account_cache)(owner_user_id, account_profile);
    }
}

async fn execute_profile_removal(
    runtime_state: &KernelRuntimeState,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: String,
    account_profile: String,
    confirmation_profile_id: Option<String>,
) -> Result<LocalDaemonResponse, DaemonError> {
    // Serialize with StartProviderLogin so a new login cannot start on the profile
    // between cancelling active workflows and removing/deleting the registration.
    let _start_serial = runtime_state
        .provider_login_process_store()
        .serialize_start()
        .await;
    let config = runtime_state.config_snapshot().await;
    let (profile, expected) = {
        let config = config.clone();
        let runtime_for_checks = runtime_state.clone();
        let registry = registry.clone();
        let owner_user_id = owner_user_id.to_string();
        let provider = provider.clone();
        let account_profile = account_profile.clone();
        let confirmation_profile_id = confirmation_profile_id.clone();
        tokio::task::spawn_blocking(move || {
            let profile = registry.get(&owner_user_id, &provider, &account_profile)?;
            if let Some(confirmation_profile_id) = confirmation_profile_id.as_deref() {
                registry.ensure_managed_profile_deletable(
                    &owner_user_id,
                    &provider,
                    &account_profile,
                    confirmation_profile_id,
                )?;
            } else {
                registry.ensure_profile_removable(
                    &owner_user_id,
                    &provider,
                    &account_profile,
                    false,
                )?;
            }
            agents_of_removed_profile(&runtime_for_checks, &registry, &owner_user_id, &profile)?;
            let expected = registry.prepare_local_removal(
                &config,
                &owner_user_id,
                &profile.provider,
                &profile.profile_id,
            )?;
            Ok::<_, DaemonError>((profile, expected))
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "provider account request",
            message: error.to_string(),
        })??
    };
    crate::runtime::provider_auth_control::cancel_running_provider_logins_for_profile(
        runtime_state,
        owner_user_id,
        &profile.provider,
        &profile.profile_id,
    )
    .await?;
    let runtime_for_checks = runtime_state.clone();
    let registry = registry.clone();
    let owner_user_id = owner_user_id.to_string();
    tokio::task::spawn_blocking(move || {
        let gate = registry.copy_logout_gate(
            &owner_user_id,
            &profile.provider,
            &profile.profile_id,
            crate::account_profile::CopyLogoutRole::Logout,
        )?;
        let _copy_guard = gate.as_ref().map(|gate| gate.lock(&registry)).transpose()?;
        let target_profile = if confirmation_profile_id.is_some() {
            account_profile.as_str()
        } else {
            profile.profile_id.as_str()
        };
        if let Some(confirmation_profile_id) = confirmation_profile_id.as_deref() {
            registry.ensure_managed_profile_deletable(
                &owner_user_id,
                &profile.provider,
                target_profile,
                confirmation_profile_id,
            )?;
        } else {
            registry.ensure_profile_removable(
                &owner_user_id,
                &profile.provider,
                target_profile,
                false,
            )?;
        }
        let collect_agents = || -> Result<
            (
                Vec<crate::account_profile::PendingRemovalAgentFallback>,
                Vec<String>,
            ),
            DaemonError,
        > {
            // The one permitted binding is an idle, never-signed-in trial. Capture
            // its references while the name and default still resolve to this ID.
            let agents = agents_of_removed_profile(
                &runtime_for_checks,
                &registry,
                &owner_user_id,
                &profile,
            )?;
            let mut aliases = Vec::new();
            if agents.is_empty() {
                ensure_profile_idle(
                    &runtime_for_checks,
                    &registry,
                    &owner_user_id,
                    &profile.provider,
                    target_profile,
                )?;
            } else {
                for name in [
                    profile.profile_id.as_str(),
                    profile.label.as_str(),
                    "default",
                ] {
                    if account_profile_reference_matches(
                        &registry,
                        &owner_user_id,
                        &profile.provider,
                        name,
                        &profile.profile_id,
                    ) {
                        aliases.push(name.to_string());
                    }
                }
            }
            invalidate_profile_endpoint(&owner_user_id, &profile.provider, &profile.profile_id);
            let fallback_agents = agents
                .into_iter()
                .map(|(session_id, agent_id, agent_label)| {
                    crate::account_profile::PendingRemovalAgentFallback {
                        session_id,
                        agent_id,
                        agent_label,
                    }
                })
                .collect();
            Ok((fallback_agents, aliases))
        };
        if confirmation_profile_id.is_some() {
            let (removed, (fallback_agents, aliases)) =
                registry.remove_local_account(&config, &expected, collect_agents)?;
            let agents = fallback_agents
                .into_iter()
                .map(|entry| (entry.session_id, entry.agent_id, entry.agent_label))
                .collect::<Vec<_>>();
            runtime_for_checks.fallback_broken_provider_account_agents(
                &agents,
                &profile.provider,
                &profile.label,
                |account_profile| aliases.iter().any(|alias| alias == account_profile.trim()),
            )?;
            let _ = runtime_for_checks
                .durable_state_store()
                .clear_usage_alert_rule(
                    &owner_user_id,
                    crate::local::UsageAlertTarget::Account {
                        provider: removed.provider.clone(),
                        profile_id: removed.profile_id.clone(),
                    },
                );
            Ok(LocalDaemonResponse::ProviderAccountProfileDataDeleted { profile: removed })
        } else {
            let now_ms = crate::session::unix_epoch_ms();
            let (removed, pending_removal) = registry.begin_undoable_local_removal(
                &config,
                &expected,
                now_ms,
                collect_agents,
            )?;
            Ok(LocalDaemonResponse::ProviderAccountProfileRemoved {
                profile: removed,
                pending_removal: Some(pending_removal),
            })
        }
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "provider account request",
        message: error.to_string(),
    })?
}

async fn execute_undo_profile_removal(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    removal_id: String,
) -> Result<LocalDaemonResponse, DaemonError> {
    let registry = registry.clone();
    let owner_user_id = owner_user_id.to_string();
    let now_ms = crate::session::unix_epoch_ms();
    let undone = tokio::task::spawn_blocking(move || {
        registry.undo_local_removal(&owner_user_id, &removal_id, now_ms)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "undo provider account removal",
        message: error.to_string(),
    })??;
    Ok(LocalDaemonResponse::ProviderAccountProfileRemovalUndone {
        profile: undone.profile,
        already_undone: undone.already_undone,
    })
}

fn apply_completed_provider_account_removals(
    runtime_state: &KernelRuntimeState,
    completed: Vec<crate::account_profile::CompletedLocalAccountRemoval>,
) -> bool {
    let registry = runtime_state.provider_account_profile_registry();
    let mut had_error = false;
    for entry in completed {
        let mut entry_ok = true;
        if !entry.fallback_agents.is_empty() {
            let label = entry
                .profile
                .as_ref()
                .map(|profile| profile.label.as_str())
                .unwrap_or(entry.profile_id.as_str());
            let agents = entry
                .fallback_agents
                .iter()
                .map(|item| {
                    (
                        item.session_id.clone(),
                        item.agent_id.clone(),
                        item.agent_label.clone(),
                    )
                })
                .collect::<Vec<_>>();
            let aliases = entry.fallback_aliases;
            if let Err(error) = runtime_state.fallback_broken_provider_account_agents(
                &agents,
                &entry.provider,
                label,
                |account_profile| aliases.iter().any(|alias| alias == account_profile.trim()),
            ) {
                tracing::warn!(%error, provider = %entry.provider, profile_id = %entry.profile_id, "Could not move agents off finalized removed account");
                entry_ok = false;
            }
        }
        if let Err(error) = runtime_state.durable_state_store().clear_usage_alert_rule(
            &entry.owner,
            crate::local::UsageAlertTarget::Account {
                provider: entry.provider.clone(),
                profile_id: entry.profile_id.clone(),
            },
        ) {
            tracing::warn!(%error, provider = %entry.provider, profile_id = %entry.profile_id, "Could not clear usage alert rule for finalized removed account");
            entry_ok = false;
        }
        if let Some(profile) = entry.profile.as_ref() {
            if let Err(error) = runtime_state.clear_provider_account_sign_in_notice(profile) {
                tracing::warn!(%error, provider = %entry.provider, profile_id = %entry.profile_id, "Could not clear sign-in notice for finalized removed account");
                entry_ok = false;
            }
        }
        if entry_ok {
            if let Err(error) = registry.acknowledge_runtime_cleanup(
                &entry.owner,
                &entry.provider,
                &entry.profile_id,
                entry.removal_id.as_deref(),
            ) {
                tracing::warn!(%error, provider = %entry.provider, profile_id = %entry.profile_id, "Could not persist runtime cleanup acknowledgement for removed account");
                had_error = true;
            }
        } else {
            had_error = true;
        }
    }
    had_error
}

/// Synchronously finalizes due account removals once `KernelRuntimeState` is constructed so
/// bootstrap finishes local cleanup and reconciles bound idle agents before the first request.
pub fn finalize_due_provider_account_removals_on_bootstrap(runtime_state: &KernelRuntimeState) {
    let config = runtime_state.config_projection_snapshot();
    let now_ms = crate::session::unix_epoch_ms();
    match runtime_state
        .provider_account_profile_registry()
        .finish_due_account_removals_at(&config, now_ms)
    {
        Ok((completed, failure)) => {
            if let Some(error) = failure {
                tracing::warn!(%error, "A removed account still needs local cleanup");
            }
            if !completed.is_empty() {
                let _ = apply_completed_provider_account_removals(runtime_state, completed);
                runtime_state.record_room_list_change();
            }
        }
        Err(error) => {
            tracing::warn!(%error, "Pending provider account removal bootstrap finalizer failed");
        }
    }
}

const FINALIZER_RETRY_BASE_MS: u64 = 1_000;
const FINALIZER_RETRY_MAX_MS: u64 = 30_000;

fn next_finalizer_retry_backoff_ms(prev_ms: u64) -> u64 {
    if prev_ms == 0 {
        FINALIZER_RETRY_BASE_MS
    } else {
        prev_ms.saturating_mul(2).min(FINALIZER_RETRY_MAX_MS)
    }
}

fn finalizer_wait_ms(
    deadline_ms: Option<u64>,
    now_ms: u64,
    had_error: bool,
    retry_backoff_ms: u64,
) -> Option<u64> {
    let retry_ms = retry_backoff_ms.max(FINALIZER_RETRY_BASE_MS);
    match deadline_ms {
        Some(deadline_ms) => {
            let remaining = deadline_ms.saturating_sub(now_ms);
            if remaining == 0 {
                Some(retry_ms)
            } else if had_error {
                // Retry the failing entry with backoff without delaying an earlier
                // healthy Undo deadline past its own expiry.
                Some(remaining.min(retry_ms))
            } else {
                Some(remaining)
            }
        }
        None if had_error => Some(retry_ms),
        None => None,
    }
}

async fn finalize_due_provider_account_removals_with_status(
    runtime_state: &KernelRuntimeState,
    now_ms: u64,
) -> Result<(usize, bool), DaemonError> {
    let registry = runtime_state.provider_account_profile_registry().clone();
    let config = runtime_state.config_snapshot().await;
    let (completed, failure) = tokio::task::spawn_blocking(move || {
        registry.finish_due_account_removals_at(&config, now_ms)
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "finalize pending provider account removals",
        message: error.to_string(),
    })??;
    let mut had_failure = failure.is_some();
    if let Some(error) = failure {
        tracing::warn!(%error, "A removed account still needs local cleanup");
    }
    let count = completed.len();
    if apply_completed_provider_account_removals(runtime_state, completed) {
        had_failure = true;
    }
    if count > 0 {
        runtime_state
            .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        runtime_state.record_room_list_change();
    }
    Ok((count, had_failure))
}

/// Finalizes all pending local provider account removals whose Undo window has expired at `now_ms`.
pub async fn finalize_due_provider_account_removals_at(
    runtime_state: &KernelRuntimeState,
    now_ms: u64,
) -> Result<usize, DaemonError> {
    let (count, _) =
        finalize_due_provider_account_removals_with_status(runtime_state, now_ms).await?;
    Ok(count)
}

/// Sleeps until the next pending account removal's Undo deadline (or until a new removal is
/// staged), finalizing due removals without polling while idle.
pub async fn run_provider_account_removal_finalizer(runtime_state: KernelRuntimeState) {
    let registry = runtime_state.provider_account_profile_registry().clone();
    let mut retry_backoff_ms = 0_u64;
    loop {
        let now_ms = crate::session::unix_epoch_ms();
        let had_error = match finalize_due_provider_account_removals_with_status(
            &runtime_state,
            now_ms,
        )
        .await
        {
            Ok((_, had_failure)) => had_failure,
            Err(error) => {
                tracing::warn!(%error, "Pending provider account removal finalizer failed");
                true
            }
        };
        let notified = registry.pending_removal_change_notified();
        tokio::pin!(notified);
        // Register the waiter before inspecting deadlines so a concurrent begin_undoable_local_removal
        // notify_waiters() cannot be missed between reading the deadline and awaiting.
        notified.as_mut().enable();
        let deadline_ms = registry.next_pending_removal_deadline_ms();
        let after_ms = crate::session::unix_epoch_ms();
        let overdue_remaining = deadline_ms.is_some_and(|d| d <= after_ms);
        if had_error || overdue_remaining {
            retry_backoff_ms = next_finalizer_retry_backoff_ms(retry_backoff_ms);
        } else {
            retry_backoff_ms = 0;
        }
        let Some(wait_ms) = finalizer_wait_ms(deadline_ms, after_ms, had_error, retry_backoff_ms)
        else {
            notified.await;
            continue;
        };
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {}
            _ = &mut notified => {}
        }
    }
}

fn ensure_profile_has_no_active_agents_or_runs(
    runtime_state: &KernelRuntimeState,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
    let profile = registry.get(owner_user_id, provider, profile_id)?;
    let bound_agents = bound_agent_bindings(
        &runtime_state.list_session_snapshots(),
        &profile.provider,
        |agent_owner_user_id| {
            runtime_state.provider_account_authority_owner_user_id(agent_owner_user_id)
                == owner_user_id
        },
        |account_profile| {
            account_profile_reference_matches(
                registry,
                owner_user_id,
                &profile.provider,
                account_profile,
                &profile.profile_id,
            )
        },
    );
    if !bound_agents.is_empty() {
        return Err(DaemonError::ProviderAccountInUse {
            message: format_in_use_agents_message(&bound_agents),
        });
    }
    if has_active_provider_run_for_profile(runtime_state, registry, owner_user_id, &profile) {
        return Err(DaemonError::ProviderAccountInUse {
            message: "An active run still uses this account. Stop it first.".to_string(),
        });
    }
    Ok(profile)
}

fn has_active_provider_run_for_profile(
    runtime_state: &KernelRuntimeState,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    profile: &crate::account_profile::ProviderAccountProfile,
) -> bool {
    runtime_state
        .provider_runs_for_external_session_attachment()
        .into_iter()
        .any(|run| {
            let run_owner_user_id =
                runtime_state.provider_account_authority_owner_user_id(run.owner_user_id());
            run_owner_user_id == owner_user_id
                && crate::provider::canonical_provider_family(run.provider())
                    == crate::provider::canonical_provider_family(&profile.provider)
                && account_profile_reference_matches(
                    registry,
                    &run_owner_user_id,
                    &profile.provider,
                    run.account_profile(),
                    &profile.profile_id,
                )
                && run.state() != ProviderRunState::Ended
        })
}

/// The agents that fall back to the default account when `profile` is removed: those of an account
/// whose sign-in never worked. Any other use of the account refuses the removal.
fn agents_of_removed_profile(
    runtime_state: &KernelRuntimeState,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    profile: &crate::account_profile::ProviderAccountProfile,
) -> Result<Vec<(String, String, String)>, DaemonError> {
    if has_active_provider_run_for_profile(runtime_state, registry, owner_user_id, profile) {
        return Err(DaemonError::ProviderAccountInUse {
            message: "An active run still uses this account. Stop it first.".to_string(),
        });
    }
    let bound = bound_agent_bindings(
        &runtime_state.list_session_snapshots(),
        &profile.provider,
        |agent_owner_user_id| {
            runtime_state.provider_account_authority_owner_user_id(agent_owner_user_id)
                == owner_user_id
        },
        |account_profile| {
            account_profile_reference_matches(
                registry,
                owner_user_id,
                &profile.provider,
                account_profile,
                &profile.profile_id,
            )
        },
    );
    if bound.is_empty() {
        return Ok(Vec::new());
    }
    let signing_in = runtime_state
        .provider_login_process_store()
        .has_running_for_profile(owner_user_id, &profile.provider, &profile.profile_id);
    // The other machine holds its own copy of a leased agent's account.
    if signing_in
        || bound.iter().any(|entry| entry.on_other_machine)
        || !registry.is_failed_sign_in_trial(
            owner_user_id,
            &profile.provider,
            &profile.profile_id,
        )?
    {
        return Err(DaemonError::ProviderAccountInUse {
            message: format_in_use_agents_message(&bound),
        });
    }
    Ok(bound
        .into_iter()
        .map(|entry| (entry.session_id, entry.agent_id, entry.agent_label))
        .collect())
}

pub fn ensure_profile_idle(
    runtime_state: &KernelRuntimeState,
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<(), DaemonError> {
    let profile = ensure_profile_has_no_active_agents_or_runs(
        runtime_state,
        registry,
        owner_user_id,
        provider,
        profile_id,
    )?;
    if runtime_state
        .provider_login_process_store()
        .has_running_for_profile(owner_user_id, &profile.provider, &profile.profile_id)
    {
        return Err(DaemonError::ProviderAccountInUse {
            message: "A sign-in is still running for this account. Cancel it first.".to_string(),
        });
    }
    Ok(())
}

struct BoundAgentBinding {
    session_id: String,
    room_alias: Option<String>,
    agent_id: String,
    agent_label: String,
    on_other_machine: bool,
}

fn format_in_use_agents_message(bindings: &[BoundAgentBinding]) -> String {
    let mut named_rooms = bindings
        .iter()
        .filter_map(|entry| entry.room_alias.as_deref())
        .map(str::to_string)
        .collect::<Vec<_>>();
    named_rooms.sort();
    named_rooms.dedup();
    let has_unnamed = bindings.iter().any(|entry| entry.room_alias.is_none());
    let plural = bindings.len() > 1;
    match (named_rooms.as_slice(), has_unnamed, plural) {
        ([room], false, false) => format!(
            "An agent in Room {room} still uses this account. Choose another account for it or delete the agent first."
        ),
        ([room], false, true) => format!(
            "Agents in Room {room} still use this account. Choose another account for them or delete the agents first."
        ),
        ([], true, false) => {
            "An agent in a Room still uses this account. Choose another account for it or delete the agent first."
                .to_string()
        }
        (rooms, false, _) if !rooms.is_empty() => format!(
            "Agents in Rooms {} still use this account. Choose another account for them or delete the agents first.",
            rooms.join(", ")
        ),
        _ => "Agents in open Rooms still use this account. Choose another account for them or delete the agents first."
            .to_string(),
    }
}

fn bound_agent_bindings(
    sessions: &[crate::session::RuntimeSession],
    provider: &str,
    owner_matches: impl Fn(&str) -> bool,
    account_profile_matches: impl Fn(&str) -> bool,
) -> Vec<BoundAgentBinding> {
    let provider_family = crate::provider::canonical_provider_family(provider);
    let mut bindings = Vec::new();
    for session in sessions {
        let room_alias = session
            .alias()
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .map(str::to_string);
        for agent in session.agents() {
            if owner_matches(agent.owner_user_id())
                && agent_provider_account_references(agent).any(|(provider, account_profile)| {
                    crate::provider::canonical_provider_family(provider) == provider_family
                        && account_profile_matches(account_profile)
                })
            {
                bindings.push(BoundAgentBinding {
                    session_id: session.id().to_string(),
                    room_alias: room_alias.clone(),
                    agent_id: agent.id().to_string(),
                    agent_label: agent.alias().unwrap_or(agent.id()).to_string(),
                    on_other_machine: agent.remote_execution().is_some(),
                });
            }
        }
    }
    bindings
}

#[cfg(test)]
fn bound_agent_labels(
    sessions: &[crate::session::RuntimeSession],
    provider: &str,
    owner_matches: impl Fn(&str) -> bool,
    account_profile_matches: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut labels =
        bound_agent_bindings(sessions, provider, owner_matches, account_profile_matches)
            .into_iter()
            .map(|entry| entry.agent_label)
            .collect::<Vec<_>>();
    labels.sort();
    labels.dedup();
    labels
}

fn agent_provider_account_references(
    agent: &crate::agent::AgentInstance,
) -> impl Iterator<Item = (&str, &str)> {
    std::iter::once((agent.provider(), agent.provider_account_profile()))
        .chain(
            agent
                .pending_profile()
                .map(|pending| (pending.provider.as_str(), pending.account_profile.as_str())),
        )
        .chain(agent.substitutes().iter().map(|profile| {
            (
                profile.provider.as_str(),
                profile.account_profile.as_deref().unwrap_or("default"),
            )
        }))
}

fn account_profile_reference_matches(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    target_profile_id: &str,
) -> bool {
    registry
        .get(owner_user_id, provider, account_profile)
        .is_ok_and(|profile| profile.profile_id == target_profile_id)
}

#[cfg(test)]
mod tests {
    use super::{account_profile_reference_matches, bound_agent_labels};
    use crate::agent::{AgentInstance, AgentSubstituteProfile, GridPosition};
    use crate::session::RuntimeSession;

    #[test]
    fn account_binding_detection_covers_provider_families_and_agent_owners() {
        let mut session = RuntimeSession::new(
            "session-a",
            crate::session::ProjectId::test(),
            Some("accounts".to_string()),
            "workspace-a",
            "worktree-a",
            "machine-a",
            "kernel-a",
        );
        let mut bound = AgentInstance::new(
            "agent-bound",
            "agent-bound",
            session.id(),
            Some("reviewer".to_string()),
            "claude-headless",
            Some("opus".to_string()),
            Some("high".to_string()),
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        bound.set_owner_user_id("owner-a");
        bound.set_account_profile(Some("secondary".to_string()));
        let mut other_owner = bound.clone();
        other_owner.set_alias(Some("other-owner".to_string()));
        other_owner.set_owner_user_id("owner-b");
        let mut other_account = bound.clone();
        other_account.set_alias(Some("other-account".to_string()));
        other_account.set_account_profile(Some("default".to_string()));
        session.set_agents(vec![bound, other_owner, other_account]);

        assert_eq!(
            bound_agent_labels(
                &[session],
                "claude",
                |owner| owner == "owner-a",
                |account_profile| account_profile == "secondary",
            ),
            vec!["reviewer".to_string()],
        );
    }

    #[test]
    fn account_binding_detection_covers_saved_starter_and_inactive_substitutes() {
        let mut session = RuntimeSession::new(
            "session-a",
            crate::session::ProjectId::test(),
            Some("accounts".to_string()),
            "workspace-a",
            "worktree-a",
            "machine-a",
            "kernel-a",
        );
        let mut agent = AgentInstance::new(
            "agent-bound",
            "agent-bound",
            session.id(),
            Some("reviewer".to_string()),
            "codex",
            Some("gpt-5.6".to_string()),
            Some("high".to_string()),
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_owner_user_id("owner-a");
        agent.set_account_profile(Some("starter-account".to_string()));
        agent.add_substitute(
            AgentSubstituteProfile::new("opencode", "deepseek-v4-pro", Some("high".into()))
                .with_account_profile(Some("substitute-account".to_string())),
        );
        session.set_agents(vec![agent]);

        assert_eq!(
            bound_agent_labels(
                &[session.clone()],
                "codex",
                |owner| owner == "owner-a",
                |account_profile| account_profile == "starter-account",
            ),
            vec!["reviewer".to_string()],
            "the configured profile is an account binding",
        );
        assert_eq!(
            bound_agent_labels(
                &[session.clone()],
                "opencode",
                |owner| owner == "owner-a",
                |account_profile| account_profile == "substitute-account",
            ),
            vec!["reviewer".to_string()],
            "every configured substitute remains an account binding",
        );

        let mut chosen = session.agents()[0].clone();
        chosen.set_pending_profile(Some(crate::agent::PendingAgentProfile {
            provider: "claude".to_string(),
            model: None,
            effort: None,
            service_tier: None,
            account_profile: "chosen-account".to_string(),
        }));
        session.set_agents(vec![chosen]);
        assert_eq!(
            bound_agent_labels(
                &[session],
                "claude",
                |owner| owner == "owner-a",
                |account_profile| account_profile == "chosen-account",
            ),
            vec!["reviewer".to_string()],
            "an account chosen for after the turn is an account binding",
        );
    }

    #[test]
    fn account_binding_detection_resolves_default_alias_to_stable_id() {
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-account-binding-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("accounts.json"),
        )
        .unwrap();
        let profile = registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap()
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .unwrap();

        assert!(account_profile_reference_matches(
            &registry,
            "owner-a",
            "codex",
            "default",
            &profile.profile_id,
        ));
        assert!(account_profile_reference_matches(
            &registry,
            "owner-a",
            "codex",
            &profile.profile_id,
            &profile.profile_id,
        ));
        assert!(!account_profile_reference_matches(
            &registry,
            "owner-a",
            "codex",
            "missing",
            &profile.profile_id,
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn row2952_finalizer_backoff_prevents_zero_ms_spin_on_error_or_overdue() {
        use super::{
            finalizer_wait_ms, next_finalizer_retry_backoff_ms, FINALIZER_RETRY_BASE_MS,
            FINALIZER_RETRY_MAX_MS,
        };
        // Normal future deadline with no error waits exact remaining duration.
        assert_eq!(finalizer_wait_ms(Some(10_500), 10_000, false, 0), Some(500));
        assert_eq!(finalizer_wait_ms(None, 10_000, false, 0), None);
        // Past deadline (wait_ms == 0) uses bounded non-zero retry backoff.
        let b1 = next_finalizer_retry_backoff_ms(0);
        assert_eq!(b1, FINALIZER_RETRY_BASE_MS);
        assert_eq!(
            finalizer_wait_ms(Some(9_000), 10_000, false, b1),
            Some(FINALIZER_RETRY_BASE_MS)
        );
        let b2 = next_finalizer_retry_backoff_ms(b1);
        assert_eq!(b2, FINALIZER_RETRY_BASE_MS * 2);
        // Error with no remaining Undo deadline still retries with bounded backoff.
        assert_eq!(finalizer_wait_ms(None, 10_000, true, b2), Some(b2));
        // Error with a closer healthy future Undo deadline never delays that deadline.
        assert_eq!(finalizer_wait_ms(Some(10_500), 10_000, true, b2), Some(500));
        // Error with a farther future Undo deadline wakes earlier at retry backoff.
        assert_eq!(finalizer_wait_ms(Some(20_000), 10_000, true, b2), Some(b2));
        // Backoff caps cleanly at FINALIZER_RETRY_MAX_MS.
        assert_eq!(
            next_finalizer_retry_backoff_ms(FINALIZER_RETRY_MAX_MS),
            FINALIZER_RETRY_MAX_MS
        );
    }
}
