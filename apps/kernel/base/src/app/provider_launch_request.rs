// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::PathBuf;

use crate::account_profile::{
    ProviderAccountProfile, ProviderAccountProfileRegistry, ProviderAccountUsageAvailability,
    PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS,
};
use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::provider::{LaunchProviderRequest, RuntimeMcpBinding};

use super::provider_launch_policy::{
    apply_metaagent_launch_policy, default_provider_env_remove, generate_runtime_mcp_auth_token,
    granted_mcp_servers_for_agent_launch, resolve_mcp_credentials_for_launch,
    sanitize_resume_state_for_launch,
};

fn provider_usage_refresh_due_for_launch(
    usage: &crate::account_profile::ProviderAccountUsageSnapshot,
    now_ms: u64,
) -> bool {
    let usage = usage.clone().reconciled_freshness(now_ms);
    match usage.availability {
        ProviderAccountUsageAvailability::Stale => true,
        ProviderAccountUsageAvailability::Unavailable | ProviderAccountUsageAvailability::Error => {
            usage.observed_at_ms.is_none_or(|observed_at_ms| {
                now_ms.saturating_sub(observed_at_ms) >= PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS
            })
        }
        ProviderAccountUsageAvailability::Available | ProviderAccountUsageAvailability::Partial => {
            false
        }
    }
}

fn refresh_provider_usage_before_launch(
    registry: &ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
    now_ms: u64,
    refresh: impl FnOnce() -> Result<ProviderAccountProfile, DaemonError>,
) -> Result<(), DaemonError> {
    let profile = registry.get(owner_user_id, provider, account_profile)?;
    if provider_usage_refresh_due_for_launch(&profile.usage, now_ms) {
        if let Some(_refresh_lease) = registry.acquire_usage_refresh_attempt(
            owner_user_id,
            provider,
            &profile.profile_id,
            now_ms,
            PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS,
        )? {
            // Reporting is optional for providers and plans that expose no stable usage API.
            // Keep unknown capacity honest rather than blocking work when refresh itself fails.
            if refresh().is_err() {
                crate::logging::warn_with_fields(
                    "daemon.provider",
                    "provider usage refresh before launch was unavailable",
                    serde_json::json!({
                        "provider": provider,
                        "account_profile": account_profile,
                    }),
                );
            }
        }
    }
    Ok(())
}

/// A turn a hot reload handed over keeps running in its provider process: the
/// launch only adopts it, so there is no capacity to check before it. Checking
/// Codex starts a profile app-server and holds the kernel while it boots.
fn adopts_handed_over_turn(request: &LaunchProviderRequest) -> bool {
    #[cfg(unix)]
    {
        request.agent_id.as_deref().is_some_and(|agent_id| {
            crate::hot_reload::provider_handed_over(&request.session_id, agent_id)
        })
    }
    #[cfg(not(unix))]
    {
        let _ = request;
        false
    }
}

/// The folder the person or orchestrating agent chose for this agent: its own
/// worktree, else the Room's. Claude runs here and trusts only this folder.
pub fn chosen_workspace(session_worktree: &str, agent_worktree: Option<&str>) -> PathBuf {
    PathBuf::from(agent_worktree.unwrap_or(session_worktree))
}

impl DaemonApp {
    pub fn prepare_app_provider_launch_request(
        &self,
        mut request: LaunchProviderRequest,
        operation: &'static str,
    ) -> Result<LaunchProviderRequest, DaemonError> {
        let session = self.sessions.get_session(&request.session_id)?;
        if request.agent_id.is_none() {
            request.agent_id = session.focused_agent_id().map(str::to_string);
        }
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| self.agents.get_agent(agent_id).ok());
        request.local_access_socket = agent
            .as_ref()
            .map(|_| self.config.local_socket_path.clone());
        if let Some(agent) = agent.as_ref() {
            if agent.session_id() != session.id() {
                return Err(DaemonError::AgentNotInSession {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                });
            }
            // Return prepares its local Project before committing away the remote route.
            if agent.remote_execution().is_some_and(|source| {
                !self
                    .agent_moves
                    .prepares_return(&request, source, &self.config.daemon_id)
            }) {
                return Err(DaemonError::LocalTransport {
                    operation,
                    message: format!(
                        "agent `{}` is remote-backed and must launch its provider on the worker kernel",
                        agent.id()
                    ),
                });
            }
            request = request.with_owner_user_id(agent.owner_user_id().to_string());
        } else {
            request = request.with_owner_user_id(session.owner_user_id().to_string());
        }
        if agent
            .as_ref()
            .is_some_and(|agent| session.is_assistant_agent(agent))
        {
            request = request.with_assistant();
        }
        if crate::provider::canonical_provider_family(&request.provider).is_some() {
            let execution_owner_user_id = self.provider_account_owner_for_execution(
                &request.session_id,
                request.agent_id.as_deref(),
            )?;
            let account_owner_user_id = if execution_owner_user_id
                == crate::account_profile::provider_account_authority_owner_user_id(
                    &self.config,
                    &request.owner_user_id,
                ) {
                crate::account_profile::provider_account_authority_for_launch(
                    &self.config,
                    &self.provider_account_profiles,
                    &request,
                )?
            } else {
                execution_owner_user_id
            };
            let account_selection = request
                .resolved_provider_account
                .as_ref()
                .map(|account| account.selection().to_string())
                .unwrap_or_else(|| request.account_profile.clone());
            let attach_launch_requester = |error: DaemonError| match agent.as_ref() {
                Some(agent) => error.for_provider_profile_requester(
                    crate::error::provider_profile_refusal::launch_requester(
                        agent,
                        &request.provider,
                        Some(&account_selection),
                        request.turn_substitute.is_some(),
                    ),
                ),
                None => error,
            };
            let profile = if request.client_interface.is_chariox() {
                if !adopts_handed_over_turn(&request) {
                    refresh_provider_usage_before_launch(
                        &self.provider_account_profiles,
                        &account_owner_user_id,
                        &request.provider,
                        &request.account_profile,
                        crate::session::unix_epoch_ms(),
                        || {
                            crate::local::provider_requests::refresh_provider_account_profile_with_config(
                                &self.provider_account_profiles,
                                &account_owner_user_id,
                                &request.provider,
                                &request.account_profile,
                                &self.config,
                            )
                        },
                    )
                    .map_err(attach_launch_requester)?;
                }
                let admission = self.provider_account_profiles.require_authenticated(
                    &account_owner_user_id,
                    &request.provider,
                    &request.account_profile,
                    Some(&request.model),
                    operation,
                );
                match admission {
                    // OpenCode's native catalog validates the selected model on this
                    // profile before the first prompt. A signed-out profile can
                    // still offer models. Go requires its own verified login.
                    Err(DaemonError::ProviderProfileRefused {
                        reason:
                            crate::error::ProviderProfileRefusal::Unauthenticated
                            | crate::error::ProviderProfileRefusal::Unverified,
                        provider,
                        ..
                    }) if provider == "opencode"
                        && !crate::account_profile::is_opencode_go_model(Some(&request.model)) =>
                    {
                        self.provider_account_profiles
                            .get(
                                &account_owner_user_id,
                                &request.provider,
                                &request.account_profile,
                            )
                            .map_err(attach_launch_requester)?
                    }
                    other => other.map_err(attach_launch_requester)?,
                }
            } else {
                self.provider_account_profiles
                    .get(
                        &account_owner_user_id,
                        &request.provider,
                        &request.account_profile,
                    )
                    .map_err(attach_launch_requester)?
            };
            let provider_account_env = self.provider_account_profiles.resolve_environment(
                &account_owner_user_id,
                &request.provider,
                &profile.profile_id,
            )?;
            let provider_credential_env = match handed_over_credentials(&request) {
                Some(credentials) => credentials,
                None => crate::provider::resolve_provider_account_credentials_for_launch(
                    &self.config,
                    &self.provider_account_profiles,
                    &account_owner_user_id,
                    &request.provider,
                    &profile.profile_id,
                    request.client_interface,
                )?,
            };
            // MP-08 / MP-10 / MP-11: activation refreshes account credentials without
            // dropping the Project bindings already resolved by the runtime.
            let mut launch_environment = std::mem::take(&mut request.provider_credential_env);
            for (name, value) in provider_credential_env.iter() {
                launch_environment.insert(name, zeroize::Zeroizing::new(value.to_string()));
            }
            // Of the launch's own values a visitor's agent keeps only its sign-in.
            if let Some(agent) = agent.as_ref().filter(|agent| agent.answers_visitor()) {
                launch_environment = crate::provider::visitor_place::sign_in(
                    &self.provider_account_profiles,
                    &account_owner_user_id,
                    &profile.profile_id,
                    agent,
                    provider_credential_env,
                )?;
            }
            let selection = request
                .resolved_provider_account
                .as_ref()
                .map(|account| account.selection().to_string())
                .unwrap_or_else(|| request.account_profile.clone());
            request.account_profile = profile.profile_id;
            crate::account_profile::bind_provider_account_authority(
                &mut request,
                account_owner_user_id,
                selection,
            );
            request = request
                .with_provider_account_env(provider_account_env)
                .with_provider_credential_env(launch_environment);
        }
        if request.resume_state.is_none()
            || agent.as_ref().is_some_and(|agent| {
                agent
                    .provider_resume_state()
                    .required_native_session()
                    .is_some()
                    && request
                        .resume_state
                        .as_ref()
                        .is_none_or(|state| state.required_native_session().is_none())
            })
        {
            if let Some(agent) = agent.as_ref() {
                if agent
                    .provider_resume_state()
                    .required_native_session()
                    .is_some()
                    && request
                        .resume_state
                        .as_ref()
                        .and_then(|state| state.provider_session_id(&request.adapter_key))
                        .is_some_and(|id| {
                            Some(id)
                                != agent
                                    .provider_resume_state()
                                    .provider_session_id(&request.adapter_key)
                        })
                {
                    return Err(crate::provider::NativeCheckpointFailure::SessionChanged
                        .into_daemon_error());
                }

                let resume_state = sanitize_resume_state_for_launch(&request, agent);
                if !resume_state.is_empty() {
                    request = request.with_resume_state(resume_state);
                }
            }
        }
        if let Some(agent) = agent.as_ref() {
            request = request.with_agent_settings(agent);
        }
        if request.working_directory.is_none() {
            let working_directory = chosen_workspace(
                session.worktree_id(),
                agent.as_ref().and_then(|agent| agent.worktree_id()),
            );
            request = request.with_working_directory(working_directory);
        }
        if request.uses_workspace_live_sync() && request.workspace_live_sync_roots.is_empty() {
            let workspace_live_sync_roots = crate::app::workspace_live_sync_protected_roots(
                &session,
                request.working_directory.as_deref(),
                &self.config.host_machine_id,
                &self.config.daemon_id,
            );
            request = request.with_workspace_live_sync_roots(workspace_live_sync_roots);
        }
        if !(crate::provider::managed_provider_isolation_required()
            && request.uses_workspace_live_sync())
        {
            if let Some(working_directory) = request.working_directory.as_deref() {
                crate::git_worktree_placement::preflight_working_directory(
                    working_directory,
                    operation,
                    false,
                    &[],
                )?;
            }
        }
        // Leased runs already carry their execution's cache. Local runs read
        // the roots `load_skill` returns from the kernel's package store.
        if request.skill_cache_roots.is_empty() {
            let home = self
                .config
                .user_config_path
                .parent()
                .ok_or(DaemonError::InvalidConfig {
                    field: "CHARIOX_HOME",
                    message: "Skills require a resolved Chariox home",
                })?;
            let store = crate::skill::service::SkillCatalogService::local_package_store(home)?;
            crate::provider::state_confinement::validate_skill_package_store(&self.config, &store)?;
            request = request.with_skill_cache_root(store);
        }
        if request.runtime_mcp_binding.is_none() {
            let shared_auth_token = request
                .agent_id
                .is_none()
                .then(|| {
                    self.providers
                        .get_session_run_for_provider(&request.session_id, &request.provider)
                        .and_then(|run| run.runtime_mcp_auth_token().map(str::to_string))
                })
                .flatten();
            request = request.with_runtime_mcp_binding(RuntimeMcpBinding::new(
                self.config.runtime_mcp_url(),
                shared_auth_token.unwrap_or_else(generate_runtime_mcp_auth_token),
            ));
        }
        if request.agent_id.is_some() {
            request.agent_cli_endpoint = Some(self.config.agent_cli_endpoint());
        }
        if request.provider_env_remove.is_empty() {
            request = request.with_provider_env_remove(default_provider_env_remove(&self.config));
        }
        for name in crate::account_profile::provider_auth_env_vars(&request.provider) {
            if !request
                .provider_env_remove
                .iter()
                .any(|existing| existing == name)
            {
                request.provider_env_remove.push((*name).to_string());
            }
        }
        if request.mcp_servers.is_empty() {
            if let Some(agent) = agent.as_ref() {
                request = request.with_mcp_servers(granted_mcp_servers_for_agent_launch(
                    operation, &session, agent,
                )?);
            }
        }
        let mcp_servers = std::mem::take(&mut request.mcp_servers);
        request = request.with_mcp_servers(resolve_mcp_credentials_for_launch(
            &self.config,
            mcp_servers,
        )?);
        request = apply_metaagent_launch_policy(request, agent.as_ref());
        if agent.as_ref().is_some_and(|agent| agent.answers_visitor()) {
            let workspace = chosen_workspace(
                session.worktree_id(),
                agent.as_ref().and_then(|agent| agent.worktree_id()),
            );
            return crate::provider::visitor_place::enter(request, agent.as_ref(), &workspace);
        }
        crate::project_environment::attach_project_provider_environment(
            &self.config,
            &self.sessions,
            &session,
            agent.as_ref(),
            request,
        )
    }
}

/// A turn handed over by a hot reload already runs with its credentials.
pub fn handed_over_credentials(
    request: &crate::provider::LaunchProviderRequest,
) -> Option<crate::provider::ProviderCredentialEnvironment> {
    #[cfg(unix)]
    return crate::hot_reload::handed_over_credentials(
        &request.session_id,
        request.agent_id.as_deref(),
    );
    #[cfg(not(unix))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::{
        ProviderAccountAuthState, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };
    use crate::agent::CreateAgentRequest;
    use crate::provider::LaunchProviderRequest;
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    use crate::session::CreateSessionRequest;

    #[test]
    fn mp08_mp10_mp11_account_activation_preserves_resolved_project_environment() {
        let worktree = crate::test_support::TestWorktree::new("project-environment-activation");
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let session = app
            .sessions_mut()
            .create_session(CreateSessionRequest::new(
                worktree.path().to_string_lossy(),
                worktree.path().to_string_lossy(),
            ))
            .unwrap();
        let mut environment = crate::provider::ProviderCredentialEnvironment::default();
        environment.insert(
            "APP_LABEL",
            zeroize::Zeroizing::new("activation-fixture".into()),
        );
        environment.insert(
            "SHELL_ONLY_SECRET",
            zeroize::Zeroizing::new("synthetic-only".into()),
        );
        let prepared = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "fixture")
                    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui)
                    .with_provider_credential_env(environment),
                "MP-08 / MP-10 / MP-11 activation fixture",
            )
            .unwrap();
        assert!(prepared
            .provider_credential_env
            .iter()
            .any(|(name, value)| name == "APP_LABEL" && value == "activation-fixture"));
        assert!(prepared
            .provider_credential_env
            .iter()
            .any(|(name, value)| name == "SHELL_ONLY_SECRET" && value == "synthetic-only"));
        assert!(!format!("{prepared:?}").contains("synthetic-only"));
    }

    #[test]
    fn token_launch_automatic_refresh_preserves_observation() {
        crate::test_support::isolated_env_test!();
        let root =
            std::env::temp_dir().join(format!("claudesetup-usage-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("CHARIOX_HOME", root.join("home"));
        let registry = ProviderAccountProfileRegistry::open(root.join("profiles.json")).unwrap();
        let profile = registry
            .create_managed("local", "claude", "MP-08-token")
            .unwrap();
        let credential_id =
            crate::provider::provider_account_credential_id("local", "claude", &profile.profile_id);
        crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id.clone(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: credential_id },
                allowed_hosts: vec![],
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .unwrap();
        for alias in ["claude", "claude-p", "claude-headless"] {
            refresh_provider_usage_before_launch(
                &registry,
                "local",
                alias,
                &profile.profile_id,
                crate::session::unix_epoch_ms(),
                || {
                    crate::local::provider_requests::refresh_provider_account_profile_with_config(
                        &registry,
                        "local",
                        alias,
                        &profile.profile_id,
                        &crate::config::DaemonConfig::for_tests(),
                    )
                },
            )
            .unwrap();
            assert_eq!(registry.get("local", alias, &profile.profile_id).unwrap(), profile,
                "MP-08/MP-11: the shared automatic refresh must preserve token state without a Vault read");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    // MP-08/MP-11: OpenCode usage never gates admission (#1002: OpenCode owns its Go/Zen
    // fallback), so the shared refresh-before-gate path is exercised with exhausted Codex
    // usage and credits.
    #[test]
    fn launch_refreshes_unobserved_usage_before_applying_the_capacity_gate() {
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-launch-usage-refresh-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let registry = ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .expect("profile registry should open");
        let profiles = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("default profiles should migrate");
        let profile = profiles
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .expect("Codex default should exist");
        registry
            .update_observation(
                "owner-a",
                "codex",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("profile should be authenticated");
        let now_ms = crate::session::unix_epoch_ms();
        let mut refresh_count = 0;

        refresh_provider_usage_before_launch(
            &registry,
            "owner-a",
            "codex",
            &profile.profile_id,
            now_ms,
            || {
                refresh_count += 1;
                registry.update_usage(
                    "owner-a",
                    "codex",
                    &profile.profile_id,
                    ProviderAccountUsageSnapshot {
                        profile_id: profile.profile_id.clone(),
                        provider: "codex".to_string(),
                        availability: ProviderAccountUsageAvailability::Available,
                        meters: vec![
                            ProviderAccountUsageMeter {
                                meter_id: "weekly".to_string(),
                                label: "Codex weekly".to_string(),
                                service_id: None,
                                kind: ProviderAccountUsageMeterKind::RollingLimit,
                                scope: ProviderAccountUsageMeterScope::Plan,
                                used_percent: Some(100.0),
                                used: None,
                                remaining: None,
                                total: None,
                                unit: None,
                                window_duration_minutes: None,
                                resets_at_ms: Some(now_ms + 60_000),
                                state: ProviderAccountUsageMeterState::Exhausted,
                                source: "test.usage".to_string(),
                                observed_at_ms: now_ms,
                            },
                            ProviderAccountUsageMeter {
                                meter_id: "credits".to_string(),
                                label: "Credits".to_string(),
                                service_id: None,
                                kind: ProviderAccountUsageMeterKind::CreditBalance,
                                scope: ProviderAccountUsageMeterScope::Plan,
                                used_percent: Some(100.0),
                                used: None,
                                remaining: None,
                                total: None,
                                unit: None,
                                window_duration_minutes: None,
                                resets_at_ms: Some(now_ms + 60_000),
                                state: ProviderAccountUsageMeterState::Exhausted,
                                source: "test.usage".to_string(),
                                observed_at_ms: now_ms,
                            },
                        ],
                        observed_at_ms: Some(now_ms),
                        source: "test.usage".to_string(),
                        management_url: None,
                    },
                )
            },
        )
        .expect("launch refresh should complete");

        assert_eq!(refresh_count, 1);
        let blocked = registry
            .require_authenticated(
                "owner-a",
                "codex",
                &profile.profile_id,
                Some("gpt-6-luna"),
                "test.launch",
            )
            .expect_err("fresh exhausted usage should block the launch");
        assert!(blocked.to_string().contains("usage allowance is exhausted"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_launch_waits_for_in_flight_usage_refresh_before_capacity_gate() {
        use std::sync::mpsc;
        use std::time::Duration;

        let root = std::env::temp_dir().join(format!(
            "chariox-provider-launch-concurrent-usage-refresh-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let registry = ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .expect("profile registry should open");
        let profile = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("default profiles should migrate")
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .expect("Codex default should exist");
        registry
            .update_observation(
                "owner-a",
                "codex",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("profile should be authenticated");

        let now_ms = crate::session::unix_epoch_ms();
        let profile_id = profile.profile_id.clone();
        let first_registry = registry.clone();
        let first_profile_id = profile_id.clone();
        let (refresh_started_tx, refresh_started_rx) = mpsc::channel();
        let (release_refresh_tx, release_refresh_rx) = mpsc::channel();
        let first = std::thread::spawn(move || {
            refresh_provider_usage_before_launch(
                &first_registry,
                "owner-a",
                "codex",
                &first_profile_id,
                now_ms,
                || {
                    refresh_started_tx
                        .send(())
                        .expect("test should observe the in-flight refresh");
                    release_refresh_rx
                        .recv()
                        .expect("test should release the in-flight refresh");
                    first_registry.update_usage(
                        "owner-a",
                        "codex",
                        &first_profile_id,
                        ProviderAccountUsageSnapshot {
                            profile_id: first_profile_id.clone(),
                            provider: "codex".to_string(),
                            availability: ProviderAccountUsageAvailability::Available,
                            meters: vec![
                                ProviderAccountUsageMeter {
                                    meter_id: "weekly".to_string(),
                                    label: "Codex weekly".to_string(),
                                    service_id: None,
                                    kind: ProviderAccountUsageMeterKind::RollingLimit,
                                    scope: ProviderAccountUsageMeterScope::Plan,
                                    used_percent: Some(100.0),
                                    used: None,
                                    remaining: None,
                                    total: None,
                                    unit: None,
                                    window_duration_minutes: None,
                                    resets_at_ms: Some(now_ms + 60_000),
                                    state: ProviderAccountUsageMeterState::Exhausted,
                                    source: "test.usage".to_string(),
                                    observed_at_ms: now_ms,
                                },
                                ProviderAccountUsageMeter {
                                    meter_id: "credits".to_string(),
                                    label: "Credits".to_string(),
                                    service_id: None,
                                    kind: ProviderAccountUsageMeterKind::CreditBalance,
                                    scope: ProviderAccountUsageMeterScope::Plan,
                                    used_percent: Some(100.0),
                                    used: None,
                                    remaining: None,
                                    total: None,
                                    unit: None,
                                    window_duration_minutes: None,
                                    resets_at_ms: Some(now_ms + 60_000),
                                    state: ProviderAccountUsageMeterState::Exhausted,
                                    source: "test.usage".to_string(),
                                    observed_at_ms: now_ms,
                                },
                            ],
                            observed_at_ms: Some(now_ms),
                            source: "test.usage".to_string(),
                            management_url: None,
                        },
                    )
                },
            )
            .expect("first launch refresh should complete");
        });
        refresh_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first launch should enter its refresh");

        let second_registry = registry.clone();
        let second_profile_id = profile_id.clone();
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let (second_finished_tx, second_finished_rx) = mpsc::channel();
        let second = std::thread::spawn(move || {
            second_started_tx
                .send(())
                .expect("test should observe the second launch");
            refresh_provider_usage_before_launch(
                &second_registry,
                "owner-a",
                "codex",
                &second_profile_id,
                now_ms + 1,
                || panic!("the concurrent launch must share the in-flight refresh"),
            )
            .expect("second launch refresh coordination should complete");
            let blocked = second_registry
                .require_authenticated(
                    "owner-a",
                    "codex",
                    &second_profile_id,
                    Some("gpt-6-luna"),
                    "test.concurrent_launch",
                )
                .is_err();
            second_finished_tx
                .send(blocked)
                .expect("test should observe the second launch outcome");
        });
        second_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("second launch should start");

        if let Ok(blocked) = second_finished_rx.recv_timeout(Duration::from_millis(250)) {
            release_refresh_tx
                .send(())
                .expect("first refresh should be released for cleanup");
            first.join().expect("first launch should join");
            second.join().expect("second launch should join");
            panic!(
                "second launch crossed the capacity gate before the in-flight refresh completed; blocked={blocked}"
            );
        }

        release_refresh_tx
            .send(())
            .expect("first refresh should be released");
        assert!(
            second_finished_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second launch should finish after the refresh"),
            "second launch should apply the exhausted result from the shared refresh"
        );
        first.join().expect("first launch should join");
        second.join().expect("second launch should join");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn launch_does_not_retry_a_recent_unavailable_usage_observation() {
        let now_ms = crate::session::unix_epoch_ms();
        let usage = ProviderAccountUsageSnapshot {
            profile_id: "profile-1".to_string(),
            provider: "opencode".to_string(),
            availability: ProviderAccountUsageAvailability::Unavailable,
            meters: Vec::new(),
            observed_at_ms: Some(now_ms),
            source: "provider_not_observed".to_string(),
            management_url: None,
        };

        assert!(!provider_usage_refresh_due_for_launch(&usage, now_ms));
        assert!(provider_usage_refresh_due_for_launch(
            &usage,
            now_ms + PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS
        ));
    }

    #[test]
    fn launch_rate_limits_failed_usage_refreshes_per_account() {
        let root = std::env::temp_dir().join(format!(
            "chariox-provider-launch-usage-refresh-rate-limit-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let registry = ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .expect("profile registry should open");
        let profile = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("default profiles should migrate")
            .into_iter()
            .find(|profile| profile.provider == "opencode")
            .expect("OpenCode default should exist");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("profile should be authenticated");
        let now_ms = crate::session::unix_epoch_ms();
        let mut refresh_count = 0;
        let mut refresh = || {
            refresh_count += 1;
            Err(DaemonError::LocalTransport {
                operation: "test.usage_refresh",
                message: "temporarily unavailable".to_string(),
            })
        };

        refresh_provider_usage_before_launch(
            &registry,
            "owner-a",
            "opencode",
            &profile.profile_id,
            now_ms,
            &mut refresh,
        )
        .expect("first failed refresh should not block launch preparation");
        refresh_provider_usage_before_launch(
            &registry,
            "owner-a",
            "opencode",
            &profile.profile_id,
            now_ms + 1_000,
            &mut refresh,
        )
        .expect("rate-limited refresh should not block launch preparation");

        assert_eq!(refresh_count, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn app_launch_preparation_scopes_workspace_live_sync_roots_to_selected_repo_and_local_links() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let base = std::env::temp_dir().join(format!(
            "chariox-app-live-sync-root-scope-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let selected = base.join("selected");
        let selected_child = selected.join("src");
        let sibling = base.join("sibling");
        let attached = base.join("attached");
        std::fs::create_dir_all(&selected_child).expect("selected repo fixture should exist");
        std::fs::create_dir_all(&sibling).expect("sibling repo fixture should exist");
        std::fs::create_dir_all(&attached).expect("attached repo fixture should exist");
        run_git_init(&selected);
        run_git_init(&sibling);
        run_git_init(&attached);

        let app =
            DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boot");
        let session = app
            .sessions_mut()
            .create_session(CreateSessionRequest::new(
                selected.to_string_lossy(),
                selected_child.to_string_lossy(),
            ))
            .expect("session should be created");
        app.sessions_mut()
            .set_workspace_live_sync_mode(
                session.id(),
                crate::config::WorkspaceLiveSyncMode::Tracked,
            )
            .expect("workspace live sync mode should update");
        app.sessions_mut()
            .create_workspace_link(session.id(), "shared".to_string(), "local".to_string())
            .expect("workspace link should be created");
        app.sessions_mut()
            .attach_workspace_link(
                session.id(),
                "shared",
                "local".to_string(),
                "machine-test".to_string(),
                "daemon-test".to_string(),
                attached.to_string_lossy().to_string(),
                None,
                None,
            )
            .expect("local workspace link should attach");
        app.sessions_mut()
            .attach_workspace_link(
                session.id(),
                "shared",
                "peer".to_string(),
                "remote-machine".to_string(),
                "remote-daemon".to_string(),
                "/remote/repo".to_string(),
                None,
                None,
            )
            .expect("remote workspace link should attach");

        let prepared = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model",
                )
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked),
                "test.launch",
            )
            .expect("provider launch should prepare");

        let canonical_selected = selected
            .canonicalize()
            .expect("selected repo should canonicalize");
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(
            prepared.workspace_live_sync_roots,
            vec![canonical_selected, attached]
        );
    }

    #[test]
    fn app_launch_preparation_preserves_metaagent_mode_and_permission_without_user_mcps() {
        let worktree = std::env::temp_dir().join(format!(
            "chariox-metaagent-provider-launch-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&worktree).expect("test worktree should exist");
        let worktree = worktree.to_string_lossy().into_owned();
        let mut app =
            DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boot");
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.as_str(),
                worktree.as_str(),
            ))
            .expect("session should be created");
        let metaagent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_execution_mode_override(AgentExecutionMode::Build)
                    .with_permission_level_override(AgentPermissionLevel::Yolo),
            )
            .expect("metaagent should spawn");
        let metaagent = app
            .agents_mut()
            .activate_agent_meta_mode(metaagent.id(), None)
            .expect("agent should enter meta mode");

        let prepared = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model",
                )
                .with_agent_id(metaagent.id())
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo)
                .with_mcp_servers(vec![
                    crate::mcp::CharioxMcpServerConfig::streamable_http(
                        "worker-tool",
                        "http://127.0.0.1/mcp",
                    ),
                ]),
                "test.launch",
            )
            .expect("provider launch should prepare");

        assert_eq!(prepared.execution_mode, Some(AgentExecutionMode::Build));
        assert_eq!(prepared.permission_level, Some(AgentPermissionLevel::Yolo));
        assert_eq!(
            prepared
                .provider_config_overrides
                .get("features.multi_agent"),
            Some(&serde_json::json!(false)),
            "Meta mode should disable provider-native Codex multi-agent tools"
        );
        assert_eq!(
            prepared
                .provider_config_overrides
                .get("chariox.metaagent_tools_only"),
            Some(&serde_json::json!(true)),
            "Meta mode should expose only Chariox orchestration tools to provider-native runtimes"
        );
        assert!(
            prepared.mcp_servers.is_empty(),
            "metaagent provider runs should not receive user MCP servers"
        );
        std::fs::remove_dir_all(worktree).expect("test worktree should be removable");
    }

    #[test]
    fn app_launch_preparation_allows_hidden_remote_lease_session_under_managed_isolation() {
        crate::test_support::isolated_env_test!();
        let root = std::env::temp_dir().join(format!(
            "chariox-hidden-provider-launch-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("hidden session workspace should exist");
        run_git_init(&root);
        let app =
            DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boot");
        let session = app
            .sessions_mut()
            .create_ephemeral_session(
                CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
                    .with_hidden(true),
            )
            .expect("hidden remote lease session should create");
        assert!(session.project().is_hidden_scope());

        let _env = crate::env_lock::lock();
        let previous_isolation = std::env::var_os(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, "1");
        let prepared = app.prepare_app_provider_launch_request(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "model"),
            "test.launch",
        );
        restore_env(
            crate::provider::MANAGED_PROVIDER_ISOLATION_ENV,
            previous_isolation,
        );
        let prepared = prepared.expect("hidden provider launch should prepare");
        assert_eq!(prepared.working_directory.as_deref(), Some(root.as_path()));
        assert!(prepared.workspace_live_sync_roots.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_confined_local_launch_can_read_the_roots_load_skill_returns() {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("sv04-local-skill-read-root");
        let app =
            DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boot");
        let session = app
            .sessions_mut()
            .create_session(CreateSessionRequest::new(
                worktree.path().to_string_lossy(),
                worktree.path().to_string_lossy(),
            ))
            .expect("session should create");
        let home = app.config.user_config_path.parent().unwrap().to_path_buf();

        let prepared = app.prepare_app_provider_launch_request(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "model"),
            "SV-04 local launch",
        );
        let store = std::fs::canonicalize(home.join("skills/packages"))
            .expect("the package store exists before any skill is installed");
        assert_eq!(
            prepared.expect("local launch should prepare").skill_cache_roots,
            vec![store],
            "load_skill returns roots under the package store; the confined provider must read them"
        );
    }

    #[test]
    fn launch_refusal_requester_uses_launch_provider_account_and_substitute_context() {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("launch-refusal-requester");
        let mut app =
            DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boot");
        let session = app
            .sessions_mut()
            .create_session(CreateSessionRequest::new(
                worktree.path().to_string_lossy(),
                worktree.path().to_string_lossy(),
            ))
            .expect("session should create");
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "claude")
                    .with_owner_user_id(session.owner_user_id().to_string())
                    .with_alias("foo")
                    .with_account_profile("default"),
            )
            .expect("primary claude agent should spawn");

        let sub_account = app
            .provider_account_profiles
            .create_managed(session.owner_user_id(), "codex", "SubAccount")
            .expect("codex substitute account should create");
        app.provider_account_profiles
            .update_observation(
                session.owner_user_id(),
                "codex",
                &sub_account.profile_id,
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("marking substitute account unauthenticated should succeed");
        app.provider_account_profiles
            .set_default(session.owner_user_id(), "codex", &sub_account.profile_id)
            .expect("setting default codex account should succeed");

        let substitute_error = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(
                    session.id(),
                    "codex",
                    "codex",
                    &sub_account.profile_id,
                    "gpt-6.1-sol",
                )
                .with_agent_id(agent.id())
                .with_turn_substitute(Some((
                    crate::provider::TurnSubstitute {
                        prompt_id: "prompt-1".to_string(),
                        tried: Vec::new(),
                    },
                    crate::provider::ProviderResumeState::default(),
                ))),
                "launch turn substitute",
            )
            .expect_err("unauthenticated substitute account must be refused");
        let substitute_message = substitute_error.to_string();
        assert!(
            substitute_message.contains("substitute for agent `foo`"),
            "turn-substitute refusal must name substitute context: {substitute_message}"
        );
        assert!(
            substitute_message.contains("needs codex account `SubAccount`"),
            "turn-substitute refusal must name the launch request account: {substitute_message}"
        );
        assert!(
            !substitute_message.contains("default claude account"),
            "turn-substitute refusal must not misattribute to primary agent default claude account: {substitute_message}"
        );

        let explicit_default_error = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(
                    session.id(),
                    "codex",
                    "codex",
                    "default",
                    "gpt-6.1-sol",
                )
                .with_agent_id(agent.id()),
                "launch provider run",
            )
            .expect_err("unauthenticated explicit launch on default codex account must be refused");
        let explicit_default_message = explicit_default_error.to_string();
        assert!(
            explicit_default_message.contains("agent `foo` (using the default codex account)"),
            "explicit launch refusal must name launch request default codex account: {explicit_default_message}"
        );
        assert!(
            explicit_default_message.contains("needs codex account `SubAccount`"),
            "explicit launch refusal must name the target account: {explicit_default_message}"
        );
        assert!(
            !explicit_default_message.contains("default claude account"),
            "explicit launch refusal must not misattribute to primary agent default claude account: {explicit_default_message}"
        );

        let explicit_profile_error = app
            .prepare_app_provider_launch_request(
                LaunchProviderRequest::new(
                    session.id(),
                    "codex",
                    "codex",
                    &sub_account.profile_id,
                    "gpt-6.1-sol",
                )
                .with_agent_id(agent.id()),
                "launch provider run",
            )
            .expect_err("unauthenticated explicit launch on named codex account must be refused");
        let explicit_profile_message = explicit_profile_error.to_string();
        assert!(
            explicit_profile_message.contains("agent `foo` needs codex account `SubAccount`"),
            "explicit named-profile launch refusal must not say using default account: {explicit_profile_message}"
        );
    }

    fn restore_env(name: &str, previous: Option<std::ffi::OsString>) {
        match previous {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    fn run_git_init(path: &std::path::Path) {
        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(path)
            .arg("init")
            .arg("-b")
            .arg("main")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git init should run");
        assert!(
            status.success(),
            "git init should succeed in {}",
            path.display()
        );
    }
}
