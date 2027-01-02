//! Agent profile, alias, and substitute administration.
//!
//! Execution-mode and permission overrides live in `agent_config_owned_state`; capability grants
//! live in `capability_owned_state`.

use super::*;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static AFTER_PROFILE_VALIDATION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl owned::OwnedRemoteAgentProfileUpdate {
    pub fn validate_worker_acknowledgement(
        &self,
        home_agent_id: &str,
        leased_agent: &crate::execution_lease::LeasedAgent,
        // The worker's profile for the account: its own id when it already held the login.
        account_profile: &str,
    ) -> Result<(), DaemonError> {
        if leased_agent.id != self.leased_agent_id
            || leased_agent.lease_id != self.execution_lease_id
            || leased_agent.home_agent_id != home_agent_id
            || leased_agent.provider != self.provider
            || leased_agent.account_profile != account_profile
            || leased_agent.model != self.model
            || leased_agent.effort != self.effort
            || leased_agent.service_tier != self.service_tier
        {
            return Err(DaemonError::LocalTransport {
                operation: "update remote leased agent profile",
                message: "the worker acknowledgement does not match the requested agent, lease, or provider profile; the home profile was not changed".to_string(),
            });
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct AgentProfileSelections {
    pub provider: Option<String>,
    pub account_profile: Option<String>,
    pub model: Option<String>,
    pub effort: Option<Option<String>>,
    pub service_tier: Option<Option<String>>,
    pub continue_limit: Option<crate::agent::UsageLimitStop>,
}

impl AgentProfileSelections {
    /// The selections as the profile reads them: a blank provider or model names none, and a
    /// blank effort or service tier (or the tier `default`) clears it. Applied once where a request enters, so validation and the
    /// model resolution see the same values.
    pub fn trimmed(self) -> Self {
        let named =
            |value: String| Some(value.trim().to_string()).filter(|value| !value.is_empty());
        Self {
            provider: self.provider.and_then(named),
            model: self.model.and_then(named),
            effort: self.effort.map(|effort| effort.and_then(named)),
            service_tier: self
                .service_tier
                .map(|tier| tier.and_then(named).filter(|tier| tier != "default")),
            ..self
        }
    }
}

pub struct ValidatedAgentProfile {
    pub agent: crate::agent::AgentInstance,
    pub provider: String,
    pub account_profile: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
}

pub(super) enum IdleRunTermination {
    Busy,
    Skipped,
    Terminated(String),
}

impl KernelRuntimeOwnedState {
    /// Atomically checks under `prompt_state_owner` that the agent has neither an active prompt
    /// nor a cold-start handover (`is_starting_prompt_run` or `ProviderRunState::Starting`), and
    /// terminates the run in the same step when `allow` accepts it.
    pub(super) fn try_terminate_idle_run_for_profile_change(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        allow: impl FnOnce(&crate::provider::RuntimeProviderRun) -> Result<bool, DaemonError>,
    ) -> Result<IdleRunTermination, DaemonError> {
        let outcome = self
            .prompt_state_owner
            .with_active_prompt(session, agent_id, |active| {
                if active.is_some()
                    || self
                        .session_projection
                        .is_starting_prompt_run(session.id(), agent_id)
                {
                    return Ok(IdleRunTermination::Busy);
                }
                let Some(run) = self
                    .provider_store
                    .get_run_for_agent(session.id(), agent_id)
                else {
                    return Ok(IdleRunTermination::Skipped);
                };
                match run.state() {
                    crate::provider::ProviderRunState::Ended => {
                        self.provider_store.clear_runtime(run.id());
                        return Ok(IdleRunTermination::Skipped);
                    }
                    crate::provider::ProviderRunState::Starting
                    | crate::provider::ProviderRunState::Running
                    | crate::provider::ProviderRunState::Parked => {}
                }
                if !allow(&run)? {
                    return Ok(IdleRunTermination::Skipped);
                }
                let ended = self.terminate_run_for_profile_change(session.id(), run.id())?;
                let ended_id = ended.id().to_string();
                self.provider_run_projection.update(ended);
                Ok(IdleRunTermination::Terminated(ended_id))
            })?;
        if let IdleRunTermination::Terminated(ended_id) = &outcome {
            self.clear_active_provider_run_session_pointer(session.id(), ended_id)?;
        }
        Ok(outcome)
    }

    /// Covers belong to the old process. Report only public identifiers,
    /// without copying access files or keys.
    pub(super) fn terminate_run_for_profile_change(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        use crate::durable_state::agent_lifecycle::{occurrence, Operation};

        let jobs_before: Vec<_> = self
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .reach_covered_jobs
            .get(run_id)
            .into_iter()
            .flatten()
            .map(|job| job.name.clone())
            .collect();
        let mut ended = self
            .provider_store
            .terminate_run_provider_only(session_id, run_id)?
            .into_run();
        if let Ok(run) = self.provider_store.write().get_run_mut(run_id) {
            run.mark_ended_for_profile_change();
            ended.mark_ended_for_profile_change();
        }
        // Provider process cleanup runs off the request path. Revoke both job and
        // process covers synchronously once termination succeeds, even if PTY
        // removal stalls.
        let removed_jobs = self.retire_reach_covered_jobs(
            run_id,
            crate::runtime::kernel_access::Refusal::EndedHolderExited,
        );
        let jobs = if removed_jobs.is_empty() {
            jobs_before
        } else {
            removed_jobs.into_iter().map(|job| job.name).collect()
        };
        let processes = self
            .provider_process_tracking
            .write()
            .agent_covered
            .remove(run_id)
            .unwrap_or_default();
        let pids: Vec<_> = processes
            .iter()
            .filter(|p| !p.exited())
            .map(|p| p.pid)
            .collect();
        if let Some(agent_id) = ended
            .agent_instance_id()
            .filter(|_| !pids.is_empty() || !jobs.is_empty())
        {
            let event = occurrence(
                session_id,
                agent_id,
                "kernel-access",
                &format!("access-ended-{run_id}"),
                "access_ended",
                serde_json::json!({
                    "summary": "Your provider settings changed. These processes and jobs lost kernel access. Check which still need it before using chariox access cover again.",
                    "pids": pids,
                    "jobs": jobs,
                }),
            );
            // The run has already ended. A failed notice must not interrupt
            // removal of its process or leave a stale active-run pointer.
            if let Err(error) = self
                .durable_state_store
                .agent_lifecycle(Operation::Occur(event))
            {
                crate::logging::warn_with_fields(
                    "daemon.provider",
                    "could not save the notice that kernel access ended after a profile change",
                    serde_json::json!({"provider_run_id": run_id, "error": error.to_string()}),
                );
            }
        }
        Ok(ended)
    }

    /// MP-08 / MP-10 / MP-11: selections and resolved run identities compare in
    /// the same namespace before deciding whether a native session survives.
    pub fn agent_profile_source_account(&self, agent: &crate::agent::AgentInstance) -> String {
        if let Some(run) = self
            .provider_store
            .get_run_for_agent(agent.session_id(), agent.id())
            .or_else(|| {
                self.provider_store
                    .get_latest_run_for_agent(agent.session_id(), agent.id())
            })
        {
            let native_session = agent
                .provider_resume_state()
                .provider_session_id(run.adapter_key());
            let owns_native_session = native_session.is_some()
                && run
                    .provider_session_id()
                    .or_else(|| run.resume_state().provider_session_id(run.adapter_key()))
                    == native_session;
            if (crate::account_profile::provider_account_selection_for_run(&run)
                == agent.provider_account_profile()
                || owns_native_session)
                && crate::provider::canonical_provider_family(run.provider())
                    .unwrap_or(run.provider())
                    == crate::provider::canonical_provider_family(agent.provider())
                        .unwrap_or(agent.provider())
            {
                return run.account_profile().to_string();
            }
        }
        // An unbound selector may have been reassigned since the native session
        // ran. Compare it as stored: concrete ids retain their original behavior,
        // while aliases reset instead of guessing the current account owns it.
        agent.provider_account_profile().to_string()
    }

    /// The live run of an agent opened in OpenCode's own window. Its prompts carry the model, so
    /// it takes another one in place, from this window or from Chariox, and the window stays.
    pub fn opencode_run_of_own_window(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::provider::RuntimeProviderRun> {
        self.provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| run.adapter_key() == "opencode" && !run.client_interface().is_chariox())
    }

    pub fn validate_agent_profile_update(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        selections: AgentProfileSelections,
    ) -> Result<ValidatedAgentProfile, DaemonError> {
        let AgentProfileSelections {
            provider,
            account_profile,
            model,
            effort,
            service_tier,
            ..
        } = selections;
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        self.ensure_agent_owner(agent_id, caller_user_id, "update agent profile")?;
        let model_only = provider.is_none() && account_profile.is_none() && service_tier.is_none();
        if !model_only
            || self
                .opencode_run_of_own_window(session_id, agent_id)
                .is_none()
        {
            self.ensure_agent_config_not_provider_native_tui(
                session_id,
                agent_id,
                "update agent profile",
            )?;
        }
        let target_provider = provider.as_deref().unwrap_or(agent.provider()).to_string();
        // A kept max context must hold for the provider the agent moves to.
        if let Some(tokens) = agent.max_context_tokens() {
            crate::agent::ensure_max_context_supported(&target_provider, tokens)?;
        }
        let family_changed = crate::provider::canonical_provider_family(&target_provider)
            .unwrap_or(&target_provider)
            != crate::provider::canonical_provider_family(agent.provider())
                .unwrap_or(agent.provider());
        // Omitted selections belong to the current provider family. A provider-only
        // control selects the destination default rather than reusing a foreign ID.
        let target_model = model
            .as_deref()
            .or(if family_changed { None } else { agent.model() })
            .map(str::to_string);
        let requested_account_profile = account_profile.as_deref().unwrap_or(if family_changed {
            "default"
        } else {
            agent.provider_account_profile()
        });
        let target_account_profile =
            if crate::provider::canonical_provider_family(&target_provider).is_some() {
                let account_owner_user_id =
                    crate::account_profile::provider_account_authority_owner_user_id(
                        &self.config_projection.snapshot(),
                        agent.owner_user_id(),
                    );
                self.provider_account_profiles
                    .get(
                        &account_owner_user_id,
                        &target_provider,
                        requested_account_profile,
                    )?
                    .profile_id
            } else {
                requested_account_profile.to_string()
            };
        let target_effort = match effort.as_ref() {
            Some(value) => value.as_deref(),
            None if family_changed => None,
            None => agent.effort(),
        };
        let model_changed = target_model.as_deref() != agent.model();
        let target_service_tier = match service_tier.as_ref() {
            Some(value) => value.as_deref(),
            None if family_changed || model_changed => None,
            None => agent.service_tier(),
        };
        Ok(ValidatedAgentProfile {
            effort: target_effort.map(str::to_string),
            service_tier: target_service_tier.map(str::to_string),
            agent,
            provider: target_provider,
            account_profile: target_account_profile,
            model: target_model,
        })
    }

    pub fn update_agent_profile(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        selections: AgentProfileSelections,
        terminated_run_ids: &mut Vec<String>,
    ) -> Result<owned::OwnedAgentProfileUpdate, DaemonError> {
        let account_requested = selections.account_profile.is_some();
        let continue_limit = selections.continue_limit.clone();
        let validated =
            self.validate_agent_profile_update(session_id, agent_id, caller_user_id, selections)?;
        let agent = validated.agent;
        #[cfg(any(test, feature = "test-support"))]
        AFTER_PROFILE_VALIDATION.with(|gate| {
            if let Some(gate) = gate.borrow_mut().take() {
                gate();
            }
        });
        let target_provider = validated.provider;
        let target_account_profile = validated.account_profile;
        let target_model = validated.model;
        let target_effort = validated.effort.as_deref();
        let target_service_tier = validated.service_tier.as_deref();
        let source_account = self.agent_profile_source_account(&agent);
        let provider_model_or_account_changed = target_provider != agent.provider()
            || target_model.as_deref() != agent.model()
            || target_account_profile != source_account;
        let selection_changed =
            account_requested && target_account_profile != agent.provider_account_profile();
        let live_run_stale = self
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some_and(|run| {
                super::agent_settings_change::run_profile_is_stale_for_agent(&run, &agent)
            });
        if !provider_model_or_account_changed
            && target_effort == agent.effort()
            && target_service_tier == agent.service_tier()
            && !selection_changed
            && agent.pending_profile().is_none()
            && !live_run_stale
        {
            return Ok(owned::OwnedAgentProfileUpdate {
                agent,
                remote_update: None,
            });
        }
        let remote_update =
            agent
                .remote_execution()
                .map(|binding| owned::OwnedRemoteAgentProfileUpdate {
                    worker_kernel_id: binding.worker_kernel_id.clone(),
                    execution_lease_id: binding.execution_lease_id.clone(),
                    leased_agent_id: binding.leased_agent_id.clone(),
                    relay_url: binding.relay_url.clone(),
                    relay_token: binding.relay_token.clone(),
                    provider: target_provider.clone(),
                    account_profile: target_account_profile.clone(),
                    model: target_model.clone(),
                    effort: target_effort.map(str::to_string),
                    service_tier: target_service_tier.map(str::to_string),
                });
        // A running turn or cold-start handover keeps its process: the step-boundary swap or the
        // next dispatch replaces it, since the record now differs from the run.
        let changed = provider_model_or_account_changed
            || target_effort != agent.effort()
            || target_service_tier != agent.service_tier()
            || live_run_stale;
        let window_run = self.opencode_run_of_own_window(session_id, agent_id);
        if remote_update.is_none() && changed && window_run.is_none() {
            if let Some(candidate_run_id) = self
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
            {
                if !self.run_has_running_background_calls(session_id, &candidate_run_id)? {
                    let session = self.session_store.get_session(session_id)?;
                    if let IdleRunTermination::Terminated(ended_id) = self
                        .try_terminate_idle_run_for_profile_change(&session, agent_id, |run| {
                            Ok(run.id() == candidate_run_id)
                        })?
                    {
                        terminated_run_ids.push(ended_id);
                    }
                }
            }
        }
        let agent = if remote_update.is_some() {
            agent
        } else {
            // Acquire `provider_store` before `agent_store` (matching `app_bindings`) so
            // marking non-ended runs stale is atomic with the profile commit: a `Starting`
            // run (including `NativeTui`) finishing concurrently cannot revert the new
            // profile even before `settle_settings_change` runs.
            let mut providers = changed.then(|| self.provider_store.write());
            // MP-08 / MP-10 / MP-11: source retirement fences native writes.
            // Retain identities confirmed since validation, under the same
            // lock as the commit. Selection-only pins leave the run live,
            // so their read and write must also be atomic with confirmation.
            let mut agents = self.agent_store.write();
            let current = agents.get_agent(agent_id)?;
            if continue_limit.is_some() && current.usage_limit_stop() != continue_limit.as_ref() {
                return Err(DaemonError::LocalTransport {
                    operation: "usage limit",
                    message: "the stop changed while choosing another account; read it again"
                        .into(),
                });
            }
            let resume_state = current.provider_resume_state().after_profile_change(
                current.provider(),
                &source_account,
                current.model(),
                &target_provider,
                &target_account_profile,
                target_model.as_deref(),
            );
            let profile_changed =
                current.provider() != target_provider || source_account != target_account_profile;
            let updated = agents.set_agent_runtime_profile_with_account_profile(
                agent_id,
                &target_provider,
                target_model,
                target_effort.map(str::to_string),
                Some(target_account_profile),
                resume_state,
            )?;
            // Continue on another account takes this exact stopped turn with the new profile.
            let mut updated = if profile_changed && continue_limit.is_none() {
                agents
                    .change_usage_limit_stop(agent_id, |held| held.map(|_| None))?
                    .unwrap_or(updated)
            } else {
                updated
            };
            updated.set_service_tier(target_service_tier.map(str::to_string));
            // A committed profile answers a change that was waiting for the turn to end.
            updated.set_pending_profile(None);
            let restored = agents.restore_agent(updated);
            if let Some(providers) = providers.as_mut() {
                providers.mark_agent_runs_settings_stale(session_id, agent_id);
                // A run that ended meanwhile needs nothing: the next one starts from the agent.
                let taken = window_run.and_then(|run| {
                    let effort = restored.effort().map(str::to_string);
                    let clear = effort.is_none();
                    providers
                        .update_run_selection(
                            run.id(),
                            restored.model().map(str::to_string),
                            effort,
                            clear,
                        )
                        .ok()
                });
                if let Some(run) = taken {
                    self.provider_run_projection.update(run);
                }
            }
            restored
        };
        Ok(owned::OwnedAgentProfileUpdate {
            agent,
            remote_update,
        })
    }

    /// MP-08 / MP-10 / MP-11: an idle native run may confirm another identity
    /// after a selection-only commit. Persist the current agent while excluding
    /// native writes, rather than append an older profile result over them.
    pub fn persist_current_local_agent_profile(
        &self,
        agent_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agents = self.agent_store.read();
        let agent = agents.get_agent(agent_id)?;
        self.persist_agent_profile_record(&agent)?;
        Ok(agent)
    }

    pub fn fallback_broken_provider_account_agents(
        &self,
        bindings: &[(String, String, String)],
        provider: &str,
        profile_label: &str,
        matches_profile: impl Fn(&str) -> bool,
    ) -> Result<(), DaemonError> {
        let provider_family = crate::provider::canonical_provider_family(provider);
        let provider_display = crate::provider::provider_descriptor(provider)
            .map(|descriptor| descriptor.display_name)
            .unwrap_or(provider);
        for (session_id, agent_id, agent_label) in bindings {
            let (updated, fallback) = {
                let mut agents = self.agent_store.write();
                let Ok(mut agent) = agents.get_agent(agent_id) else {
                    continue;
                };
                let fallback =
                    agent.fallback_account_profile_to_default(provider_family, &matches_profile);
                if fallback == crate::agent::AccountFallback::default() {
                    continue;
                }
                (agents.restore_agent(agent), fallback)
            };
            let change = if fallback.current {
                format!("{agent_label} now uses the default {provider_display} account.")
            } else if fallback.planned {
                format!("The change planned for {agent_label} no longer uses it.")
            } else {
                format!(
                    "A substitute of {agent_label} now uses the default {provider_display} account."
                )
            };
            self.persist_agent_profile_record(&updated)?;
            let _ = self.session_snapshot(session_id);
            self.record_error_notice_for_agent(
                session_id,
                None,
                Some(agent_id),
                self.attachment_store
                    .list_session_attachment_ids(session_id),
                format!("Account \"{profile_label}\" could not sign in and was removed. {change}"),
            );
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_remote_agent_profile_update(
        &self,
        session_id: &str,
        agent_id: &str,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        let active_turn = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some();
        if crate::provider::canonical_provider_family(&provider).is_some() {
            let account_owner_user_id =
                crate::account_profile::provider_account_authority_owner_user_id(
                    &self.config_projection.snapshot(),
                    agent.owner_user_id(),
                );
            let confirmed = self.provider_account_profiles.get(
                &account_owner_user_id,
                &provider,
                &account_profile,
            )?;
            if confirmed.profile_id != account_profile {
                return Err(DaemonError::LocalTransport {
                    operation: "commit remote agent profile",
                    message: "selected account identity changed while the worker confirmed the profile; select the account again".into(),
                });
            }
        }
        // The worker has acknowledged the replacement profile. Completed turns
        // can still have a running home projection; retire it so projection
        // fallback and lagging snapshots cannot advertise the old profile.
        // A running turn keeps its projection: the worker's step-boundary swap hands it to the
        // successor run.
        if let Some(binding) = agent.remote_execution().filter(|_| !active_turn) {
            self.provider_run_projection.retire_leased_agent_runs(
                session_id,
                agent_id,
                &binding.leased_agent_id,
            );
            if let Some(run_id) = session.active_provider_run_id() {
                if crate::provider::worker_provider_run_id_from_projected_leased_id(
                    &binding.leased_agent_id,
                    run_id,
                )
                .is_some()
                {
                    self.clear_active_provider_run_session_pointer(session_id, run_id)?;
                }
            }
        }
        let source_account = self.agent_profile_source_account(&agent);
        if let Some(binding) = agent.remote_execution().filter(|_| {
            agent.provider() != provider
                || source_account != account_profile
                || agent.model() != model.as_deref()
        }) {
            self.operational_history_store
                .rearm_recreated_remote_lease_context(session_id, agent_id, binding)?;
        }
        let resume_state = agent.provider_resume_state().after_profile_change(
            agent.provider(),
            &source_account,
            agent.model(),
            &provider,
            &account_profile,
            model.as_deref(),
        );
        {
            let mut agents = self.agent_store.write();
            let mut updated = agents.set_agent_runtime_profile_with_account_profile(
                agent_id,
                &provider,
                model,
                effort,
                Some(account_profile),
                resume_state,
            )?;
            updated.set_service_tier(service_tier);
            agents.restore_agent(updated);
        }
        if !active_turn {
            self.agent_store
                .set_remote_execution_active_worker_provider_run_id(agent_id, None)?;
        }
        let agent = self.agent_store.get_agent(agent_id)?;
        let _ = self.session_snapshot(session_id)?;
        Ok(agent)
    }

    pub fn alias_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        alias: Option<String>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        self.ensure_agent_owner(agent_id, caller_user_id, "alias agent")?;
        self.agent_store.alias_agent(agent_id, alias)
    }

    pub fn update_agent_substitutes(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
        action: crate::local::AgentSubstituteAction,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        self.ensure_agent_owner(agent_id, caller_user_id, "update agent substitutes")?;
        match action {
            crate::local::AgentSubstituteAction::Add {
                provider,
                model,
                variant,
                account_profile,
                kernel_id,
                worktree_id,
            } => {
                let provider = provider.trim().to_string();
                let kernel_id = kernel_id.and_then(|value| {
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                let worktree_id = worktree_id.and_then(|value| {
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                if let Some(kernel_id) = kernel_id.as_deref() {
                    let local_kernel_id = self.config_projection.snapshot().daemon_id;
                    if kernel_id != local_kernel_id {
                        return Err(DaemonError::LocalTransport {
                            operation: "add agent substitute",
                            message: format!(
                                "remote substitute kernel `{kernel_id}` is not supported yet"
                            ),
                        });
                    }
                }
                // Authority seam: a substitute must bind a real stable account
                // profile from the kernel account inventory. An omitted alias
                // resolves the provider's current default to its stable
                // profile_id now, so the substitute never follows a later
                // default change and can never launch via the literal default
                // sentinel. Unregistered providers (no inventory family) keep
                // historical pass-through semantics.
                let requested_account = account_profile
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                let account_profile = if crate::provider::canonical_provider_family(&provider)
                    .is_some()
                {
                    let requested = requested_account.unwrap_or("default");
                    let account_owner_user_id =
                        crate::account_profile::provider_account_authority_owner_user_id(
                            &self.config_projection.snapshot(),
                            agent.owner_user_id(),
                        );
                    match self.provider_account_profiles.get(
                        &account_owner_user_id,
                        &provider,
                        requested,
                    ) {
                        Ok(profile) => Some(profile.profile_id),
                        Err(_error) if requested_account.is_none() => {
                            return Err(DaemonError::LocalTransport {
                                operation: "add agent substitute",
                                message: format!(
                                    "no usable account profile is registered for `{provider}`; \
                                     register one first or bind an explicit account alias"
                                ),
                            });
                        }
                        Err(_) => {
                            // Never echo stable internal profile IDs (or the
                            // literal default sentinel) back to users. If the
                            // selection matches an account registered under a
                            // different provider, surface its public label as
                            // a hint instead.
                            let cross_provider_hint = self
                                .provider_account_profiles
                                .list(&account_owner_user_id, None)
                                .ok()
                                .and_then(|profiles| {
                                    profiles
                                        .iter()
                                        .find(|profile| profile.profile_id == requested)
                                        .map(|profile| {
                                            format!(
                                                " The account alias “{}” is registered for {}.",
                                                profile.label, profile.provider
                                            )
                                        })
                                })
                                .unwrap_or_default();
                            return Err(DaemonError::LocalTransport {
                                operation: "add agent substitute",
                                message: format!(
                                    "no {provider} account matches that selection{cross_provider_hint}; \
                                     choose an available account alias"
                                ),
                            });
                        }
                    }
                } else {
                    requested_account.map(str::to_string)
                };
                self.agent_store.add_agent_substitute(
                    agent_id,
                    crate::agent::AgentSubstituteProfile::new(provider, model, variant)
                        .with_account_profile(account_profile)
                        .with_kernel_id(kernel_id)
                        .with_worktree_id(worktree_id),
                )
            }
            crate::local::AgentSubstituteAction::Remove { index } => {
                self.agent_store.remove_agent_substitute(agent_id, index)
            }
            crate::local::AgentSubstituteAction::Move {
                from_index,
                to_index,
            } => self
                .agent_store
                .move_agent_substitute(agent_id, from_index, to_index),
            crate::local::AgentSubstituteAction::Clear {} => {
                self.agent_store.clear_agent_substitutes(agent_id)
            }
            crate::local::AgentSubstituteAction::SetTimeout { timeout_ms } => self
                .agent_store
                .set_agent_substitution_timeout(agent_id, timeout_ms),
        }
    }
}
