//! Validates a home-owned worker profile before the async compaction seam.
use super::RemoteLeaseRuntime;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::transport::relay_peer::RelayAgentExecutionProfile;

pub(crate) struct PreparedLeasedProfileUpdate {
    pub(crate) leased_agent: LeasedAgent,
    pub(crate) profile: RelayAgentExecutionProfile,
    pub(crate) changed: bool,
    /// A change accepted while the agent's turn runs: its process takes the profile at its next
    /// step boundary, so the commit leaves it running.
    pub(crate) while_turn_runs: bool,
}

impl RemoteLeaseRuntime<'_> {
    #[cfg(test)]
    pub(crate) fn update_leased_agent_profile(
        &mut self,
        leased_agent_id: &str,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<LeasedAgent, DaemonError> {
        let prepared = self.prepare_leased_agent_profile(
            leased_agent_id,
            provider,
            account_profile,
            model,
            effort,
            None,
            false,
        )?;
        self.commit_leased_agent_profile(prepared)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_leased_agent_profile(
        &mut self,
        leased_agent_id: &str,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        while_turn_runs: bool,
    ) -> Result<PreparedLeasedProfileUpdate, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let account_profile =
            self.resolve_leased_profile_account(&leased_agent, &provider, &account_profile)?;
        if crate::provider::adapter_key_for_provider(&leased_agent.provider) != "codex" {
            self.ensure_leased_provider_capacity(&provider, Some(leased_agent_id))?;
        }
        let profile_changed = leased_agent.provider != provider
            || leased_agent.account_profile != account_profile
            || leased_agent.model != model
            || leased_agent.effort != effort
            || leased_agent.service_tier != service_tier;
        // A delivery retry may confirm its profile after the original prompt started.
        // Confirmation is read-only; an actual change still requires an idle agent.
        if !profile_changed {
            let backing = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
            if backing.provider() != provider
                || backing.provider_account_profile() != account_profile
                || backing.model() != model.as_deref()
                || backing.effort() != effort.as_deref()
                || backing.service_tier() != service_tier.as_deref()
            {
                return Err(DaemonError::LocalTransport {
                    operation: "confirm leased agent profile",
                    message: "leased profile differs from the backing agent; rebind the remote agent before dispatch".to_string(),
                });
            }
            return Ok(PreparedLeasedProfileUpdate {
                leased_agent,
                profile: RelayAgentExecutionProfile {
                    provider,
                    account_profile,
                    model,
                    effort,
                    service_tier,
                },
                changed: false,
                while_turn_runs,
            });
        }
        let active_turn = self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_some();
        let queued = self
            .app
            .prompt_owner_peek_next_queued_prompt(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_some();
        if active_turn && !while_turn_runs {
            return Err(super::provider_run::leased_turn_still_running_error(
                "a provider run with the selected profile",
            ));
        }
        if !active_turn && queued {
            return Err(DaemonError::LocalTransport {
                operation: "update leased agent profile",
                message: format!(
                    "leased agent `{leased_agent_id}` has a queued prompt; update the profile after pending work finishes"
                ),
            });
        }

        Ok(PreparedLeasedProfileUpdate {
            leased_agent,
            profile: RelayAgentExecutionProfile {
                provider,
                account_profile,
                model,
                effort,
                service_tier,
            },
            changed: true,
            while_turn_runs,
        })
    }

    pub(crate) fn commit_leased_agent_profile(
        &mut self,
        prepared: PreparedLeasedProfileUpdate,
    ) -> Result<LeasedAgent, DaemonError> {
        let RelayAgentExecutionProfile {
            provider,
            account_profile,
            model,
            effort,
            service_tier,
        } = prepared.profile;
        let leased_agent = prepared.leased_agent;
        let leased_agent_id = leased_agent.id.as_str();
        // Projection cursors may advance while /compact runs. The selected
        // profile and backing identity must still be the validated ones.
        let current = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            }
        })?;
        if current.provider != leased_agent.provider
            || current.account_profile != leased_agent.account_profile
            || current.model != leased_agent.model
            || current.effort != leased_agent.effort
            || current.service_tier != leased_agent.service_tier
            || current.backing_agent_id != leased_agent.backing_agent_id
            || current.backing_session_id != leased_agent.backing_session_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "update leased agent profile",
                message: "leased profile changed while preparing the transition".into(),
            });
        }
        if !prepared.changed {
            return Ok(current.clone());
        }
        self.resolve_leased_profile_account(&leased_agent, &provider, &account_profile)?;
        if crate::provider::adapter_key_for_provider(&leased_agent.provider) != "codex" {
            self.ensure_leased_provider_capacity(&provider, Some(leased_agent_id))?;
        }
        if !prepared.while_turn_runs
            && self
                .app
                .prompt_owner_active_prompt_for_agent(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )?
                .is_some()
        {
            return Err(DaemonError::LocalTransport {
                operation: "update leased agent profile",
                message: "leased agent has an active turn".into(),
            });
        }
        let backing_agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
        // A new transfer can already resolve the home's id to the copy. The previous session
        // still belongs to the physical profile the worker run actually used.
        let source_account = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .map(|run| run.account_profile().to_string())
            .unwrap_or_else(|| backing_agent.provider_account_profile().to_string());
        if !prepared.while_turn_runs {
            self.terminate_backing_provider_runtime(&leased_agent);
        }
        let resume_state = backing_agent.provider_resume_state().after_profile_change(
            backing_agent.provider(),
            &source_account,
            backing_agent.model(),
            &provider,
            &account_profile,
            model.as_deref(),
        );
        let mut backing_updated = self
            .app
            .agents
            .set_agent_runtime_profile_with_account_profile(
                &leased_agent.backing_agent_id,
                &provider,
                model.clone(),
                effort.clone(),
                Some(account_profile.clone()),
                resume_state,
            )?;
        backing_updated.set_service_tier(service_tier.clone());
        self.app.agents.write().restore_agent(backing_updated);
        let updated = self
            .app
            .leased_agents
            .get_mut(leased_agent_id)
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        updated.provider = provider;
        updated.account_profile = account_profile;
        updated.model = model;
        updated.effort = effort;
        updated.service_tier = service_tier;
        Ok(updated.clone())
    }
}
