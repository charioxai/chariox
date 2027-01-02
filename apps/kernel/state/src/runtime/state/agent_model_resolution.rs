// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Reads the account catalog an agent's model and variant are chosen from (see
//! `agent_model_choice`) for the places that create or reconfigure an agent.

use super::agent_model_choice::{choose_with_service_tier, ModelRefusal, Requested, Source};
use super::agent_profile_owned_state::{AgentProfileSelections, ValidatedAgentProfile};
use super::*;

struct SessionAgentSelection {
    model: Option<String>,
    effort: Option<String>,
    service_tier: Option<String>,
}

/// An account catalog scope whose background discovery should start after new-session config
/// persistence completes so `providers.*` config writes do not overtake the in-flight refresh.
pub struct PendingSessionCatalogLoad {
    owner_user_id: String,
    provider: String,
    family: &'static str,
    profile_id: String,
}

impl KernelRuntimeState {
    /// The model, variant, and service tier a new agent runs. Providers without a catalog (the dev
    /// stub) keep what the caller sent. A model or explicit service tier the caller names now
    /// (`Source::Named`) must be one the account offers, and a model list that cannot be read
    /// refuses it; a model already in use (`Source::Kept`) needs no catalog when the variant is
    /// named too and no non-standard service tier needs catalog validation.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_new_agent_selection(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        model: Option<String>,
        model_source: Source,
        effort: Option<String>,
        effort_source: Source,
        service_tier: Option<String>,
        service_tier_source: Source,
    ) -> Result<(Option<String>, Option<String>, Option<String>), DaemonError> {
        let (model, effort, service_tier, pending_go_verify) = self
            .resolve_catalog_agent_selection(
                owner_user_id,
                provider,
                account_profile,
                model,
                model_source,
                effort,
                effort_source,
                service_tier,
                service_tier_source,
                true,
            )
            .await?;
        if let Some((account_owner, profile)) = pending_go_verify {
            self.verify_opencode_go_account(&account_owner, &profile)
                .await?;
        }
        Ok((model, effort, service_tier))
    }

    /// Lazily resolves a missing concrete model/variant (and OpenCode Go verification when the
    /// catalog default is an `opencode-go/*` model) when an agent created without explicit
    /// `agent_defaults` is first started for a prompt.
    pub async fn resolve_prompt_agent_selection(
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
        if agent.remote_execution().is_some() {
            return Ok(());
        }
        let Some(family) = crate::provider::canonical_provider_family(agent.provider()) else {
            return Ok(());
        };
        let stored_model = agent
            .model()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "default")
            .map(str::to_string);
        let stored_effort = agent
            .effort()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let has_prior_run = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some()
            || self
                .owned
                .provider_store
                .get_latest_run_for_agent(session_id, agent_id)
                .is_some();
        if !has_prior_run && stored_model.is_some() {
            if let Some(resolved_effort) = self
                .validate_unstarted_agent_model_and_effort(&agent)
                .await?
            {
                if resolved_effort != stored_effort || agent.effort_inherited() {
                    self.owned
                        .agent_store
                        .resolve_agent_model_selection_durably(
                            &self.owned.durable_state_store,
                            agent.id(),
                            agent.provider(),
                            agent.provider_account_profile(),
                            agent.model(),
                            agent.effort(),
                            stored_model.clone(),
                            resolved_effort,
                            agent.service_tier().map(str::to_string),
                        )?;
                    let _ = self.owned.session_snapshot(session_id)?;
                }
                return Ok(());
            }
        }
        if stored_model.is_some()
            && ((stored_effort.is_some() && !agent.effort_inherited()) || has_prior_run)
        {
            return Ok(());
        }
        // When authentication does not depend on discovering the catalog default model, enforce
        // account admission first so unauthenticated accounts return a named refusal rather than
        // failing inside provider catalog startup.
        if family != "opencode"
            || crate::account_profile::is_opencode_go_model(stored_model.as_deref())
        {
            match self
                .owned
                .admit_agent_account(&agent, None, "submit prompt")
            {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error) => return Err(error),
            }
        }
        let model_source = if stored_model.is_some() {
            Source::Kept
        } else {
            Source::Inherited
        };
        let service_tier_source = if agent.service_tier().is_some() {
            Source::Kept
        } else {
            Source::Inherited
        };
        let effort_source =
            if stored_model.is_some() && stored_effort.is_some() && !agent.effort_inherited() {
                Source::Kept
            } else {
                Source::Inherited
            };
        let (resolved_model, resolved_effort, resolved_tier, pending_go_verify) = self
            .resolve_catalog_agent_selection(
                agent.owner_user_id(),
                agent.provider(),
                Some(agent.provider_account_profile()),
                stored_model,
                model_source,
                stored_effort,
                effort_source,
                agent.service_tier().map(str::to_string),
                service_tier_source,
                false,
            )
            .await?;
        if let Some((account_owner, profile)) = pending_go_verify {
            match self
                .verify_opencode_go_account(&account_owner, &profile)
                .await
            {
                Ok(()) => {}
                Err(refusal)
                    if crate::substitute_admission::substitute_can_answer(&refusal)
                        && self.owned.has_usable_substitute(&agent)? => {}
                Err(error) => {
                    return Err(error.for_provider_profile_requester(
                        crate::error::provider_profile_refusal::agent_requester(&agent),
                    ));
                }
            }
        }
        self.owned
            .agent_store
            .resolve_agent_model_selection_durably(
                &self.owned.durable_state_store,
                agent.id(),
                agent.provider(),
                agent.provider_account_profile(),
                agent.model(),
                agent.effort(),
                resolved_model,
                resolved_effort,
                resolved_tier,
            )?;
        let _ = self.owned.session_snapshot(session_id)?;
        Ok(())
    }

    /// Lazily resolves any unresolved default-agent model/variant (and OpenCode Go verification)
    /// across a workflow's node agents before starting or resuming a workflow run.
    pub async fn resolve_workflow_agent_selections(
        &self,
        session_id: &str,
        workflow_ref: &str,
    ) -> Result<(), DaemonError> {
        let agent_ids = {
            let sessions = self.owned.session_store.read();
            let workflow = sessions.resolve_workflow_ref(session_id, workflow_ref)?;
            let mut seen = std::collections::HashSet::new();
            workflow
                .nodes()
                .iter()
                .filter_map(|node| {
                    let id = node.agent_id().to_string();
                    seen.insert(id.clone()).then_some(id)
                })
                .collect::<Vec<_>>()
        };
        for agent_id in agent_ids {
            self.resolve_prompt_agent_selection(session_id, &agent_id)
                .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    async fn resolve_catalog_agent_selection(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        model: Option<String>,
        model_source: Source,
        effort: Option<String>,
        effort_source: Source,
        service_tier: Option<String>,
        service_tier_source: Source,
        verify_explicit_go: bool,
    ) -> Result<
        (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<(String, String)>,
        ),
        DaemonError,
    > {
        let normalized_tier = service_tier
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty() && value != "default");
        let Some(family) = crate::provider::canonical_provider_family(provider) else {
            return Ok((model, effort, normalized_tier, None));
        };
        let registry = self.provider_account_profile_registry();
        let account_selection = account_profile.unwrap_or("default");
        let account_owner = crate::account_profile::provider_account_authority_owner_for_profile(
            &self.owned.config_projection.snapshot(),
            registry,
            owner_user_id,
            family,
            account_selection,
        )?;
        let is_explicit_go =
            family == "opencode" && crate::account_profile::is_opencode_go_model(model.as_deref());
        if verify_explicit_go && is_explicit_go {
            self.verify_opencode_go_account(&account_owner, account_selection)
                .await?;
        }
        let tier_needs_catalog = normalized_tier
            .as_deref()
            .is_some_and(|tier| tier != "standard");
        if model.is_some()
            && effort.is_some()
            && model_source != Source::Named
            && !tier_needs_catalog
        {
            if effort_source == Source::Inherited {
                if let Ok(profile) = registry.get(&account_owner, provider, account_selection) {
                    let request = crate::local::GetProviderCatalogRequest {
                        provider: Some(provider.to_string()),
                        account_profiles: BTreeMap::from([(
                            family.to_string(),
                            profile.profile_id.clone(),
                        )]),
                        ..Default::default()
                    };
                    let allow_stale = !crate::provider::provider_descriptor(family)
                        .is_some_and(|d| d.capabilities.requires_fresh_model_catalog);
                    let held = crate::runtime::provider_catalog_control::peek_held_catalog(
                        &self.owned.provider_catalog_projection,
                        &self.owned.provider_account_profiles,
                        owner_user_id,
                        &request,
                        allow_stale,
                    );
                    if let Some(catalog) = held.catalog {
                        if let Ok(choice) = choose_with_service_tier(
                            &catalog,
                            provider,
                            Requested {
                                value: model.as_deref(),
                                source: model_source,
                            },
                            Requested {
                                value: effort.as_deref(),
                                source: Source::Inherited,
                            },
                            Requested {
                                value: normalized_tier.as_deref(),
                                source: service_tier_source,
                            },
                        ) {
                            return Ok((
                                Some(choice.model),
                                choice.effort,
                                choice.service_tier,
                                None,
                            ));
                        }
                    }
                }
            }
            return Ok((model, effort, normalized_tier, None));
        }
        // An account the owner does not have is refused by the launch admission that follows, with
        // the action to take; this step only chooses among the models of an account that exists.
        let Ok(profile) = registry.get(&account_owner, provider, account_selection) else {
            return Ok((model, effort, normalized_tier, None));
        };
        let profile = profile.profile_id;
        let model_source = if model.is_some() {
            model_source
        } else {
            Source::Inherited
        };
        let (catalog, from_stale_cache) = match self
            .read_account_catalog(owner_user_id, provider, family, &profile, true)
            .await
        {
            Ok(result) => result,
            // A model already in use stays; its variant can wait for a readable catalog.
            Err(_) if model_source == Source::Kept && !tier_needs_catalog => {
                return Ok((model, effort, normalized_tier, None))
            }
            Err(error) => return Err(error),
        };
        let choose_from = |catalog: &crate::provider::OpenCodeProviderCatalog| {
            choose_with_service_tier(
                catalog,
                provider,
                Requested {
                    value: model.as_deref(),
                    source: model_source,
                },
                Requested {
                    value: effort.as_deref(),
                    source: effort_source,
                },
                Requested {
                    value: normalized_tier.as_deref(),
                    source: service_tier_source,
                },
            )
        };
        let choice = match choose_from(&catalog) {
            Ok(choice) => choice,
            Err(
                refusal @ (ModelRefusal::NotOffered { .. }
                | ModelRefusal::ServiceTierUnsupported { .. }),
            ) if from_stale_cache => match self
                .read_account_catalog(owner_user_id, provider, family, &profile, false)
                .await
            {
                Ok((fresh_catalog, _)) => choose_from(&fresh_catalog)
                    .map_err(|refusal| model_refused(provider, &profile, refusal))?,
                Err(_) => return Err(model_refused(provider, &profile, refusal)),
            },
            Err(refusal) => return Err(model_refused(provider, &profile, refusal)),
        };
        let pending_go_verify = (!is_explicit_go
            && family == "opencode"
            && crate::account_profile::is_opencode_go_model(Some(&choice.model)))
        .then_some((account_owner, profile));
        Ok((
            Some(choice.model),
            choice.effort,
            choice.service_tier,
            pending_go_verify,
        ))
    }

    /// Refuses a model the account does not offer on a local agent that never ran, before a message
    /// is queued or a turn starts. It never waits for a model list: after a kernel start there is
    /// none, finding one can take half a minute, and those who wait search one after the other.
    /// Only a fresh list already in memory refuses. Without one, or with an old one that may miss
    /// a model the account has got since, the provider decides when it starts.
    pub async fn validate_unstarted_agent_model(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        self.validate_unstarted_agent_model_and_effort(agent)
            .await
            .map(|_| ())
    }

    async fn validate_unstarted_agent_model_and_effort(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<Option<String>>, DaemonError> {
        if agent.remote_execution().is_some() {
            return Ok(None);
        }
        let Some(family) = crate::provider::canonical_provider_family(agent.provider()) else {
            return Ok(None);
        };
        let Some(stored_model) = agent
            .model()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "default")
        else {
            return Ok(None);
        };
        if crate::provider::is_structured_fixture(agent.provider(), stored_model) {
            return Ok(None);
        }
        let has_prior_run = self
            .owned
            .provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
            .is_some()
            || self
                .owned
                .provider_store
                .get_latest_run_for_agent(agent.session_id(), agent.id())
                .is_some();
        if has_prior_run {
            return Ok(None);
        }
        // When primary account admission is refused (either because a usable substitute will
        // serve the turn instead of the primary, or because the primary account itself is
        // unauthenticated/exhausted), do not validate or refuse the primary's model ahead of
        // substitute fallback or the named account refusal.
        if (family != "opencode"
            || crate::account_profile::is_opencode_go_model(Some(stored_model)))
            && !matches!(
                self.owned.admit_agent_account(agent, None, "submit prompt"),
                Ok(false)
            )
        {
            return Ok(None);
        }
        let registry = self.provider_account_profile_registry();
        let account_selection = agent.provider_account_profile();
        let account_owner = crate::account_profile::provider_account_authority_owner_for_profile(
            &self.owned.config_projection.snapshot(),
            registry,
            agent.owner_user_id(),
            family,
            account_selection,
        )?;
        let Ok(profile) = registry.get(&account_owner, agent.provider(), account_selection) else {
            return Ok(None);
        };
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(agent.provider().to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile.profile_id.clone())]),
            ..Default::default()
        };
        let held = crate::runtime::provider_catalog_control::peek_held_catalog(
            &self.owned.provider_catalog_projection,
            &self.owned.provider_account_profiles,
            agent.owner_user_id(),
            &request,
            false,
        );
        let Some(catalog) = held.catalog else {
            return Ok(None);
        };
        let effort_source = if agent.effort_inherited() {
            Source::Inherited
        } else {
            Source::Kept
        };
        let choice = choose_with_service_tier(
            &catalog,
            agent.provider(),
            Requested {
                value: Some(stored_model),
                source: Source::Named,
            },
            Requested {
                value: agent.effort(),
                source: effort_source,
            },
            Requested {
                value: agent.service_tier(),
                source: Source::Kept,
            },
        )
        .map_err(|refusal| model_refused(agent.provider(), &profile.profile_id, refusal))?;
        Ok(Some(choice.effort))
    }

    /// Validates an explicit model requested by `LaunchProviderRun` against the account's catalog
    /// before accepting the launch or spawning a provider process.
    pub async fn validate_provider_launch_model(
        &self,
        request: &mut crate::provider::LaunchProviderRequest,
        explicit_model_requested: bool,
    ) -> Result<(), DaemonError> {
        if request.adapter_key == "dev-stub"
            || crate::provider::is_structured_fixture(&request.adapter_key, &request.model)
        {
            return Ok(());
        }
        let Some(family) = crate::provider::canonical_provider_family(&request.provider) else {
            return Ok(());
        };
        let requested_model = request.model.trim();
        if requested_model.is_empty() || requested_model == "default" {
            return Ok(());
        }
        let registry = self.provider_account_profile_registry();
        let account_owner = match request.provider_account_owner_user_id.clone() {
            Some(owner) => owner,
            None => crate::account_profile::provider_account_authority_owner_for_profile(
                &self.owned.config_projection.snapshot(),
                registry,
                &request.owner_user_id,
                family,
                &request.account_profile,
            )?,
        };
        let Ok(profile) = registry.get(&account_owner, &request.provider, &request.account_profile)
        else {
            return Ok(());
        };
        if let Some(agent_id) = request.agent_id.as_deref() {
            let runs = self.owned.provider_store.list_runs();
            let agent_runs = || {
                runs.iter().filter(|run| {
                    run.session_id() == request.session_id
                        && run.agent_instance_id() == Some(agent_id)
                })
            };
            // Preserve an unchanged model the agent already ran (including reopening a native
            // pane whose model was later withdrawn from the account catalog); genuinely new
            // models, providers, or accounts still validate against the account catalog.
            let preserves_existing_run = if !explicit_model_requested {
                agent_runs().next().is_some()
            } else {
                agent_runs().any(|run| {
                    crate::provider::canonical_provider_family(run.provider()) == Some(family)
                        && run.account_profile() == profile.profile_id
                        && run.model() == requested_model
                })
            };
            if preserves_existing_run {
                return Ok(());
            }
        }
        if let Some(choice) = self
            .validate_explicit_model_if_catalog_available(
                &request.owner_user_id,
                &request.provider,
                family,
                &profile.profile_id,
                requested_model,
                request.variant.as_deref(),
                request.service_tier.as_deref(),
                Source::Kept,
            )
            .await?
        {
            request.model = choice.model;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn validate_explicit_model_if_catalog_available(
        &self,
        owner_user_id: &str,
        provider: &str,
        family: &'static str,
        profile_id: &str,
        model: &str,
        effort: Option<&str>,
        service_tier: Option<&str>,
        service_tier_source: Source,
    ) -> Result<Option<super::agent_model_choice::AgentModelChoice>, DaemonError> {
        let (catalog, from_stale_cache) = match self
            .read_account_catalog(owner_user_id, provider, family, profile_id, true)
            .await
        {
            Ok(result) => result,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "agent.model",
                    "account model catalog unavailable during model check",
                    serde_json::json!({
                        "provider": provider,
                        "profile_id": profile_id,
                        "model": model,
                        "error": error.to_string(),
                    }),
                );
                return Ok(None);
            }
        };
        let choose_from = |catalog: &crate::provider::OpenCodeProviderCatalog| {
            choose_explicit_model(
                catalog,
                provider,
                model,
                effort,
                service_tier,
                service_tier_source,
            )
        };
        let choice = match choose_from(&catalog) {
            Ok(choice) => choice,
            Err(
                refusal @ (ModelRefusal::NotOffered { .. }
                | ModelRefusal::ServiceTierUnsupported { .. }),
            ) if from_stale_cache => match self
                .read_account_catalog(owner_user_id, provider, family, profile_id, false)
                .await
            {
                Ok((fresh_catalog, _)) => choose_from(&fresh_catalog)
                    .map_err(|refusal| model_refused(provider, profile_id, refusal))?,
                Err(_) => return Err(model_refused(provider, profile_id, refusal)),
            },
            Err(refusal) => return Err(model_refused(provider, profile_id, refusal)),
        };
        Ok(Some(choice))
    }

    /// The defaults a new Room's first agent starts from. Uses an account catalog already held in
    /// memory when present (validating explicit selections and resolving aliases or defaults);
    /// when cold with an explicit model or non-standard tier, discovers the catalog so unknown
    /// models are refused immediately; when cold without an explicit model, starts discovery in
    /// the background and returns immediately.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn resolve_new_session_defaults(
        &self,
        owner_user_id: &str,
        defaults: Option<crate::session::SessionAgentDefaults>,
    ) -> Result<Option<crate::session::SessionAgentDefaults>, DaemonError> {
        let (defaults, pending) = self
            .prepare_new_session_defaults(owner_user_id, defaults)
            .await?;
        if let Some(pending) = pending {
            self.start_pending_session_catalog_load(pending);
        }
        Ok(defaults)
    }

    /// Resolves new-session defaults against the account catalog without starting background
    /// discovery yet. Callers that persist `providers.*` defaults invoke
    /// [`Self::start_pending_session_catalog_load`] afterward so config invalidation does not
    /// overtake the background load.
    pub async fn prepare_new_session_defaults(
        &self,
        owner_user_id: &str,
        defaults: Option<crate::session::SessionAgentDefaults>,
    ) -> Result<
        (
            Option<crate::session::SessionAgentDefaults>,
            Option<PendingSessionCatalogLoad>,
        ),
        DaemonError,
    > {
        let mut defaults = defaults.unwrap_or_default();
        defaults.provider = crate::account_profile::resolve_placeholder_provider(
            &self.owned.config_projection.snapshot(),
            self.provider_account_profile_registry(),
            owner_user_id,
            &defaults.provider,
        );
        let tier_source = if defaults.service_tier.is_some() {
            Source::Named
        } else {
            Source::Inherited
        };
        let (selection, pending) = self
            .resolve_new_session_agent_selection(
                owner_user_id,
                &defaults.provider,
                defaults.account_profile.as_deref(),
                defaults.model.take(),
                defaults.effort.take(),
                defaults.service_tier.take(),
                tier_source,
            )
            .await
            .map_err(|error| {
                error.for_provider_profile_requester(
                    crate::error::provider_profile_refusal::room_default_requester(
                        &defaults.provider,
                        defaults.account_profile.as_deref(),
                    ),
                )
            })?;
        defaults.model = selection.model;
        defaults.effort = selection.effort;
        defaults.service_tier = selection.service_tier;
        Ok((Some(defaults), pending))
    }

    pub fn start_pending_session_catalog_load(&self, pending: PendingSessionCatalogLoad) {
        let _ = self.held_account_catalog(
            &pending.owner_user_id,
            &pending.provider,
            pending.family,
            &pending.profile_id,
        );
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_new_session_agent_selection(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        service_tier_source: Source,
    ) -> Result<(SessionAgentSelection, Option<PendingSessionCatalogLoad>), DaemonError> {
        let normalized_tier = service_tier
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty() && value != "default");
        let Some(family) = crate::provider::canonical_provider_family(provider) else {
            return Ok((
                SessionAgentSelection {
                    model,
                    effort,
                    service_tier: normalized_tier,
                },
                None,
            ));
        };
        let registry = self.provider_account_profile_registry();
        let account_selection = account_profile.unwrap_or("default");
        let account_owner = crate::account_profile::provider_account_authority_owner_for_profile(
            &self.owned.config_projection.snapshot(),
            registry,
            owner_user_id,
            family,
            account_selection,
        )?;
        // An account the owner does not have is refused by the launch admission that follows, with
        // the action to take; this step only chooses among the models of an account that exists.
        let Ok(profile) = registry.get(&account_owner, provider, account_selection) else {
            return Ok((
                SessionAgentSelection {
                    model,
                    effort,
                    service_tier: normalized_tier,
                },
                None,
            ));
        };
        let profile = profile.profile_id;
        let model_source = if model.is_some() {
            Source::Named
        } else {
            Source::Inherited
        };
        let effort_source = if effort.is_some() {
            Source::Named
        } else {
            Source::Inherited
        };
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile.clone())]),
            ..Default::default()
        };
        let allow_stale = !crate::provider::provider_descriptor(family)
            .is_some_and(|descriptor| descriptor.capabilities.requires_fresh_model_catalog);
        let peek = crate::runtime::provider_catalog_control::peek_held_catalog(
            &self.owned.provider_catalog_projection,
            &self.owned.provider_account_profiles,
            owner_user_id,
            &request,
            allow_stale,
        );
        let pending = peek.needs_refresh.then(|| PendingSessionCatalogLoad {
            owner_user_id: owner_user_id.to_string(),
            provider: provider.to_string(),
            family,
            profile_id: profile.clone(),
        });
        let normalized_model = model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "default")
            .map(str::to_string);
        let normalized_effort = effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let has_explicit_tier = normalized_tier
            .as_deref()
            .is_some_and(|value| value != "standard");
        let (catalog, from_stale_cache, pending) = match peek.catalog {
            Some(catalog) => (catalog, peek.needs_refresh && allow_stale, pending),
            None if normalized_model.is_some() || has_explicit_tier => {
                // Row 2399: an explicitly named model (or non-standard tier) must be validated
                // against the account's catalog at CreateSession instead of being silently accepted
                // when the catalog is cold or requires a fresh read (e.g. OpenCode).
                match self
                    .read_account_catalog(owner_user_id, provider, family, &profile, allow_stale)
                    .await
                {
                    Ok((catalog, from_stale_cache)) => (catalog, from_stale_cache, None),
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "agent.model",
                            "account model catalog unavailable during session creation",
                            serde_json::json!({
                                "provider": provider,
                                "profile_id": profile,
                                "model": normalized_model,
                                "error": error.to_string(),
                            }),
                        );
                        return Ok((
                            SessionAgentSelection {
                                model: normalized_model,
                                effort: normalized_effort,
                                service_tier: normalized_tier,
                            },
                            None,
                        ));
                    }
                }
            }
            None => {
                // Catalog discovery will run in the background; clear placeholder `"default"` so
                // neither the agent nor saved launch defaults record a sentinel model id.
                return Ok((
                    SessionAgentSelection {
                        model: normalized_model,
                        effort: normalized_effort,
                        service_tier: normalized_tier,
                    },
                    pending,
                ));
            }
        };
        let choose_from = |catalog: &crate::provider::OpenCodeProviderCatalog| {
            choose_with_service_tier(
                catalog,
                provider,
                Requested {
                    value: model.as_deref(),
                    source: model_source,
                },
                Requested {
                    value: effort.as_deref(),
                    source: effort_source,
                },
                Requested {
                    value: normalized_tier.as_deref(),
                    source: service_tier_source,
                },
            )
        };
        let choice = match choose_from(&catalog) {
            Ok(choice) => choice,
            Err(
                refusal @ (ModelRefusal::NotOffered { .. }
                | ModelRefusal::ServiceTierUnsupported { .. }),
            ) if from_stale_cache => match self
                .read_account_catalog(owner_user_id, provider, family, &profile, false)
                .await
            {
                Ok((fresh_catalog, _)) => choose_from(&fresh_catalog)
                    .map_err(|refusal| model_refused(provider, &profile, refusal))?,
                Err(_) => return Err(model_refused(provider, &profile, refusal)),
            },
            Err(refusal) => return Err(model_refused(provider, &profile, refusal)),
        };
        Ok((
            SessionAgentSelection {
                model: Some(choice.model),
                effort: choice.effort,
                service_tier: choice.service_tier,
            },
            pending,
        ))
    }

    /// The selections of a profile update with the model, variant, and service tier validated. A
    /// model the agent keeps stays when the target account offers it; otherwise it becomes that
    /// account's default. An explicit non-standard service tier must be offered by the resolved
    /// model.
    pub async fn resolve_updated_agent_selection(
        &self,
        caller_user_id: &str,
        original: &crate::agent::AgentInstance,
        target: &ValidatedAgentProfile,
        mut selections: AgentProfileSelections,
        at_turn_end: bool,
    ) -> Result<AgentProfileSelections, DaemonError> {
        let Some(family) = crate::provider::canonical_provider_family(&target.provider) else {
            return Ok(selections);
        };
        let model_named = selections.model.is_some();
        let effort_named = matches!(selections.effort, Some(Some(_)));
        let service_tier_named = matches!(
            selections.service_tier,
            Some(Some(ref value))
                if !value.trim().is_empty()
                    && value.trim() != "default"
                    && value.trim() != "standard"
        );
        let family_changed = family
            != crate::provider::canonical_provider_family(original.provider()).unwrap_or_default();
        // The stored selector may be the alias `default`; compare the account it stands for.
        let account_owner = self.provider_account_authority_owner_user_id(caller_user_id);
        let original_account = self
            .provider_account_profile_registry()
            .get(
                &account_owner,
                original.provider(),
                original.provider_account_profile(),
            )
            .map_or_else(
                |_| original.provider_account_profile().to_string(),
                |profile| profile.profile_id,
            );
        let account_changed = family_changed || target.account_profile != original_account;
        let model_changed = target.model.as_deref() != original.model();
        let keeps_model = !account_changed && target.model.is_some();
        // Naming the model the agent already runs on its account asks for nothing new.
        let model_requested = model_named && (model_changed || account_changed);
        let tier_needs_validation = service_tier_named
            || (account_changed
                && target
                    .service_tier
                    .as_deref()
                    .is_some_and(|tier| tier != "standard"));
        let settled = target.model.is_some() && target.effort.is_some();
        if !tier_needs_validation
            && ((model_named && effort_named && !model_requested)
                || (settled && !account_changed && !model_changed && !model_named))
        {
            return Ok(selections);
        }
        let (catalog, from_stale_cache) = match self
            .read_account_catalog(
                caller_user_id,
                &target.provider,
                family,
                &target.account_profile,
                true,
            )
            .await
        {
            Ok(result) => result,
            // A deferred change that clears effort needs the catalog's preferred variant.
            // If discovery failed, don't save an incomplete profile for settlement.
            Err(error)
                if keeps_model
                    && !model_requested
                    && !service_tier_named
                    && (effort_named || !at_turn_end) =>
            {
                crate::logging::warn_with_fields(
                    "agent.model",
                    "the model list could not be read; the agent keeps what it has",
                    serde_json::json!({ "agent": original.id(), "error": error.to_string() }),
                );
                return Ok(selections);
            }
            Err(error) => return Err(error),
        };
        let choose_from = |catalog: &crate::provider::OpenCodeProviderCatalog| {
            choose_with_service_tier(
                catalog,
                &target.provider,
                Requested {
                    value: target.model.as_deref(),
                    source: if model_requested {
                        Source::Named
                    } else if keeps_model {
                        // A model the agent already runs on the same account stays even when the
                        // catalog does not list it (an alias or a withdrawn model).
                        Source::Kept
                    } else {
                        Source::Inherited
                    },
                },
                Requested {
                    value: target.effort.as_deref(),
                    source: if effort_named {
                        Source::Named
                    } else {
                        Source::Inherited
                    },
                },
                Requested {
                    value: target.service_tier.as_deref(),
                    source: if service_tier_named {
                        Source::Named
                    } else if keeps_model && !account_changed && !model_changed {
                        Source::Kept
                    } else {
                        Source::Inherited
                    },
                },
            )
        };
        let choice = match choose_from(&catalog) {
            Ok(choice) => choice,
            Err(
                refusal @ (ModelRefusal::NotOffered { .. }
                | ModelRefusal::ServiceTierUnsupported { .. }),
            ) if from_stale_cache => match self
                .read_account_catalog(
                    caller_user_id,
                    &target.provider,
                    family,
                    &target.account_profile,
                    false,
                )
                .await
            {
                Ok((fresh_catalog, _)) => choose_from(&fresh_catalog).map_err(|refusal| {
                    model_refused(&target.provider, &target.account_profile, refusal)
                })?,
                Err(_) => {
                    return Err(model_refused(
                        &target.provider,
                        &target.account_profile,
                        refusal,
                    ))
                }
            },
            Err(refusal) => {
                return Err(model_refused(
                    &target.provider,
                    &target.account_profile,
                    refusal,
                ))
            }
        };
        // Selections that already match the validated target stay as they are, so a true
        // no-op is still recognised as one.
        if target.model.as_deref() != Some(choice.model.as_str()) {
            selections.model = Some(choice.model);
        }
        if target.effort != choice.effort {
            selections.effort = Some(choice.effort);
        }
        if target.service_tier != choice.service_tier {
            selections.service_tier = Some(choice.service_tier);
        }
        Ok(selections)
    }

    fn held_account_catalog(
        &self,
        owner_user_id: &str,
        provider: &str,
        family: &str,
        profile_id: &str,
    ) -> crate::runtime::provider_catalog_control::HeldCatalog {
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
            ..Default::default()
        };
        let allow_stale = !crate::provider::provider_descriptor(family)
            .is_some_and(|descriptor| descriptor.capabilities.requires_fresh_model_catalog);
        crate::runtime::provider_catalog_control::held_catalog(
            &self.owned.provider_catalog_projection,
            &self.owned.config_projection,
            &self.owned.provider_account_profiles,
            owner_user_id,
            request,
            allow_stale,
        )
    }

    async fn read_account_catalog(
        &self,
        owner_user_id: &str,
        provider: &str,
        family: &str,
        profile_id: &str,
        allow_stale_when_supported: bool,
    ) -> Result<(crate::provider::OpenCodeProviderCatalog, bool), DaemonError> {
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
            ..Default::default()
        };
        let allow_stale = allow_stale_when_supported
            && !crate::provider::provider_descriptor(family)
                .is_some_and(|descriptor| descriptor.capabilities.requires_fresh_model_catalog);
        crate::runtime::provider_catalog_control::load_catalog_with_freshness(
            &self.owned.provider_catalog_projection,
            &self.owned.config_projection,
            &self.owned.provider_account_profiles,
            owner_user_id,
            request,
            allow_stale,
        )
        .await
        .map_err(|error| match error {
            DaemonError::LocalTransport { operation: crate::provider::OPENCODE_CATALOG_START, .. } => error,
            _ => DaemonError::LocalTransport {
                operation: "resolve agent model",
                message: format!(
                    "the model list of {provider} account `{profile_id}` could not be read: {error}. Check the account and retry"
                ),
            },
        })
    }
}

fn choose_explicit_model(
    catalog: &crate::provider::OpenCodeProviderCatalog,
    provider: &str,
    model: &str,
    effort: Option<&str>,
    service_tier: Option<&str>,
    service_tier_source: Source,
) -> Result<super::agent_model_choice::AgentModelChoice, ModelRefusal> {
    choose_with_service_tier(
        catalog,
        provider,
        Requested {
            value: Some(model),
            source: Source::Named,
        },
        Requested {
            value: effort,
            source: if effort.is_some() {
                Source::Named
            } else {
                Source::Inherited
            },
        },
        Requested {
            value: service_tier,
            source: service_tier_source,
        },
    )
}

/// The most model ids an error lists; a catalog such as OpenCode's can hold hundreds.
const LISTED_MODELS: usize = 12;

const UNKNOWN_MODEL: &str = "unknown model \"";

/// The account's own list does not offer the agent's model: trying the start again cannot change
/// it. A provider that refuses the model itself is tried again, its list may still be growing.
pub fn is_model_refusal(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { operation, message }
            if *operation == "resolve agent model" && message.starts_with(UNKNOWN_MODEL)
    )
}

fn model_refused(provider: &str, profile_id: &str, refusal: ModelRefusal) -> DaemonError {
    let is_not_offered = matches!(refusal, ModelRefusal::NotOffered { .. });
    let message = match refusal {
        ModelRefusal::NoModelOffered => format!(
            "{provider} account `{profile_id}` offers no models. Check the account and retry"
        ),
        ModelRefusal::NotOffered { wanted, available } => format!(
            "{UNKNOWN_MODEL}{wanted}\" for provider {provider}; use one of: {}{}",
            available
                .iter()
                .take(LISTED_MODELS)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            if available.len() > LISTED_MODELS {
                ", ..."
            } else {
                ""
            },
        ),
        ModelRefusal::ServiceTierUnsupported {
            model,
            wanted,
            available,
        } => {
            if available.is_empty() {
                format!(
                    "unsupported service tier \"{wanted}\" for model \"{model}\" ({provider}); use \"standard\" or omit service_tier"
                )
            } else {
                format!(
                    "unsupported service tier \"{wanted}\" for model \"{model}\" ({provider}); use \"standard\" or one of: {}",
                    available.join(", ")
                )
            }
        }
    };
    let message = if crate::provider::provider_descriptor_for_launch_id(provider)
        .is_some_and(|descriptor| descriptor.hosts_third_party_models)
    {
        if is_not_offered {
            format!(
                "{message}. If this model needs an account, sign in to its provider in Provider Accounts. For a custom or workspace-defined model, register it in the OpenCode profile's `opencode.json` and refresh the account in Provider Accounts"
            )
        } else {
            format!(
                "{message}. If this model needs an account, sign in to its provider in Provider Accounts"
            )
        }
    } else {
        message
    };
    DaemonError::LocalTransport {
        operation: "resolve agent model",
        message,
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn unrecognized_opencode_model_refusal_explains_custom_and_workspace_models() {
        let error = model_refused(
            "opencode",
            "default",
            ModelRefusal::NotOffered {
                wanted: "custom/my-local-model".into(),
                available: vec!["opencode/big-pickle".into()],
            },
        )
        .to_string();
        assert!(error.contains("custom/my-local-model"), "{error}");
        assert!(error.contains("opencode.json"), "{error}");
        assert!(error.contains("workspace-defined"), "{error}");
        assert!(error.contains("refresh the account"), "{error}");
        assert!(
            !error.contains("choose `default`"),
            "must not inaccurately claim `default` reads workspace opencode.json: {error}"
        );
        assert!(error.contains("Provider Accounts"), "{error}");
    }

    #[test]
    fn non_opencode_model_refusal_omits_opencode_json_guidance() {
        let error = model_refused(
            "codex",
            "default",
            ModelRefusal::NotOffered {
                wanted: "gpt-nonexistent".into(),
                available: vec!["gpt-6-luna".into()],
            },
        )
        .to_string();
        assert!(error.contains("gpt-nonexistent"), "{error}");
        assert!(!error.contains("opencode.json"), "{error}");
    }
}
