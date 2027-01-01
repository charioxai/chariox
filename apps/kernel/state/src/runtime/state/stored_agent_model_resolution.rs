//! Agents stored before every agent carried an explicit model and variant get them at start-up,
//! from the catalog of their own account, the same way a provider switch would.

use super::*;

impl KernelRuntimeState {
    /// Local agents whose provider has a catalog but who store no model or no variant.
    pub fn agents_missing_model_choice(&self) -> Vec<crate::agent::AgentInstance> {
        self.list_agents()
            .into_iter()
            .filter(|agent| {
                agent.remote_execution().is_none()
                    && crate::provider::canonical_provider_family(agent.provider()).is_some()
                    && (agent.model().is_none() || agent.effort().is_none())
            })
            .collect()
    }

    /// Gives each such agent the model and variant its account offers. An agent whose catalog
    /// entry confirms what it already runs (a model without variants is complete) is left alone, so
    /// a restart never retires the workflow copies made from it. An agent that is busy or whose
    /// account catalog cannot be read stays as it is and is logged; the next start retries.
    pub async fn resolve_stored_agent_models(&self) {
        for agent in self.agents_missing_model_choice() {
            let is_busy = self
                .owned
                .session_store
                .get_session(agent.session_id())
                .ok()
                .is_some_and(|session| {
                    self.owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, agent.id())
                        .is_some()
                });
            if is_busy {
                continue;
            }
            let resolved = self
                .resolve_new_agent_selection(
                    agent.owner_user_id(),
                    agent.provider(),
                    Some(agent.provider_account_profile()),
                    agent.model().map(str::to_string),
                    super::agent_model_choice::Source::Kept,
                    agent.effort().map(str::to_string),
                    super::agent_model_choice::Source::Inherited,
                    agent.service_tier().map(str::to_string),
                    super::agent_model_choice::Source::Kept,
                )
                .await;
            let result = match resolved {
                Ok((model, effort, service_tier))
                    if model.as_deref() == agent.model()
                        && effort.as_deref() == agent.effort()
                        && service_tier.as_deref() == agent.service_tier() =>
                {
                    continue;
                }
                Ok(_) => self
                    .update_agent_profile_as(
                        agent.session_id(),
                        agent.id(),
                        agent.owner_user_id(),
                        None,
                        None,
                        None,
                        None,
                        None,
                        SettingsContext::startup_default(),
                    )
                    .await
                    .map(drop),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                crate::logging::error_with_fields(
                    "agent.model",
                    "could not give a stored agent its model",
                    serde_json::json!({ "agent": agent.id(), "error": error.to_string() }),
                );
            }
        }
    }
}
