//! Reads the account catalog an agent's model and variant are chosen from (see
//! `agent_model_choice`) for the places that create or reconfigure an agent.

use super::agent_model_choice::{choose_with_service_tier, ModelRefusal, Requested, Source};
use super::agent_profile_owned_state::{AgentProfileSelections, ValidatedAgentProfile};
use super::*;

/// Whether a profile update may wait for its account's model list to be discovered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CatalogWait {
    /// A change that applies now waits for the list like any read of it.
    Discover,
    /// A change for the turn end is only a recorded intent: it reads a list the kernel holds.
    HeldOnly,
}

impl KernelRuntimeState {
    /// The model, variant, and service tier a new agent runs. Providers without a catalog (the dev
    /// stub) keep what the caller sent. A model or explicit service tier the caller names now
    /// (`Source::Named`) must be one the account offers, and a model list that cannot be read
    /// refuses it; a model already in use (`Source::Kept`) needs no catalog when the variant is
    /// named too and no non-standard service tier needs catalog validation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_new_agent_selection(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        model: Option<String>,
        model_source: Source,
        effort: Option<String>,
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
    pub(super) async fn resolve_prompt_agent_selection(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(plan) = self
            .owned
            .prepare_lazy_agent_selection(session_id, agent_id)?
        else {
            return Ok(());
        };
        let catalog = match self
            .read_account_catalog(
                plan.agent.owner_user_id(),
                plan.agent.provider(),
                plan.family,
                &plan.profile_id,
                CatalogWait::Discover,
            )
            .await
        {
            Ok(catalog) => catalog,
            Err(_) if plan.model_source == Source::Kept && !plan.tier_needs_catalog => {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let (resolved_model, resolved_effort, resolved_tier, pending_go_verify) =
            select_lazy_agent_from_catalog(&plan, &catalog)?;
        let go_verify = match pending_go_verify {
            Some((account_owner, profile)) => Some(
                self.verify_opencode_go_account(&account_owner, &profile)
                    .await,
            ),
            None => None,
        };
        self.owned.finish_lazy_agent_selection(
            session_id,
            &plan.agent,
            resolved_model,
            resolved_effort,
            resolved_tier,
            go_verify,
        )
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
        let catalog = match self
            .read_account_catalog(
                owner_user_id,
                provider,
                family,
                &profile,
                CatalogWait::Discover,
            )
            .await
        {
            Ok(catalog) => catalog,
            // A model already in use stays; its variant can wait for a readable catalog.
            Err(_) if model_source == Source::Kept && !tier_needs_catalog => {
                return Ok((model, effort, normalized_tier, None))
            }
            Err(error) => return Err(error),
        };
        let choice = choose_with_service_tier(
            &catalog,
            provider,
            Requested {
                value: model.as_deref(),
                source: model_source,
            },
            Requested {
                value: effort.as_deref(),
                source: if effort.is_some() {
                    Source::Named
                } else {
                    Source::Inherited
                },
            },
            Requested {
                value: normalized_tier.as_deref(),
                source: service_tier_source,
            },
        )
        .map_err(|refusal| model_refused(provider, &profile, refusal))?;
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

    /// The defaults a new Room's first agent starts from, with the model and variant explicit.
    pub(crate) async fn resolve_new_session_defaults(
        &self,
        owner_user_id: &str,
        defaults: Option<crate::session::SessionAgentDefaults>,
    ) -> Result<Option<crate::session::SessionAgentDefaults>, DaemonError> {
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
        let (model, effort, service_tier) = self
            .resolve_new_agent_selection(
                owner_user_id,
                &defaults.provider,
                defaults.account_profile.as_deref(),
                defaults.model.take(),
                Source::Named,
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
        defaults.model = model;
        defaults.effort = effort;
        defaults.service_tier = service_tier;
        Ok(Some(defaults))
    }

    /// The selections of a profile update with the model, variant, and service tier validated. A
    /// model the agent keeps stays when the target account offers it; otherwise it becomes that
    /// account's default. An explicit non-standard service tier must be offered by the resolved
    /// model.
    pub(super) async fn resolve_updated_agent_selection(
        &self,
        caller_user_id: &str,
        original: &crate::agent::AgentInstance,
        target: &ValidatedAgentProfile,
        mut selections: AgentProfileSelections,
        wait: CatalogWait,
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
        let catalog = match self
            .read_account_catalog(
                caller_user_id,
                &target.provider,
                family,
                &target.account_profile,
                wait,
            )
            .await
        {
            Ok(catalog) => catalog,
            // The agent keeps a model it already runs; only its variant waits for a readable
            // catalog. A change for the turn end whose variant the catalog picks (the effort is
            // cleared or not named) reads only a held list, so it is refused until there is one:
            // otherwise it would settle without the variant a held list gives it.
            Err(error)
                if keeps_model
                    && !model_requested
                    && !service_tier_named
                    && (effort_named || wait == CatalogWait::Discover) =>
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
        let choice = choose_with_service_tier(
            &catalog,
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
        .map_err(|refusal| model_refused(&target.provider, &target.account_profile, refusal))?;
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

    async fn read_account_catalog(
        &self,
        owner_user_id: &str,
        provider: &str,
        family: &str,
        profile_id: &str,
        wait: CatalogWait,
    ) -> Result<crate::provider::OpenCodeProviderCatalog, DaemonError> {
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
            ..Default::default()
        };
        // OpenCode can replace its bundled list after the native catalog refresh.
        let allow_stale = family != "opencode";
        if wait == CatalogWait::HeldOnly {
            use crate::runtime::provider_catalog_control::{held_catalog, HeldCatalog};
            return match held_catalog(
                &self.owned.provider_catalog_projection,
                &self.owned.config_projection,
                &self.owned.provider_account_profiles,
                owner_user_id,
                request,
                allow_stale,
            ) {
                HeldCatalog::Held(catalog) => Ok(catalog),
                HeldCatalog::Loading => Err(DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: format!(
                        "the model list of {provider} account `{profile_id}` is still loading; run the command again in a moment"
                    ),
                }),
                HeldCatalog::Failed(error) => Err(DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: format!(
                        "the model list of {provider} account `{profile_id}` could not be read: {error}. Check the account and retry"
                    ),
                }),
            };
        }
        crate::runtime::provider_catalog_control::load_catalog(
            &self.owned.provider_catalog_projection,
            &self.owned.config_projection,
            &self.owned.provider_account_profiles,
            owner_user_id,
            request,
            allow_stale,
        )
        .await
        .map_err(|error| map_catalog_load_error(provider, profile_id, error))
    }
}

struct LazyAgentSelectionPlan {
    agent: crate::agent::AgentInstance,
    family: &'static str,
    account_owner: String,
    profile_id: String,
    stored_model: Option<String>,
    model_source: Source,
    stored_effort: Option<String>,
    normalized_tier: Option<String>,
    service_tier_source: Source,
    tier_needs_catalog: bool,
    is_explicit_go: bool,
}

impl KernelRuntimeOwnedState {
    /// Lazily resolves a missing concrete model/variant (and OpenCode Go verification when the
    /// catalog default is an `opencode-go/*` model) on the synchronous workflow launch path.
    pub(super) fn resolve_workflow_agent_selection_sync(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(plan) = self.prepare_lazy_agent_selection(session_id, agent_id)? else {
            return Ok(());
        };
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(plan.agent.provider().to_string()),
            account_profiles: BTreeMap::from([(plan.family.to_string(), plan.profile_id.clone())]),
            ..Default::default()
        };
        let allow_stale = plan.family != "opencode";
        let catalog = match crate::runtime::provider_catalog_control::load_catalog_sync(
            &self.provider_catalog_projection,
            &self.config_projection,
            &self.provider_account_profiles,
            plan.agent.owner_user_id(),
            request,
            allow_stale,
        ) {
            Ok(catalog) => catalog,
            Err(_) if plan.model_source == Source::Kept && !plan.tier_needs_catalog => {
                return Ok(());
            }
            Err(error) => {
                return Err(map_catalog_load_error(
                    plan.agent.provider(),
                    &plan.profile_id,
                    error,
                ));
            }
        };
        let (resolved_model, resolved_effort, resolved_tier, pending_go_verify) =
            select_lazy_agent_from_catalog(&plan, &catalog)?;
        let go_verify = pending_go_verify.map(|(account_owner, profile)| {
            self.verify_opencode_go_account_sync(&account_owner, &profile)
        });
        self.finish_lazy_agent_selection(
            session_id,
            &plan.agent,
            resolved_model,
            resolved_effort,
            resolved_tier,
            go_verify,
        )
    }

    fn prepare_lazy_agent_selection(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<LazyAgentSelectionPlan>, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        if agent.remote_execution().is_some() {
            return Ok(None);
        }
        let Some(family) = crate::provider::canonical_provider_family(agent.provider()) else {
            return Ok(None);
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
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some()
            || self
                .provider_store
                .get_latest_run_for_agent(session_id, agent_id)
                .is_some();
        if stored_model.is_some() && (stored_effort.is_some() || has_prior_run) {
            return Ok(None);
        }
        let is_explicit_go = family == "opencode"
            && crate::account_profile::is_opencode_go_model(stored_model.as_deref());
        // When authentication does not depend on discovering the catalog default model, enforce
        // account admission first so unauthenticated accounts return a named refusal rather than
        // failing inside provider catalog startup.
        if family != "opencode" || is_explicit_go {
            match self.admit_agent_account(&agent, None, "submit prompt") {
                Ok(true) => return Ok(None),
                Ok(false) => {}
                Err(error) => return Err(error),
            }
        }
        let account_selection = agent.provider_account_profile();
        let account_owner = crate::account_profile::provider_account_authority_owner_for_profile(
            &self.config_projection.snapshot(),
            &self.provider_account_profiles,
            agent.owner_user_id(),
            family,
            account_selection,
        )?;
        let Ok(profile) =
            self.provider_account_profiles
                .get(&account_owner, agent.provider(), account_selection)
        else {
            return Ok(None);
        };
        let normalized_tier = agent
            .service_tier()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "default")
            .map(str::to_string);
        let tier_needs_catalog = normalized_tier
            .as_deref()
            .is_some_and(|tier| tier != "standard");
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
        Ok(Some(LazyAgentSelectionPlan {
            agent,
            family,
            account_owner,
            profile_id: profile.profile_id,
            stored_model,
            model_source,
            stored_effort,
            normalized_tier,
            service_tier_source,
            tier_needs_catalog,
            is_explicit_go,
        }))
    }

    fn finish_lazy_agent_selection(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        resolved_model: Option<String>,
        resolved_effort: Option<String>,
        resolved_tier: Option<String>,
        go_verify: Option<Result<(), DaemonError>>,
    ) -> Result<(), DaemonError> {
        if let Some(verify_result) = go_verify {
            match verify_result {
                Ok(()) => {}
                Err(refusal)
                    if crate::substitute_admission::substitute_can_answer(&refusal)
                        && self.has_usable_substitute(agent)? => {}
                Err(error) => {
                    return Err(error.for_provider_profile_requester(
                        crate::error::provider_profile_refusal::agent_requester(agent),
                    ));
                }
            }
        }
        self.agent_store.resolve_agent_model_selection_durably(
            &self.durable_state_store,
            agent.id(),
            agent.provider(),
            agent.provider_account_profile(),
            agent.model(),
            agent.effort(),
            resolved_model,
            resolved_effort,
            resolved_tier,
        )?;
        let _ = self.session_snapshot(session_id)?;
        Ok(())
    }
}

#[allow(clippy::type_complexity)]
fn select_lazy_agent_from_catalog(
    plan: &LazyAgentSelectionPlan,
    catalog: &crate::provider::OpenCodeProviderCatalog,
) -> Result<
    (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<(String, String)>,
    ),
    DaemonError,
> {
    let choice = choose_with_service_tier(
        catalog,
        plan.agent.provider(),
        Requested {
            value: plan.stored_model.as_deref(),
            source: plan.model_source,
        },
        Requested {
            value: plan.stored_effort.as_deref(),
            source: if plan.stored_effort.is_some() {
                Source::Named
            } else {
                Source::Inherited
            },
        },
        Requested {
            value: plan.normalized_tier.as_deref(),
            source: plan.service_tier_source,
        },
    )
    .map_err(|refusal| model_refused(plan.agent.provider(), &plan.profile_id, refusal))?;
    let pending_go_verify = (!plan.is_explicit_go
        && plan.family == "opencode"
        && crate::account_profile::is_opencode_go_model(Some(&choice.model)))
    .then_some((plan.account_owner.clone(), plan.profile_id.clone()));
    Ok((
        Some(choice.model),
        choice.effort,
        choice.service_tier,
        pending_go_verify,
    ))
}

fn map_catalog_load_error(provider: &str, profile_id: &str, error: DaemonError) -> DaemonError {
    match error {
        DaemonError::LocalTransport {
            operation: crate::provider::OPENCODE_CATALOG_START,
            ..
        } => error,
        _ => DaemonError::LocalTransport {
            operation: "resolve agent model",
            message: format!(
                "the model list of {provider} account `{profile_id}` could not be read: {error}. Check the account and retry"
            ),
        },
    }
}

/// The most model ids an error lists; a catalog such as OpenCode's can hold hundreds.
const LISTED_MODELS: usize = 12;

fn model_refused(provider: &str, profile_id: &str, refusal: ModelRefusal) -> DaemonError {
    let message = match refusal {
        ModelRefusal::NoModelOffered => format!(
            "{provider} account `{profile_id}` offers no models. Check the account and retry"
        ),
        ModelRefusal::NotOffered { wanted, available } => format!(
            "unknown model \"{wanted}\" for provider {provider}; use one of: {}{}",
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
    let message = if crate::provider::canonical_provider_family(provider) == Some("opencode") {
        format!("{message}. If this model needs an account, sign in to its provider in Provider Accounts")
    } else {
        message
    };
    DaemonError::LocalTransport {
        operation: "resolve agent model",
        message,
    }
}
