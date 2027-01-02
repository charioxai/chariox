//! MP-08/MP-10/MP-11: every visitor of an HTTP trigger's page talks to an agent of their own. It has
//! the settings of the trigger's agent and an empty conversation, works in a place of its own
//! (`provider::visitor_place`) and reaches no other agent and no tool. Where an agent cannot be kept
//! to such a place, visitors are refused. A program that calls the address keeps the trigger's agent.
use super::*;
use crate::agent::AgentInstance;
use crate::durable_state::trigger_visitors::TriggerVisitor;
use crate::provider::visitor_place::{started_with, VisitorPlace};
use crate::session::{AgentTrigger, VisitorAccess};

/// How many visitors of one trigger have an agent at a time; the one unused the longest makes room.
pub const VISITOR_AGENTS: usize = 20;

/// Who answers a visitor's next request.
#[derive(Debug, PartialEq, Eq)]
pub enum VisitorAnswerer {
    /// The visitor's own agent.
    Own(String),
    /// The trigger's agent cannot be kept to a visitor's place; the text tells its owner why.
    Refused(String),
    /// Every agent of this trigger's visitors is at work.
    Busy,
}

/// Rooms whose fixture agent counts as one that can be kept to a visitor's place.
#[cfg(any(test, feature = "test-support"))]
pub static OWN_AGENT_ROOMS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(Default::default);

impl KernelRuntimeOwnedState {
    /// Why this agent's address takes no visitors, in words for its owner; none when it does.
    pub fn visitors_refused(&self, agent: &AgentInstance) -> Result<Option<String>, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if OWN_AGENT_ROOMS.lock().unwrap().contains(agent.session_id()) {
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
    pub fn retire_visitor_agent(&self, agent: &AgentInstance) -> Result<(), DaemonError> {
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

    pub fn stop_idle_visitor_agent(&self, agent: &AgentInstance) -> Result<(), DaemonError> {
        self.terminate_idle_provider_runs_for_agent_before_remote_move(agent.session_id(), agent)
            .map(|_| ())
    }

    /// What the owner allows this trigger's visitors at this moment; a deleted trigger allows nothing.
    pub fn visitor_access_now(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<VisitorAccess, DaemonError> {
        Ok(self
            .session_store
            .get_session(session_id)?
            .agent_triggers()
            .iter()
            .find(|trigger| trigger.id() == trigger_id)
            .and_then(AgentTrigger::visitor_access)
            .unwrap_or_default())
    }

    pub fn live_runs_of(&self, agent: &AgentInstance) -> Vec<crate::provider::RuntimeProviderRun> {
        let mut runs = self.provider_store.list_runs();
        runs.retain(|run| {
            run.session_id() == agent.session_id()
                && run.agent_instance_id() == Some(agent.id())
                && run.state() != crate::provider::ProviderRunState::Ended
        });
        runs
    }

    /// Before a visitor's turn: an idle process ends when its sign-in ends too soon or when it was
    /// started with more or less than the owner allows now. The turn then starts a new one.
    pub fn ready_visitor_agent(
        &self,
        agent: &AgentInstance,
        trigger_id: &str,
        sign_in_ends: Option<u64>,
        now: u64,
    ) -> Result<(), DaemonError> {
        let access = self.visitor_access_now(agent.session_id(), trigger_id)?;
        let place = VisitorPlace::of(agent.session_id(), agent.id());
        place.allow(access)?;
        let outdated = place.sign_in_is_outlived(sign_in_ends, now)
            || self
                .live_runs_of(agent)
                .iter()
                .any(|run| started_with(run.provider_config_overrides()) != access);
        if outdated && self.visitor_agent_is_idle(agent)? {
            self.stop_idle_visitor_agent(agent)?;
        }
        Ok(())
    }

    pub fn visitor_agent_is_idle(&self, agent: &AgentInstance) -> Result<bool, DaemonError> {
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
    pub fn read_agent_visitor_access(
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
    pub async fn agent_for_visitor(
        &self,
        session_id: &str,
        trigger: &AgentTrigger,
        visitor: &TriggerVisitor,
    ) -> Result<VisitorAnswerer, DaemonError> {
        let source = self.owned.agent_store.get_agent(trigger.agent_id())?;
        if let Some(why) = self.owned.visitors_refused(&source)? {
            return Ok(VisitorAnswerer::Refused(why));
        }
        let sign_in_ends = self.renew_sign_in_for_visitors(&source).await;
        // Two requests of one visitor at once must not start two agents.
        let _one_at_a_time = self.trigger_firings.visitor_agents.lock().await;
        let store = &self.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        if let Some(agent_id) = store.visitor_agent(session_id, trigger.id(), visitor)? {
            match self.owned.agent_store.get_agent(&agent_id) {
                Ok(agent) if !agent.archived() => {
                    store.visitor_agent_used(&agent_id, now)?;
                    self.owned
                        .ready_visitor_agent(&agent, trigger.id(), sign_in_ends, now)?;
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
        self.owned
            .ready_visitor_agent(&agent, trigger.id(), sign_in_ends, now)?;
        Ok(VisitorAnswerer::Own(agent.id().to_string()))
    }

    /// The owner changed what this trigger's visitors' agents may use. What is taken away ends at
    /// once, also in the middle of an answer; what is given comes with the next request to an idle agent.
    pub async fn keep_visitors_agents_to_the_owners_choice(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<(), DaemonError> {
        // A visitor's request that is starting an agent reads the choice under the same lock.
        let _one_at_a_time = self.trigger_firings.visitor_agents.lock().await;
        let access = self.owned.visitor_access_now(session_id, trigger_id)?;
        let mut failed = None;
        for (agent_id, _) in self
            .owned
            .durable_state_store
            .every_visitor_agent(session_id, trigger_id)?
        {
            // One that fails must not leave the others with what was taken away.
            if let Err(error) = self
                .keep_visitor_agent_to(session_id, &agent_id, access)
                .await
            {
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    pub async fn keep_visitor_agent_to(
        &self,
        session_id: &str,
        agent_id: &str,
        access: VisitorAccess,
    ) -> Result<(), DaemonError> {
        let place = VisitorPlace::of(session_id, agent_id);
        if !place.exists() {
            return Ok(());
        }
        let before = place.allowed();
        // From here on no turn reaches a process that was started with more.
        place.allow(access)?;
        let owned = &self.owned;
        let agent = match owned.agent_store.get_agent(agent_id) {
            Ok(agent) => agent,
            Err(DaemonError::AgentNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let runs = owned.live_runs_of(&agent);
        let taken_away = if runs.is_empty() {
            // A process may be starting with the old choice.
            access.allows_less_than(before)
        } else {
            runs.iter()
                .any(|run| access.allows_less_than(started_with(run.provider_config_overrides())))
        };
        if !taken_away {
            return Ok(());
        }
        // The process ends before its turn is settled, so a waiting request starts a new one.
        for run in runs {
            let (_, key) = self.finish_provider_process_retirement(run.id()).await?;
            owned.remove_provider_process_tracking_for_run(run.id(), key);
            let outcome = owned
                .provider_store
                .terminate_run_provider_only(session_id, run.id())?;
            owned.clear_active_provider_run_session_pointer(session_id, run.id())?;
            owned.provider_run_projection.update(outcome.into_run());
        }
        let session = owned.session_store.get_session(session_id)?;
        let Some(active) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(());
        };
        match self
            .cancel_local_prompt_without_provider(
                session_id,
                agent_id,
                active.id(),
                crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            )
            .await
        {
            Ok(_) | Err(DaemonError::NoActivePrompt { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn make_room_for_a_visitor(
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

    pub async fn start_visitor_agent(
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

    /// Claude renews its own sign-in when it runs for the owner; a visitor's process cannot. Answers
    /// when the account's sign-in ends now. A renewal that fails is reported by the launch that finds
    /// no sign-in.
    pub async fn renew_sign_in_for_visitors(&self, agent: &AgentInstance) -> Option<u64> {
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
                return Ok(None);
            };
            let ends = || {
                let access = profiles.claude_access(&owner, &profile.profile_id)?;
                Ok::<_, DaemonError>(access.map(|access| access.ends_at_ms))
            };
            let now = crate::session::unix_epoch_ms();
            if ends()?.is_some_and(|ends| crate::provider::visitor_place::ends_soon(ends, now)) {
                crate::local::provider_requests::refresh_provider_account_profile_with_config(
                    &profiles,
                    &owner,
                    "claude",
                    &profile.profile_id,
                    &config,
                )?;
            }
            ends()
        })
        .await;
        match renewal {
            Ok(Ok(ends)) => ends,
            Ok(Err(error)) => {
                tracing::warn!(%error, "the sign-in of a visitor's agent could not be renewed");
                None
            }
            Err(_) => None,
        }
    }

    /// Puts away the agents of every trigger that is gone, with their folders: nobody can write to
    /// them or read their answers any more. One at work finishes first; a later pass takes it.
    pub async fn end_agents_of_gone_triggers(&self) -> Result<(), DaemonError> {
        let state = self.clone();
        let to_end =
            tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>, DaemonError> {
                let store = &state.owned.durable_state_store;
                let mut to_end = Vec::new();
                for (session_id, trigger_id) in store.triggers_with_visitor_agents()? {
                    let Ok(session) = state.owned.session_store.get_session(&session_id) else {
                        continue;
                    };
                    let mut triggers = session.agent_triggers().iter();
                    if triggers.any(|trigger| trigger.id() == trigger_id) {
                        continue;
                    }
                    for (agent_id, current) in
                        store.every_visitor_agent(&session_id, &trigger_id)?
                    {
                        if !current && !VisitorPlace::of(&session_id, &agent_id).exists() {
                            continue;
                        }
                        to_end.push((session_id.clone(), agent_id));
                    }
                }
                Ok(to_end)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "agent.lifecycle",
                message: format!("gone trigger visitor scan failed: {error}"),
            })??;
        for (session_id, agent_id) in to_end {
            if let Err(error) = self.end_visitor_agent(&session_id, &agent_id).await {
                tracing::warn!(%error, session_id, agent_id,
                    "the agent of a deleted trigger's visitor is put away in the next pass");
            }
        }
        Ok(())
    }

    pub async fn end_visitor_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        match self.owned.agent_store.get_agent(agent_id) {
            Ok(agent) => {
                if !self.owned.visitor_agent_is_idle(&agent)? {
                    return Ok(());
                }
                self.owned.retire_visitor_agent(&agent)?;
            }
            Err(DaemonError::AgentNotFound { .. }) => {
                self.owned
                    .durable_state_store
                    .retire_visitor_agent(agent_id)?;
            }
            Err(error) => return Err(error),
        }
        // A process that still writes would make the folder again.
        super::session_lifecycle_runtime_state::end_agent_processes(session_id, agent_id).await?;
        VisitorPlace::of(session_id, agent_id).remove();
        Ok(())
    }
}
