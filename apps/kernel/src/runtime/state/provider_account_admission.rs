//! MP-08 / MP-10 / MP-11: prompt admission follows the selected run's account.
use super::*;

impl KernelRuntimeOwnedState {
    pub(super) fn require_agent_account_authenticated(
        &self,
        agent: &crate::agent::AgentInstance,
        selected_run: Option<&crate::provider::RuntimeProviderRun>,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        self.admit_agent_account(agent, selected_run, operation)
            .map(|_| ())
    }

    /// The same admission, saying whether only a substitute admits the turn: the
    /// account the selected run belongs to is refused, and the launch that starts
    /// the turn must run it on a substitute instead of that run.
    pub(super) fn admit_agent_account(
        &self,
        agent: &crate::agent::AgentInstance,
        selected_run: Option<&crate::provider::RuntimeProviderRun>,
        operation: &'static str,
    ) -> Result<bool, DaemonError> {
        // A substitute's process was admitted when it launched, on its own account.
        if selected_run.is_some_and(|run| {
            run.turn_substitute().is_some()
                && run.agent_instance_id() == Some(agent.id())
                && run.session_id() == agent.session_id()
                && run.owner_user_id() == agent.owner_user_id()
        }) {
            return Ok(false);
        }
        let Some((owner, provider, profile)) =
            self.agent_account_for_prompt(agent, selected_run)?
        else {
            return Ok(false);
        };
        match self.provider_account_profiles.require_authenticated(
            &owner,
            provider,
            &profile,
            agent.model(),
            operation,
        ) {
            Ok(_) => Ok(false),
            // The turn is admitted when a substitute can answer the refusal;
            // the launch runs it there.
            Err(refusal)
                if crate::substitute_admission::substitute_can_answer(&refusal)
                    && self.has_usable_substitute(agent)? =>
            {
                Ok(true)
            }
            Err(refusal) => Err(refusal.for_provider_profile_requester(
                crate::error::provider_profile_refusal::agent_requester(agent),
            )),
        }
    }

    /// Whether `run`, a live process of the agent's configured profile, must not serve its
    /// next turn: its account is refused and only a substitute admits the turn. The
    /// dispatcher retires such a run and starts the turn on the substitute; every way a turn
    /// reaches a run (a new prompt, a queued one after a completion or a cancellation) passes
    /// through it.
    pub(super) fn run_refused_for_substitute(
        &self,
        agent: &crate::agent::AgentInstance,
        run: &crate::provider::RuntimeProviderRun,
    ) -> bool {
        run.state() != crate::provider::ProviderRunState::Ended
            && run.turn_substitute().is_none()
            // A failing admission has its own answer where the prompt is admitted.
            && self
                .admit_agent_account(agent, Some(run), "serve turn")
                .unwrap_or(false)
    }

    pub(super) fn has_usable_substitute(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<bool, DaemonError> {
        if agent.remote_execution().is_some()
            || self
                .provider_store
                .get_run_for_agent(agent.session_id(), agent.id())
                .is_some_and(|run| {
                    self.provider_run_projection
                        .is_leased_provider_run(run.id())
                })
        {
            return Ok(false);
        }
        let config = self.config_projection.snapshot();
        Ok(crate::substitute_admission::first_usable_substitute(
            &self.provider_account_profiles,
            &config,
            agent,
            &[],
        )?
        .index
        .is_some())
    }

    fn agent_account_for_prompt(
        &self,
        agent: &crate::agent::AgentInstance,
        selected_run: Option<&crate::provider::RuntimeProviderRun>,
    ) -> Result<Option<(String, &'static str, String)>, DaemonError> {
        let config = self.config_projection.snapshot();
        let Some(provider) = crate::provider::canonical_provider_family(agent.provider()) else {
            return Ok(None);
        };
        // OpenCode can run free models without a provider login. Go requires
        // verification of its own credential, even when Zen is signed in.
        if provider == "opencode" && !crate::account_profile::is_opencode_go_model(agent.model()) {
            return Ok(None);
        }
        let current = selected_run.cloned().or_else(|| {
            self.provider_store
                .get_run_for_agent(agent.session_id(), agent.id())
        });
        if let Some(run) = current.filter(|run| {
            agent.remote_execution().is_none()
                && run.agent_instance_id() == Some(agent.id())
                && run.session_id() == agent.session_id()
                && run.owner_user_id() == agent.owner_user_id()
                && run.provider() == agent.provider()
                && run.state() != crate::provider::ProviderRunState::Ended
                && agent.model().is_none_or(|model| model == run.model())
                && (agent.provider_account_profile() == run.account_profile()
                    || agent.provider_account_profile()
                        == crate::account_profile::provider_account_selection_for_run(run)
                    || (agent.provider_account_profile() == "default"
                        && run.resolved_provider_account.is_none()))
        }) {
            let owner = crate::account_profile::provider_account_authority_for_run(
                &config,
                &self.provider_account_profiles,
                &run,
            )?;
            // Restored runs recover their namespace from provider-local roots.
            // A home alias must never adopt a leased replica's namespace.
            let selection_matches = agent.provider_account_profile() == run.account_profile()
                || agent.provider_account_profile()
                    == crate::account_profile::provider_account_selection_for_run(&run);
            let alias_owner = crate::account_profile::provider_account_authority_owner_for_profile(
                &config,
                &self.provider_account_profiles,
                agent.owner_user_id(),
                provider,
                agent.provider_account_profile(),
            )?;
            if selection_matches || owner == alias_owner {
                // MP-08 / MP-11: the marked worker process already holds HOME's
                // launch credential; it has no independent worker login.
                if provider == "claude"
                    && self
                        .provider_run_projection
                        .is_leased_provider_run(run.id())
                    && matches!(
                        run.state(),
                        crate::provider::ProviderRunState::Starting
                            | crate::provider::ProviderRunState::Running
                    )
                    && owner == self.provider_account_authority_owner_for_agent(agent)?
                {
                    let selected = self.provider_account_profiles.get(
                        &owner,
                        provider,
                        agent.provider_account_profile(),
                    )?;
                    let launched = self.provider_account_profiles.get(
                        &owner,
                        provider,
                        run.account_profile(),
                    )?;
                    if selected.profile_id == launched.profile_id {
                        return Ok(None);
                    }
                }
                return Ok(Some((owner, provider, run.account_profile().to_string())));
            }
        }
        Ok(Some((
            self.provider_account_authority_owner_for_agent(agent)?,
            provider,
            agent.provider_account_profile().to_string(),
        )))
    }

    /// Synchronous OpenCode Go verification used when a workflow launch lazily resolves an
    /// `opencode-go/*` default model on the owned synchronous dispatch path.
    pub(super) fn verify_opencode_go_account_sync(
        &self,
        owner: &str,
        profile: &str,
    ) -> Result<(), DaemonError> {
        let config = self.config_projection.snapshot();
        let result = (|| {
            crate::local::provider_requests::refresh_provider_account_auth_with_config(
                &self.provider_account_profiles,
                owner,
                "opencode",
                profile,
                &config,
            )?;
            self.provider_account_profiles.require_authenticated(
                owner,
                "opencode",
                profile,
                Some("opencode-go/"),
                "verify OpenCode Go account",
            )?;
            Ok(())
        })();
        self.provider_catalog_projection.invalidate();
        self.runtime_projection_changes.record_change();
        result
    }
}

impl KernelRuntimeState {
    pub(super) async fn verify_opencode_go_account(
        &self,
        owner: &str,
        profile: &str,
    ) -> Result<(), DaemonError> {
        let registry = self.owned.provider_account_profiles.clone();
        let owner = owner.to_string();
        let profile = profile.to_string();
        let config = self.owned.config_projection.snapshot();
        let result = tokio::task::spawn_blocking(move || {
            crate::local::provider_requests::refresh_provider_account_auth_with_config(
                &registry, &owner, "opencode", &profile, &config,
            )?;
            registry.require_authenticated(
                &owner,
                "opencode",
                &profile,
                Some("opencode-go/"),
                "verify OpenCode Go account",
            )?;
            Ok(())
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "verify OpenCode Go account",
            message: error.to_string(),
        })?;
        self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        self.record_room_list_change();
        result
    }

    pub(super) async fn refresh_unknown_prompt_account(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let Some((owner, provider, selection)) =
            self.owned.agent_account_for_prompt(&agent, None)?
        else {
            return Ok(());
        };
        let registry = self.owned.provider_account_profiles.clone();
        let profile = registry.get(&owner, provider, &selection)?;
        if provider == "opencode" {
            if registry
                .require_authenticated(
                    &owner,
                    provider,
                    &profile.profile_id,
                    agent.model(),
                    "submit prompt",
                )
                .is_err()
            {
                match self
                    .verify_opencode_go_account(&owner, &profile.profile_id)
                    .await
                {
                    // The credential is not usable, and a substitute can run the turn: the
                    // substitute-aware admission that follows decides, not this preflight.
                    Err(refusal)
                        if crate::substitute_admission::substitute_can_answer(&refusal)
                            && self.owned.has_usable_substitute(&agent)? => {}
                    verified => verified.map_err(|error| {
                        error.for_provider_profile_requester(
                            crate::error::provider_profile_refusal::agent_requester(&agent),
                        )
                    })?,
                }
            }
            return Ok(());
        }
        if profile.auth_state != crate::account_profile::ProviderAccountAuthState::Unknown {
            return Ok(());
        }
        // Registered Claude credentials already have their own first-use check,
        // including home-token replicas that cannot authenticate independently.
        if !matches!(
            registry.require_authenticated(
                &owner,
                provider,
                &profile.profile_id,
                agent.model(),
                "submit prompt"
            ),
            Err(DaemonError::ProviderProfileRefused {
                reason: crate::error::ProviderProfileRefusal::Unverified,
                ..
            })
        ) {
            return Ok(());
        }
        let config = self.owned.config_projection.snapshot();
        let result = tokio::task::spawn_blocking(move || {
            // The lease makes prompts sharing a profile run one check and keeps
            // the cold launch's own usage refresh from repeating it. When it is
            // not granted, another check already recorded what admission reads.
            let Some(_attempt) = registry.acquire_usage_refresh_attempt(
                &owner,
                provider,
                &profile.profile_id,
                crate::session::unix_epoch_ms(),
                crate::account_profile::PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS,
            )?
            else {
                return Ok(());
            };
            // Authentication only: the explicit refresh would restart the Codex
            // server that owns a pending device login and fail on optional usage.
            crate::local::provider_requests::refresh_provider_account_auth_with_config(
                &registry,
                &owner,
                provider,
                &profile.profile_id,
                &config,
            )
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "refresh unknown prompt account",
            message: error.to_string(),
        })?;
        self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
            .await;
        self.record_room_list_change();
        result?;
        Ok(())
    }
}
