// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, MutexGuard};

use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::extension::{ExtensionGrant, ExtensionKind, RemoteExtensionManifestSyncStatus};
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ExternalProviderImportMetadata, ProviderResumeState,
};
use crate::session::{RuntimeSession, SessionService};

use super::{
    AgentInstance, AgentService, AgentState, AgentSubstituteProfile, CreateAgentRequest,
    RemoteAgentBinding, UsageLimitStop,
};

#[derive(Debug, Clone)]
pub struct AgentServiceStore {
    inner: Arc<Mutex<AgentService>>,
    // Membership order is independent of roster reads while an addition commits to disk.
    membership_changes: Arc<Mutex<()>>,
    // Serializes durable profile commits without blocking `agent_store` readers during disk I/O.
    // Lock order: `durable_profile_writes` -> `prompt_state_owner` -> `provider_store` -> `agent_store`.
    durable_profile_writes: Arc<Mutex<()>>,
}

#[derive(Debug)]
pub enum ProviderResumeClearOutcome {
    Cleared,
    AlreadyAbsent,
    Required,
    Superseded { current_provider_session_id: String },
}

impl AgentServiceStore {
    pub fn new(service: AgentService) -> Self {
        Self {
            inner: Arc::new(Mutex::new(service)),
            membership_changes: Arc::new(Mutex::new(())),
            durable_profile_writes: Arc::new(Mutex::new(())),
        }
    }

    pub fn lock_durable_profile_write(&self) -> MutexGuard<'_, ()> {
        crate::runtime::checked_lock::lock_watched(
            "agent_durable_profile_writes",
            &self.durable_profile_writes,
        )
        .expect("agent durable profile write lock poisoned")
    }

    pub fn patch_committed_agent(
        &self,
        agent_id: &str,
        fallback: AgentInstance,
        patch: impl FnOnce(&mut AgentInstance),
    ) -> AgentInstance {
        let mut agents = self.write();
        let Ok(mut live) = agents.get_agent(agent_id) else {
            return fallback;
        };
        patch(&mut live);
        agents.restore_agent(live)
    }

    pub fn has_pending_profile(&self, agent_id: &str) -> bool {
        self.read().has_pending_profile(agent_id)
    }

    pub fn read(&self) -> MutexGuard<'_, AgentService> {
        self.inner.lock().expect("agent service mutex poisoned")
    }

    pub fn write(&self) -> MutexGuard<'_, AgentService> {
        self.inner.lock().expect("agent service mutex poisoned")
    }

    pub fn try_get_session_agents_for_projection(
        &self,
        session_id: &str,
    ) -> Option<Vec<AgentInstance>> {
        match self.inner.try_lock() {
            Ok(service) => Some(service.get_session_agents(session_id)),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("agent service mutex poisoned"),
        }
    }

    pub fn create_agent(
        &self,
        request: CreateAgentRequest,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write().create_agent(request, sessions)
    }

    pub fn draft_agent(
        &self,
        request: CreateAgentRequest,
        sessions: &SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().draft_agent(request, sessions)
    }

    pub fn create_placed_agent(
        &self,
        request: CreateAgentRequest,
        draft: &AgentInstance,
        binding: RemoteAgentBinding,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write()
            .create_placed_agent(request, draft, binding, sessions)
    }

    pub fn create_agents(
        &self,
        requests: Vec<CreateAgentRequest>,
        sessions: &mut SessionService,
    ) -> Result<Vec<AgentInstance>, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write().create_agents(requests, sessions)
    }

    pub fn create_agent_for_session(
        &self,
        request: CreateAgentRequest,
        session: &RuntimeSession,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        let (created, publisher) = {
            let mut service = self.write();
            let created = service.create_agent_for_session(request, session)?;
            (created, service.outside_events.clone())
        };
        super::outside_events::publish_membership(
            publisher.as_ref(),
            &created,
            crate::local::EventSessionState::AgentAdded,
        )?;
        Ok(created)
    }

    pub fn restore_agent(&self, agent: AgentInstance) -> AgentInstance {
        self.write().restore_agent(agent)
    }

    /// Gives an agent of `old` the owner that `stored` already has in the durable state. An
    /// agent that changed since it was read for that, a new name for instance, is stored
    /// once more, so a restart keeps the change too.
    pub fn enroll_agent_owner(
        &self,
        durable_state_store: &DurableKernelStateStore,
        old: &str,
        stored: &AgentInstance,
    ) -> Result<(), DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let Ok(previous) = self.get_agent(stored.id()) else {
            return Ok(());
        };
        let mut updated = previous.clone();
        if updated.owner_user_id() == old {
            updated.set_owner_user_id(stored.owner_user_id());
        }
        if updated != *stored {
            durable_state_store.append_event(
                "agent.updated",
                Some(stored.id().to_owned()),
                serde_json::json!({ "agent": &updated }),
            )?;
        }
        if updated != previous {
            let new_owner = updated.owner_user_id().to_string();
            let _ = self.patch_committed_agent(stored.id(), updated, |live| {
                if live.owner_user_id() == old {
                    live.set_owner_user_id(&new_owner);
                }
            });
        }
        Ok(())
    }

    pub fn assign_missing_default_aliases(&self) -> usize {
        self.write().assign_missing_default_aliases()
    }

    pub fn materialize_publication_agent(
        &self,
        agent: AgentInstance,
        session_id: &str,
        owner_user_id: Option<&str>,
    ) -> AgentInstance {
        self.write()
            .materialize_publication_agent(agent, session_id, owner_user_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize_workflow_runtime_agent(
        &self,
        agent: AgentInstance,
        session_id: &str,
        worktree_id: &str,
    ) -> AgentInstance {
        self.write()
            .materialize_workflow_runtime_agent(agent, session_id, worktree_id)
    }

    pub fn remove_workflow_runtime_agent(
        &self,
        agent_id: &str,
        is_processing: bool,
    ) -> Option<AgentInstance> {
        self.write()
            .remove_workflow_runtime_agent(agent_id, is_processing)
    }

    pub fn materialize_workflow_runtime_agent_by_agent(
        &self,
        agent: AgentInstance,
        session_id: &str,
        worktree_id: &str,
        creator: Option<&str>,
    ) -> AgentInstance {
        self.write().materialize_workflow_runtime_agent_by_agent(
            agent,
            session_id,
            worktree_id,
            creator,
        )
    }

    pub fn destroy_workflow_runtime_agent(
        &self,
        agent_id: &str,
        is_processing: bool,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write()
            .destroy_workflow_runtime_agent(agent_id, is_processing, sessions)
    }

    pub fn create_default_agent(
        &self,
        session_id: &str,
        worktree_id: &str,
        provider: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write()
            .create_default_agent(session_id, worktree_id, provider, sessions)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn archive_agent(
        &self,
        agent_id: &str,
        archived: bool,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().archive_agent(agent_id, archived, sessions)
    }

    pub fn set_agent_hidden(
        &self,
        agent_id: &str,
        hidden: bool,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_agent_hidden(agent_id, hidden)
    }

    pub fn destroy_agent(
        &self,
        agent_id: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let _membership = self
            .membership_changes
            .lock()
            .expect("membership mutex poisoned");
        self.write().destroy_agent(agent_id, sessions)
    }

    pub fn focus_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().focus_agent(session_id, agent_id, sessions)
    }

    pub fn repair_stale_session_focus(
        &self,
        session_id: &str,
        sessions: &mut SessionService,
    ) -> Result<bool, DaemonError> {
        self.write()
            .repair_stale_session_focus(session_id, sessions)
    }

    pub fn cycle_focus(
        &self,
        session_id: &str,
        sessions: &mut SessionService,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        self.write().cycle_focus(session_id, sessions)
    }

    pub fn set_agent_state(
        &self,
        agent_id: &str,
        state: AgentState,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_agent_state(agent_id, state)
    }

    pub fn mark_unexpected_provider_exit_error(
        &self,
        agent_id: &str,
        had_active_prompt: bool,
    ) -> Result<bool, DaemonError> {
        if !had_active_prompt || self.get_agent(agent_id)?.state() == AgentState::Error {
            return Ok(false);
        }
        self.set_agent_state(agent_id, AgentState::Error)?;
        Ok(true)
    }

    pub fn clear_local_prompt_error(&self, agent_id: &str) -> Result<bool, DaemonError> {
        if self.get_agent(agent_id)?.state() != AgentState::Error {
            return Ok(false);
        }
        self.set_agent_state(agent_id, AgentState::Idle)?;
        Ok(true)
    }

    pub fn set_agent_processing(
        &self,
        agent_id: &str,
        is_processing: bool,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_agent_processing(agent_id, is_processing)
    }

    pub fn note_agent_event_activity(&self, agent_id: &str, at_ms: u64) -> bool {
        self.write().note_agent_event_activity(agent_id, at_ms)
    }

    pub fn note_prompt_sent_at(
        &self,
        agent_id: &str,
        timestamp_ms: u64,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().note_prompt_sent_at(agent_id, timestamp_ms)
    }

    pub fn set_agent_runtime_profile(
        &self,
        agent_id: &str,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_agent_runtime_profile(agent_id, provider, model, effort, resume_state)
    }

    pub fn set_agent_provider_resume_state(
        &self,
        agent_id: &str,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_agent_provider_resume_state(agent_id, resume_state)
    }

    pub fn set_agent_runtime_profile_with_account_profile(
        &self,
        agent_id: &str,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
        account_profile: Option<String>,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_agent_runtime_profile_with_account_profile(
            agent_id,
            provider,
            model,
            effort,
            account_profile,
            resume_state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_agent_runtime_profile_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
        account_profile: Option<String>,
        resume_state: ProviderResumeState,
        provider_run_id: Option<&str>,
        reason: Option<&str>,
    ) -> Result<AgentInstance, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let previous = self.get_agent(agent_id)?;
        let mut updated = previous.clone();
        updated.set_provider(provider.to_string());
        updated.set_model(model.clone());
        updated.set_effort(effort.clone());
        if account_profile.is_some() {
            updated.set_account_profile(account_profile.clone());
        }
        updated.set_provider_resume_state(resume_state.clone());
        // Every provider poll repeats the resume state; only a change is history.
        if updated == previous {
            return Ok(updated);
        }
        let mut payload = serde_json::json!({ "agent": &updated });
        if let Some(provider_run_id) = provider_run_id {
            payload["provider_run_id"] = serde_json::Value::String(provider_run_id.to_string());
        }
        if let Some(reason) = reason {
            payload["reason"] = serde_json::Value::String(reason.to_string());
        }
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            payload,
        )?;
        Ok(self.patch_committed_agent(agent_id, updated, |live| {
            live.set_provider(provider.to_string());
            live.set_model(model);
            live.set_effort(effort);
            if account_profile.is_some() {
                live.set_account_profile(account_profile);
            }
            live.set_provider_resume_state(resume_state);
        }))
    }

    /// Syncs an agent's durable runtime profile from a provider run that just finished launching.
    /// Preserves explicit effort when a same-family run carries no variant, and never reverts a
    /// newer profile update that already marked this run stale or ended it while it was starting.
    pub fn sync_agent_profile_from_launched_run_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        provider_store: Option<&crate::provider::ProviderProcessServiceStore>,
        agent_id: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<AgentInstance, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let account_selection =
            crate::account_profile::provider_account_selection_for_run(run).to_string();
        let (previous, updated, run_settings_stale, next_model, next_effort, next_resume) = {
            // Re-check live `settings_stale` and `Ended` under `provider_store` before reading
            // `agent_store` (matching `provider_store` -> `agent_store` lock order), then
            // release both locks before appending to SQLite.
            let providers = provider_store.map(crate::provider::ProviderProcessServiceStore::read);
            let run_settings_stale = run.settings_stale()
                || run.state() == crate::provider::ProviderRunState::Ended
                || providers.as_ref().is_some_and(|service| {
                    service.get_run(run.id()).map_or(true, |live| {
                        live.settings_stale()
                            || live.state() == crate::provider::ProviderRunState::Ended
                    })
                });
            let previous = self.get_agent(agent_id)?;
            drop(providers);
            let mut updated = previous.clone();
            if run_settings_stale {
                if (previous.provider(), previous.provider_account_profile())
                    != (run.provider(), account_selection.as_str())
                    || run.resume_state().is_empty()
                {
                    return Ok(previous);
                }
                let merged_resume = run
                    .resume_state()
                    .with_preserved_remembered_sessions(previous.provider_resume_state());
                updated.set_provider_resume_state(merged_resume.clone());
                (previous, updated, true, None, None, merged_resume)
            } else {
                let same_provider_family =
                    crate::provider::canonical_provider_family(run.provider())
                        .unwrap_or(run.provider())
                        == crate::provider::canonical_provider_family(previous.provider())
                            .unwrap_or(previous.provider());
                let model = if run.model().trim().is_empty() {
                    previous.model().map(str::to_string)
                } else {
                    Some(run.model().to_string())
                };
                let effort = run.variant().map(str::to_string).or_else(|| {
                    same_provider_family
                        .then(|| previous.effort().map(str::to_string))
                        .flatten()
                });
                let transitioned = previous.provider_resume_state().after_profile_change(
                    previous.provider(),
                    previous.provider_account_profile(),
                    previous.model(),
                    run.provider(),
                    &account_selection,
                    model.as_deref(),
                );
                let merged_resume = if run.resume_state().is_empty() {
                    transitioned
                } else {
                    run.resume_state()
                        .with_preserved_remembered_sessions(&transitioned)
                };
                updated.set_provider(run.provider().to_string());
                updated.set_model(model.clone());
                updated.set_effort(effort.clone());
                updated.set_account_profile(Some(account_selection.clone()));
                updated.set_provider_resume_state(merged_resume.clone());
                (previous, updated, false, model, effort, merged_resume)
            }
        };
        if updated == previous {
            return Ok(updated);
        }
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            serde_json::json!({ "agent": &updated, "provider_run_id": run.id() }),
        )?;
        Ok(self.patch_committed_agent(agent_id, updated, |live| {
            if !run_settings_stale {
                live.set_provider(run.provider().to_string());
                live.set_model(next_model);
                live.set_effort(next_effort);
                live.set_account_profile(Some(account_selection));
            }
            live.set_provider_resume_state(next_resume);
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_agent_model_selection_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        expected_provider: &str,
        expected_account_profile: &str,
        expected_model: Option<&str>,
        expected_effort: Option<&str>,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let previous = self.get_agent(agent_id)?;
        if previous.provider() != expected_provider
            || previous.provider_account_profile() != expected_account_profile
            || previous.model() != expected_model
            || previous.effort() != expected_effort
        {
            return Ok(previous);
        }
        let mut updated = previous.clone();
        updated.set_model(model.clone());
        updated.set_effort(effort.clone());
        if service_tier.is_some() {
            updated.set_service_tier(service_tier.clone());
        }
        if updated == previous {
            return Ok(updated);
        }
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            serde_json::json!({ "agent": &updated }),
        )?;
        Ok(self.patch_committed_agent(agent_id, updated, |live| {
            if live.provider() == expected_provider
                && live.provider_account_profile() == expected_account_profile
                && live.model() == expected_model
                && live.effort() == expected_effort
            {
                live.set_model(model);
                live.set_effort(effort);
                if service_tier.is_some() {
                    live.set_service_tier(service_tier);
                }
            }
        }))
    }

    /// MP-08 / MP-10 / MP-11: native identity confirmation does not change
    /// the selected provider, model, effort or account, including on workers.
    /// A process launched under another provider or account than the agent now selects (the
    /// selection changed while its turn ran) reports an identity that belongs to the old
    /// selection: it is not recorded. The check shares the durable profile write lock with
    /// the commit, so a profile change cannot land between them.
    pub fn set_agent_provider_resume_state_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        resume_state: ProviderResumeState,
        provider_run_id: &str,
        run_selection: (&str, &str),
    ) -> Result<AgentInstance, DaemonError> {
        let durable_guard = self.lock_durable_profile_write();
        self.set_agent_provider_resume_state_durably_locked(
            &durable_guard,
            durable_state_store,
            agent_id,
            resume_state,
            provider_run_id,
            run_selection,
        )
    }

    pub fn set_agent_provider_resume_state_durably_locked(
        &self,
        _durable_guard: &MutexGuard<'_, ()>,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        resume_state: ProviderResumeState,
        provider_run_id: &str,
        run_selection: (&str, &str),
    ) -> Result<AgentInstance, DaemonError> {
        let previous = self.get_agent(agent_id)?;
        if (previous.provider(), previous.provider_account_profile()) != run_selection {
            return Ok(previous);
        }
        let merged_resume =
            resume_state.with_preserved_remembered_sessions(previous.provider_resume_state());
        let mut updated = previous.clone();
        updated.set_provider_resume_state(merged_resume.clone());
        if updated == previous {
            return Ok(updated);
        }
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            serde_json::json!({ "agent": &updated, "provider_run_id": provider_run_id }),
        )?;
        Ok(self.patch_committed_agent(agent_id, updated, |live| {
            if (live.provider(), live.provider_account_profile()) == run_selection {
                live.set_provider_resume_state(merged_resume);
            }
        }))
    }

    /// Atomically updates only a single provider session identity inside `provider_resume_state`
    /// under `durable_profile_writes` while verifying `(provider, account_profile)` still matches.
    pub fn set_agent_provider_session_id_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        adapter_key: &str,
        provider_session_id: &str,
        expected_selection: (&str, &str),
        reason: Option<&str>,
    ) -> Result<AgentInstance, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let previous = self.get_agent(agent_id)?;
        if (previous.provider(), previous.provider_account_profile()) != expected_selection {
            return Ok(previous);
        }
        let mut resume_state = previous.provider_resume_state().clone();
        if !resume_state.set_provider_session_id(adapter_key, provider_session_id.to_string()) {
            return Err(DaemonError::LocalTransport {
                operation: "persist provider restart session",
                message: format!("provider `{adapter_key}` has no resumable session identity"),
            });
        }
        let merged_resume =
            resume_state.with_preserved_remembered_sessions(previous.provider_resume_state());
        let mut updated = previous.clone();
        updated.set_provider_resume_state(merged_resume.clone());
        if updated == previous {
            return Ok(updated);
        }
        let mut payload = serde_json::json!({ "agent": &updated });
        if let Some(reason) = reason {
            payload["reason"] = serde_json::Value::String(reason.to_string());
        }
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            payload,
        )?;
        Ok(self.patch_committed_agent(agent_id, updated, |live| {
            if (live.provider(), live.provider_account_profile()) == expected_selection {
                live.set_provider_resume_state(merged_resume);
            }
        }))
    }

    pub fn clear_provider_resume_state_durably_if_matches(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        provider: &str,
        expected_provider_session_id: &str,
        provider_run_id: &str,
        reason: &str,
    ) -> Result<ProviderResumeClearOutcome, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let previous = self.get_agent(agent_id)?;
        let current_provider_session_id = previous
            .provider_resume_state()
            .provider_session_id(provider)
            .map(str::to_string);
        match current_provider_session_id.as_deref() {
            None => return Ok(ProviderResumeClearOutcome::AlreadyAbsent),
            Some(current) if current != expected_provider_session_id => {
                return Ok(ProviderResumeClearOutcome::Superseded {
                    current_provider_session_id: current.to_string(),
                });
            }
            Some(_) => {}
        }
        if previous
            .provider_resume_state()
            .required_native_session()
            .is_some()
        {
            return Ok(ProviderResumeClearOutcome::Required);
        }
        let replacement_resume_state = previous
            .provider_resume_state()
            .without_provider_session_id(provider);
        let mut updated = previous.clone();
        updated.set_provider_resume_state(replacement_resume_state.clone());
        durable_state_store.append_event(
            "agent.runtime_profile_updated",
            Some(updated.id().to_string()),
            serde_json::json!({
                "agent": &updated,
                "provider_run_id": provider_run_id,
                "reason": reason,
            }),
        )?;
        let mut outcome = ProviderResumeClearOutcome::Cleared;
        let _ = self.patch_committed_agent(agent_id, updated, |live| {
            match live.provider_resume_state().provider_session_id(provider) {
                None => outcome = ProviderResumeClearOutcome::AlreadyAbsent,
                Some(current) if current != expected_provider_session_id => {
                    outcome = ProviderResumeClearOutcome::Superseded {
                        current_provider_session_id: current.to_string(),
                    };
                }
                Some(_) => {
                    if live
                        .provider_resume_state()
                        .required_native_session()
                        .is_some()
                    {
                        outcome = ProviderResumeClearOutcome::Required;
                    } else {
                        live.set_provider_resume_state(replacement_resume_state);
                    }
                }
            }
        });
        Ok(outcome)
    }

    pub fn set_remote_extension_manifest_sync(
        &self,
        agent_id: &str,
        status: Option<RemoteExtensionManifestSyncStatus>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_remote_extension_manifest_sync(agent_id, status)
    }

    pub fn set_external_provider_import(
        &self,
        agent_id: &str,
        import: Option<ExternalProviderImportMetadata>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_external_provider_import(agent_id, import)
    }

    pub fn update_agent_config(
        &self,
        agent_id: &str,
        execution_mode_override: Option<Option<AgentExecutionMode>>,
        permission_level_override: Option<Option<AgentPermissionLevel>>,
        workspace_id: Option<Option<String>>,
        worktree_id: Option<Option<String>>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().update_agent_config(
            agent_id,
            execution_mode_override,
            permission_level_override,
            workspace_id,
            worktree_id,
        )
    }

    pub fn set_max_context_tokens(
        &self,
        agent_id: &str,
        max_context_tokens: Option<u64>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_max_context_tokens(agent_id, max_context_tokens)
    }

    pub fn update_agent_profile(
        &self,
        agent_id: &str,
        provider: Option<String>,
        model: Option<String>,
        effort: Option<Option<String>>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .update_agent_profile(agent_id, provider, model, effort)
    }

    pub fn alias_agent(
        &self,
        agent_id: &str,
        alias: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().alias_agent(agent_id, alias)
    }

    pub fn set_parent_agent(
        &self,
        agent_id: &str,
        parent: Option<super::AgentRef>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_parent_agent(agent_id, parent)
    }

    pub fn add_agent_substitute(
        &self,
        agent_id: &str,
        profile: AgentSubstituteProfile,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().add_agent_substitute(agent_id, profile)
    }

    pub fn remove_agent_substitute(
        &self,
        agent_id: &str,
        index: usize,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().remove_agent_substitute(agent_id, index)
    }

    pub fn move_agent_substitute(
        &self,
        agent_id: &str,
        from_index: usize,
        to_index: usize,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .move_agent_substitute(agent_id, from_index, to_index)
    }

    pub fn clear_agent_substitutes(&self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        self.write().clear_agent_substitutes(agent_id)
    }

    pub fn set_agent_parent_limit_waived(
        &self,
        agent_id: &str,
        waived: bool,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().set_agent_parent_limit_waived(agent_id, waived)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn change_usage_limit_stop(
        &self,
        agent_id: &str,
        next: impl FnOnce(Option<&UsageLimitStop>) -> Option<Option<UsageLimitStop>>,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        self.write().change_usage_limit_stop(agent_id, next)
    }

    pub fn change_usage_limit_stop_durably(
        &self,
        durable_state_store: &DurableKernelStateStore,
        agent_id: &str,
        next: impl FnOnce(&AgentInstance) -> Option<Option<UsageLimitStop>>,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        let _durable_guard = self.lock_durable_profile_write();
        let previous = self.get_agent(agent_id)?;
        let Some(changed) = next(&previous) else {
            return Ok(None);
        };
        let mut updated = previous.clone();
        updated.set_usage_limit_stop(changed.clone());
        durable_state_store.append_event(
            "agent.updated",
            Some(agent_id.to_string()),
            serde_json::json!({ "agent": &updated }),
        )?;
        Ok(Some(self.patch_committed_agent(
            agent_id,
            updated,
            |live| {
                live.set_usage_limit_stop(changed);
            },
        )))
    }

    pub fn set_agent_substitution_timeout(
        &self,
        agent_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_agent_substitution_timeout(agent_id, timeout_ms)
    }

    pub fn set_worker_model_selection(
        &self,
        agent_id: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_worker_model_selection(agent_id, model, effort, service_tier)
    }

    pub fn bind_remote_execution(
        &self,
        agent_id: &str,
        remote_execution: RemoteAgentBinding,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .bind_remote_execution(agent_id, remote_execution)
    }

    pub fn set_remote_execution_active_worker_provider_run_id(
        &self,
        agent_id: &str,
        provider_run_id: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write()
            .set_remote_execution_active_worker_provider_run_id(agent_id, provider_run_id)
    }

    pub fn set_remote_worker_format(
        &self,
        agent_id: &str,
        leased_agent_id: &str,
        format: u32,
    ) -> Result<bool, DaemonError> {
        self.write()
            .set_remote_worker_format(agent_id, leased_agent_id, format)
    }

    pub fn apply_committed_agent_fields(
        &self,
        agent_id: &str,
        fields: &crate::durable_prompt_state::CommittedAgentFields,
    ) -> Result<(), DaemonError> {
        self.write().apply_committed_agent_fields(agent_id, fields)
    }

    pub fn clear_remote_execution(&self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        self.write().clear_remote_execution(agent_id)
    }

    pub fn get_agent(&self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        self.read().get_agent(agent_id)
    }

    pub fn activate_agent_meta_mode(
        &self,
        agent_id: &str,
        task_id: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().activate_agent_meta_mode(agent_id, task_id)
    }

    pub fn deactivate_agent_meta_mode(&self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        self.write().deactivate_agent_meta_mode(agent_id)
    }

    pub fn is_ancestor(&self, ancestor_id: &str, agent: &AgentInstance) -> bool {
        self.read().is_ancestor(ancestor_id, agent)
    }

    pub fn effective_execution_config(
        &self,
        session: &RuntimeSession,
        agent: &AgentInstance,
        rooms: &crate::session::SessionStateStore,
    ) -> crate::session::EffectiveAgentExecutionConfig {
        crate::session::effective_agent_execution_config_with_parents(
            session,
            agent,
            |id| self.get_agent(id).ok(),
            |room| rooms.get_session(room).ok(),
        )
    }

    pub fn get_agent_by_ref(&self, agent_ref: &str) -> Result<AgentInstance, DaemonError> {
        self.read().get_agent_by_ref(agent_ref)
    }

    pub fn get_session_agents(&self, session_id: &str) -> Vec<AgentInstance> {
        self.read().get_session_agents(session_id)
    }

    /// The sub-agents, in any Room, of the agents of `session_id`.
    pub fn get_session_sub_agents(&self, session_id: &str) -> Vec<AgentInstance> {
        self.read().get_session_sub_agents(session_id)
    }

    pub fn list_agents(&self) -> Vec<AgentInstance> {
        self.read().list_agents()
    }

    pub fn get_focused_agent(&self, session_id: &str) -> Option<AgentInstance> {
        self.read().get_focused_agent(session_id)
    }

    pub fn grant_mcp(&self, agent_ref: &str, name: String) -> Result<AgentInstance, DaemonError> {
        self.write().grant_mcp(agent_ref, name)
    }

    pub fn grant_extension(
        &self,
        agent_ref: &str,
        grant: ExtensionGrant,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().grant_extension(agent_ref, grant)
    }

    pub fn revoke_mcp(&self, agent_ref: &str, name: &str) -> Result<AgentInstance, DaemonError> {
        self.write().revoke_mcp(agent_ref, name)
    }

    pub fn revoke_extension(
        &self,
        agent_ref: &str,
        kind: ExtensionKind,
        name: &str,
    ) -> Result<AgentInstance, DaemonError> {
        self.write().revoke_extension(agent_ref, kind, name)
    }

    pub fn remove_session_agents(&self, session_id: &str) -> Vec<AgentInstance> {
        self.write().remove_session_agents(session_id)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod agent_write_hook {
    //! A test runs one step between an owner update's change of the agent and its durable write.
    use std::sync::Mutex;

    type Hook = (String, Box<dyn FnOnce() + Send>);
    static HOOKS: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

    pub fn before_next_write(agent_id: &str, step: impl FnOnce() + Send + 'static) {
        HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((agent_id.to_string(), Box::new(step)));
    }

    pub fn run(agent_id: &str) {
        let step = {
            let mut hooks = HOOKS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hooks
                .iter()
                .position(|(hooked, _)| hooked == agent_id)
                .map(|index| hooks.remove(index).1)
        };
        if let Some(step) = step {
            step();
        }
    }
}
