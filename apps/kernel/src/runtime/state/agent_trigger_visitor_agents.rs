//! MP-08/MP-10/MP-11: every visitor of an HTTP trigger's page talks to an agent of their own. It has
//! the settings of the trigger's agent and an empty conversation, works in a place of its own
//! (`provider::visitor_place`) and reaches no other agent and no tool. Where an agent cannot be kept
//! to such a place, visitors are refused. A program that calls the address keeps the trigger's agent.
use super::*;
use crate::agent::AgentInstance;
use crate::durable_state::trigger_visitors::TriggerVisitor;
use crate::provider::visitor_place::VisitorPlace;
use crate::session::AgentTrigger;

/// How many visitors of one trigger have an agent at a time; the one unused the longest makes room.
pub(super) const VISITOR_AGENTS: usize = 20;

/// Who answers a visitor's next request.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum VisitorAnswerer {
    /// The visitor's own agent.
    Own(String),
    /// The trigger's agent cannot be kept to a visitor's place; the text tells its owner why.
    Refused(String),
    /// Every agent of this trigger's visitors is at work.
    Busy,
}

impl KernelRuntimeOwnedState {
    /// Why this agent's address takes no visitors, in words for its owner; none when it does.
    pub(crate) fn visitors_refused(
        &self,
        agent: &AgentInstance,
    ) -> Result<Option<String>, DaemonError> {
        #[cfg(test)]
        if tests::OWN_AGENT_ROOMS
            .lock()
            .unwrap()
            .contains(agent.session_id())
        {
            return Ok(None);
        }
        let provider = crate::provider::canonical_provider_family(agent.provider());
        let why = if agent.remote_execution().is_some() {
            "this agent works on another computer"
        } else if agent.answers_visitor() {
            "this agent already answers one visitor"
        } else if agent.is_metaagent() {
            "this agent leads others"
        } else if !cfg!(target_os = "linux") {
            "visitors' agents can only be kept apart from your files on Linux"
        } else if provider != Some("claude") {
            "visitors' agents can only be kept apart from your files with Claude"
        } else if !crate::provider::visitor_place::supported(agent.provider()) {
            "visitors' agents cannot be kept apart from your files here"
        } else {
            let room = self.session_store.get_session(agent.session_id())?;
            let folder = crate::app::chosen_workspace(room.worktree_id(), agent.worktree_id());
            if crate::provider::visitor_place::may_be_shared(&folder) {
                return Ok(None);
            }
            "this agent works in a folder that holds your private files"
        };
        Ok(Some(why.to_string()))
    }

    /// Ends the visitor's use of this agent: its process stops and it leaves the Room's panes. What
    /// it answered stays readable for its visitor.
    fn retire_visitor_agent(&self, agent: &AgentInstance) -> Result<(), DaemonError> {
        self.durable_state_store.retire_visitor_agent(agent.id())?;
        self.stop_idle_visitor_agent(agent)?;
        if !agent.hidden() {
            let hidden = self.agent_store.set_agent_hidden(agent.id(), true)?;
            self.durable_state_store.append_event(
                "agent.updated",
                Some(hidden.id().to_string()),
                serde_json::json!({ "agent": hidden, "capability_name": serde_json::Value::Null }),
            )?;
            self.runtime_projection_changes.record_change();
        }
        Ok(())
    }

    fn stop_idle_visitor_agent(&self, agent: &AgentInstance) -> Result<(), DaemonError> {
        self.terminate_idle_provider_runs_for_agent_before_remote_move(agent.session_id(), agent)
            .map(|_| ())
    }

    fn visitor_agent_is_idle(&self, agent: &AgentInstance) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(agent.session_id())?;
        let (active, queued) = self.prompt_state_owner.state_parts(&session, agent.id());
        Ok(active.is_none()
            && queued.is_empty()
            && self
                .unsettled_agent_wakes(agent.session_id(), agent.id())?
                .is_empty())
    }
}

impl KernelRuntimeState {
    /// Tells the owner whether this agent's address takes visitors, before and after it has one.
    pub(crate) fn read_agent_visitor_access(
        &self,
        request: crate::local::ReadAgentVisitorAccessRequest,
        caller: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let agent = self.owned.ensure_agent_prompt_access(
            &request.agent_id,
            caller,
            "read agent visitor access",
        )?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id,
                agent_id: request.agent_id,
            });
        }
        Ok(crate::local::LocalDaemonResponse::AgentVisitorAccessRead {
            refused: self.owned.visitors_refused(&agent)?,
        })
    }

    /// The agent for this visitor's next request; a new visitor gets a new one.
    pub(super) async fn agent_for_visitor(
        &self,
        session_id: &str,
        trigger: &AgentTrigger,
        visitor: &TriggerVisitor,
    ) -> Result<VisitorAnswerer, DaemonError> {
        let source = self.owned.agent_store.get_agent(trigger.agent_id())?;
        if let Some(why) = self.owned.visitors_refused(&source)? {
            return Ok(VisitorAnswerer::Refused(why));
        }
        self.renew_sign_in_for_visitors(&source).await;
        // Two requests of one visitor at once must not start two agents.
        let _one_at_a_time = self.trigger_firings.visitor_agents.lock().await;
        let store = &self.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        if let Some(agent_id) = store.visitor_agent(session_id, trigger.id(), visitor)? {
            match self.owned.agent_store.get_agent(&agent_id) {
                Ok(agent) if !agent.archived() => {
                    store.visitor_agent_used(&agent_id, now)?;
                    // Its next turn starts the program again, with a sign-in that lasts.
                    if VisitorPlace::of(session_id, &agent_id).sign_in_ends_soon(now)
                        && self.owned.visitor_agent_is_idle(&agent)?
                    {
                        self.owned.stop_idle_visitor_agent(&agent)?;
                    }
                    return Ok(VisitorAnswerer::Own(agent_id));
                }
                // The owner deleted it: the visitor starts over.
                Ok(_) | Err(DaemonError::AgentNotFound { .. }) => {
                    store.retire_visitor_agent(&agent_id)?;
                }
                Err(error) => return Err(error),
            }
        }
        if !self.make_room_for_a_visitor(session_id, trigger.id())? {
            return Ok(VisitorAnswerer::Busy);
        }
        let agent = self.start_visitor_agent(&source, trigger).await?;
        store.record_visitor_agent(session_id, trigger.id(), visitor, agent.id(), now)?;
        Ok(VisitorAnswerer::Own(agent.id().to_string()))
    }

    fn make_room_for_a_visitor(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<bool, DaemonError> {
        let store = &self.owned.durable_state_store;
        let agents = store.visitor_agents(session_id, trigger_id)?;
        let mut in_use = agents.len();
        for current in agents {
            if in_use < VISITOR_AGENTS {
                break;
            }
            match self.owned.agent_store.get_agent(&current.agent_id) {
                Ok(agent) if self.owned.visitor_agent_is_idle(&agent)? => {
                    self.owned.retire_visitor_agent(&agent)?;
                }
                Ok(_) => continue,
                Err(DaemonError::AgentNotFound { .. }) => {
                    store.retire_visitor_agent(&current.agent_id)?;
                }
                Err(error) => return Err(error),
            }
            in_use -= 1;
        }
        Ok(in_use < VISITOR_AGENTS)
    }

    async fn start_visitor_agent(
        &self,
        source: &AgentInstance,
        trigger: &AgentTrigger,
    ) -> Result<AgentInstance, DaemonError> {
        let room = source.session_id();
        let mut number = self
            .owned
            .durable_state_store
            .visitor_agents_so_far(room, trigger.id())?
            + 1;
        let taken = self.owned.agent_store.get_session_agents(room);
        let name = loop {
            let name = format!("Visitor {number}");
            if !taken.iter().any(|agent| agent.alias() == Some(&name)) {
                break name;
            }
            number += 1;
        };
        let mut request = crate::agent::CreateAgentRequest::new(room, source.provider())
            .with_owner_user_id(source.owner_user_id())
            .with_account_profile(source.provider_account_profile())
            .with_max_context_tokens(source.max_context_tokens())
            .with_settings_of(source)
            .with_parent(source)
            .with_alias(name);
        if let Some(service_tier) = source.service_tier() {
            request = request.with_service_tier(service_tier);
        }
        // No turn of the trigger's agent asked for it, so none waits for its answers.
        request.stall_recovery = true;
        request.answers_visitor = true;
        self.spawn_agent(request).await
    }

    /// Claude renews its own sign-in when it runs for the owner; a visitor's process cannot. A
    /// renewal that fails is reported by the launch that finds no sign-in.
    async fn renew_sign_in_for_visitors(&self, agent: &AgentInstance) {
        let config = self.owned.config_projection.snapshot();
        let profiles = self.owned.provider_account_profiles.clone();
        let (caller, account) = (
            agent.owner_user_id().to_string(),
            agent.provider_account_profile().to_string(),
        );
        let renewal = tokio::task::spawn_blocking(move || {
            let owner = crate::account_profile::provider_account_authority_owner_for_profile(
                &config, &profiles, &caller, "claude", &account,
            )?;
            let Some(profile) = profiles.find(&owner, "claude", &account)? else {
                return Ok(());
            };
            if crate::provider::visitor_place::sign_in_needs_renewal(
                &profiles,
                &owner,
                &profile.profile_id,
                crate::session::unix_epoch_ms(),
            )? {
                crate::local::provider_requests::refresh_provider_account_profile_with_config(
                    &profiles,
                    &owner,
                    "claude",
                    &profile.profile_id,
                    &config,
                )?;
            }
            Ok::<_, DaemonError>(())
        })
        .await;
        if let Ok(Err(error)) = renewal {
            tracing::warn!(%error, "the sign-in of a visitor's agent could not be renewed");
        }
    }

    /// The trigger is gone: nobody writes to its visitors' agents any more.
    pub(super) fn end_visitor_agents(&self, session_id: &str, trigger_id: &str) {
        let end = || -> Result<(), DaemonError> {
            for current in self
                .owned
                .durable_state_store
                .visitor_agents(session_id, trigger_id)?
            {
                match self.owned.agent_store.get_agent(&current.agent_id) {
                    // One at work finishes its answer first; it gets nothing new.
                    Ok(agent) if self.owned.visitor_agent_is_idle(&agent)? => {
                        self.owned.retire_visitor_agent(&agent)?;
                    }
                    _ => self
                        .owned
                        .durable_state_store
                        .retire_visitor_agent(&current.agent_id)?,
                }
            }
            Ok(())
        };
        if let Err(error) = end() {
            tracing::warn!(%error, session_id, trigger_id,
                "the agents of a deleted trigger's visitors could not all be ended");
        }
    }
}

#[cfg(test)]
#[path = "agent_trigger_visitor_agents_tests.rs"]
pub(super) mod tests;
