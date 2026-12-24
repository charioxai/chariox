use std::path::PathBuf;

use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::provider::{LaunchProviderRequest, ProviderRunState};

impl DaemonApp {
    pub(crate) fn reusable_leased_claude_run_for_agent(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        if crate::provider::canonical_provider_family(agent.provider()) != Some("claude")
            || !self.leased_agents.values().any(|lease| {
                lease.backing_session_id == session_id && lease.backing_agent_id == agent.id()
            })
        {
            return Ok(None);
        }
        let Some(run) = self.providers.get_run_for_agent(session_id, agent.id()) else {
            return Ok(None);
        };
        if !self
            .provider_run_projection
            .is_leased_provider_run(run.id())
            || run.owner_user_id() != agent.owner_user_id()
            || crate::provider::canonical_provider_family(run.provider()) != Some("claude")
            || !matches!(
                run.state(),
                ProviderRunState::Starting | ProviderRunState::Running
            )
            || run.settings_stale()
        {
            return Ok(None);
        }
        let owner = self.provider_account_authority_owner_for_agent(agent)?;
        let run_owner = crate::account_profile::provider_account_authority_for_run(
            &self.config,
            &self.provider_account_profiles,
            &run,
        )?;
        if owner != run_owner {
            return Ok(None);
        }
        let selected = self.provider_account_profiles.get(
            &owner,
            agent.provider(),
            agent.provider_account_profile(),
        )?;
        let launched = self.provider_account_profiles.get(
            &run_owner,
            run.provider(),
            run.account_profile(),
        )?;
        Ok((selected.profile_id == launched.profile_id).then_some(run))
    }

    #[cfg(test)]
    pub(crate) fn ensure_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<String, DaemonError> {
        let run = self.start_prompt_provider_run_for_agent(session_id, agent_id)?;
        self.initialize_prompt_provider_run(run)
    }

    /// The run a turn goes to, without its provider handshake: a caller that must not hold the
    /// app through a slow handshake runs [`PromptProviderRun::handshake`] without it, then
    /// [`Self::finish_prompt_provider_run`].
    pub(crate) fn start_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptProviderRun, DaemonError> {
        self.with_admission_substitute(session_id, agent_id, None, |app| {
            app.launch_prompt_provider_run_for_agent(session_id, agent_id)
        })
    }

    pub(crate) fn initialize_prompt_provider_run(
        &mut self,
        run: PromptProviderRun,
    ) -> Result<String, DaemonError> {
        let run_id = run.provider_run_id().to_string();
        let start_cancel = self.providers.start_cancellation(&run_id);
        let binding = run.handshake(self.providers.spawn_gate(), start_cancel)();
        let result = self.finish_prompt_provider_run(run, binding);
        self.providers.clear_start_cancellation(&run_id);
        result
    }

    /// Applies the provider handshake of `run`: its new process goes live, or it ends with the
    /// handshake's error.
    pub(crate) fn finish_prompt_provider_run(
        &mut self,
        run: PromptProviderRun,
        binding: Result<Option<crate::provider::ProviderRuntimeBinding>, DaemonError>,
    ) -> Result<String, DaemonError> {
        let run = match run {
            PromptProviderRun::Ready(provider_run_id) => return Ok(provider_run_id),
            PromptProviderRun::Started(started) => {
                self.finish_detached_provider_launch(&started, binding)?
            }
            PromptProviderRun::StartedWorkflow(started) => {
                self.finish_workflow_provider_launch(&started, binding)?
            }
        };
        Ok(run.id().to_string())
    }

    /// The launch of a turn not yet active: the substitute an exhausted
    /// account needs is bound to `prompt_id`, the turn about to be submitted.
    pub(crate) fn ensure_prompt_provider_run_for_turn(
        &mut self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<String, DaemonError> {
        let run = self.start_prompt_provider_run_for_turn(session_id, agent_id, prompt_id)?;
        self.initialize_prompt_provider_run(run)
    }

    /// [`Self::ensure_prompt_provider_run_for_turn`] without the provider handshake.
    pub(crate) fn start_prompt_provider_run_for_turn(
        &mut self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<PromptProviderRun, DaemonError> {
        self.with_admission_substitute(session_id, agent_id, Some(prompt_id), |app| {
            app.launch_prompt_provider_run_for_agent(session_id, agent_id)
        })
    }

    fn run_eligible_for_mid_turn_settings_swap(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        let relaunchable = crate::runtime::state::can_relaunch_run_with_held_credential(
            &self.config,
            &self.provider_account_profiles,
            self.provider_run_projection
                .is_leased_provider_run(run.id()),
            agent,
        );
        crate::runtime::state::run_eligible_for_mid_turn_settings_swap(
            run,
            agent,
            self.providers
                .adapter_resumes_conversation_in_new_process(run.adapter_key()),
            relaunchable,
        )
    }

    /// While an active turn continuation is in progress (e.g. resuming a held settings swap),
    /// an `AtTurnEnd`-stale interim run must finish the current turn rather than being retired
    /// early or authenticating the deferred target profile mid-turn.
    fn reusable_at_turn_end_stale_continuation_run(
        &mut self,
        session_id: &str,
        agent_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<PromptProviderRun>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let active_continuation = self
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.status() == crate::session::PromptStatus::Running
                    && prompt.durable_recovery_operation_id().is_some()
            });
        if !active_continuation {
            return Ok(None);
        }
        let Some(run) = self
            .providers
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| crate::runtime::state::run_profile_is_stale_for_agent(run, agent))
        else {
            return Ok(None);
        };
        if self.run_eligible_for_mid_turn_settings_swap(&run, agent) {
            return Ok(None);
        }
        match run.state() {
            ProviderRunState::Running | ProviderRunState::Starting => {
                Ok(Some(PromptProviderRun::Ready(run.id().to_string())))
            }
            ProviderRunState::Parked => {
                let resumed = self.providers.resume_run_detached(run.id())?;
                self.update_provider_run_projection(resumed.clone());
                Ok(Some(PromptProviderRun::Ready(resumed.id().to_string())))
            }
            ProviderRunState::Ended => Ok(None),
        }
    }

    fn launch_prompt_provider_run_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptProviderRun, DaemonError> {
        self.retire_finished_turn_substitute_run(session_id, agent_id)?;
        let (agent, turn_substitute) = self.agent_launch_profile(self.agents.get_agent(agent_id)?);
        // A leased live process already holds the home's launch credential.
        // Worker-local login and Project changes must not replace that authority.
        if let Some(run) = self.reusable_leased_claude_run_for_agent(session_id, &agent)? {
            return Ok(PromptProviderRun::Ready(run.id().to_string()));
        }
        if let Some(run) =
            self.reusable_at_turn_end_stale_continuation_run(session_id, agent_id, &agent)?
        {
            return Ok(run);
        }
        let account_owner = self.provider_account_authority_owner_for_agent(&agent)?;
        if let Some(provider_family) = crate::provider::canonical_provider_family(agent.provider())
        {
            self.provider_account_profiles
                .require_account_for_model(
                    &account_owner,
                    provider_family,
                    agent.provider_account_profile(),
                    agent.model(),
                    "ensure prompt provider run for agent",
                )
                .map_err(|error| {
                    error.for_provider_profile_requester(
                        crate::error::provider_profile_refusal::launch_requester(
                            &agent,
                            agent.provider(),
                            Some(agent.provider_account_profile()),
                            turn_substitute.is_some(),
                        ),
                    )
                })?;
        }

        if agent.remote_execution().is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "ensure prompt provider run for agent",
                message: format!(
                    "agent `{agent_id}` is remote-backed and must launch its provider on the worker kernel"
                ),
            });
        }
        let provider = crate::provider::provider_id_for_launch(agent.provider());
        let adapter_key = crate::provider::adapter_key_for_provider(provider);
        let session = self.sessions.get_session(session_id)?;
        let effective_config =
            self.agents()
                .effective_execution_config(&session, &agent, &self.sessions);
        let mut request = LaunchProviderRequest::new(
            session_id,
            adapter_key,
            provider,
            agent.provider_account_profile(),
            agent.model().unwrap_or("default"),
        )
        .with_agent_id(agent.id().to_string())
        .with_variant(agent.effort().map(str::to_string))
        .with_service_tier(agent.service_tier().map(str::to_string))
        .with_execution_mode(effective_config.mode)
        .with_permission_level(effective_config.permission_level);
        request = request.with_workspace_live_sync_mode(
            crate::provider::provider_workspace_live_sync_mode_for_session(
                provider,
                &self.config,
                Some(&session),
            ),
        );
        if let Some(worktree_id) = agent.worktree_id() {
            request = request.with_working_directory(PathBuf::from(worktree_id));
        }
        request = request.with_turn_substitute(turn_substitute);
        // MP-08 / MP-10 / MP-11: Re-resolve before reusing a process, including ordinary turns.
        let directory = agent.worktree_id().unwrap_or_else(|| session.worktree_id());
        request = request.with_working_directory(PathBuf::from(directory));
        request = crate::project_environment::attach_project_provider_environment(
            &self.config,
            &self.sessions,
            &session,
            Some(&agent),
            request,
        )?;
        // Its agent's settings changed while it ran and it is between turns now: the turn that
        // starts runs on the new settings, in a new process.
        if let Some(stale_run) = self
            .providers
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| crate::runtime::state::run_profile_is_stale_for_agent(run, &agent))
        {
            // A background command is a child of this process, and the provider's notification
            // turn for it comes from the same process: ending it would end both. The turn that
            // starts runs on the old settings, and the change applies once the command ended.
            let background_command_runs = crate::app::background_calls(
                self.operational_history_store()
                    .load_provider_tool_entries_for_run(session_id, stale_run.id())?,
            ) == crate::app::BackgroundCalls::Running;
            if !self.provider_run_has_active_prompt(session_id, &stale_run)?
                && !background_command_runs
            {
                self.end_agent_provider_run(session_id, agent_id)?;
            }
        }
        if let Some(mut agent_run) = self.providers.get_run_for_agent(session_id, agent_id) {
            let same_environment = agent_run.project_environment_revision()
                == request.project_environment_revision.as_deref();
            // A limit that changed while the agent's last turn ran applies from this turn on; a
            // provider-native TUI keeps the settings it was started with.
            let mut at_limit = !agent_run.client_interface().is_chariox()
                || (agent_run.execution_mode(), agent_run.permission_level())
                    == (effective_config.mode, effective_config.permission_level);
            if same_environment && !at_limit && agent_run.state() != ProviderRunState::Ended {
                if self
                    .providers
                    .adapter_supports_turn_scoped_execution_config(agent_run.adapter_key())
                {
                    agent_run = self.providers.update_run_execution_config(
                        agent_run.id(),
                        effective_config.mode,
                        effective_config.permission_level,
                    )?;
                    self.update_provider_run_projection(agent_run.clone());
                    at_limit = true;
                } else if self.provider_run_has_active_prompt(session_id, &agent_run)? {
                    // The process keeps its settings until the turn it runs ends.
                    return Ok(PromptProviderRun::Ready(agent_run.id().to_string()));
                }
            }
            if same_environment && at_limit {
                match agent_run.state() {
                    ProviderRunState::Running | ProviderRunState::Starting => {
                        return Ok(PromptProviderRun::Ready(agent_run.id().to_string()));
                    }
                    ProviderRunState::Parked => {
                        let resumed = self.providers.resume_run_detached(agent_run.id())?;
                        self.update_provider_run_projection(resumed.clone());
                        return Ok(PromptProviderRun::Ready(resumed.id().to_string()));
                    }
                    ProviderRunState::Ended => {}
                }
            }
            if agent_run.client_interface() == crate::provider::ProviderClientInterface::NativeTui {
                return Err(DaemonError::LocalTransport {
                    operation: "refresh native TUI Project environment",
                    message: "restart the native provider TUI to load changed Project inputs"
                        .into(),
                });
            }
            if self.provider_run_has_active_prompt(session_id, &agent_run)? {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id: agent_run.id().into(),
                    state: agent_run.state(),
                    operation: "refresh active Project provider environment",
                });
            }
            // Codex holds a native thread writer for the life of its app-server.
            // Settle the idle process before resuming that same native conversation.
            self.end_agent_provider_run(session_id, agent_id)?;
        }

        // A replacement's handshake also runs without the app, like any new process's.
        self.start_detached_provider_launch(request, false)
            .map(PromptProviderRun::Started)
    }
}

/// The provider run a turn goes to.
pub(crate) enum PromptProviderRun {
    /// A run that takes the turn now.
    Ready(String),
    /// A new process whose provider handshake has yet to run.
    Started(crate::app::StartedProviderLaunch),
    /// A new workflow-capable process whose provider handshake has yet to run.
    StartedWorkflow(crate::app::StartedProviderLaunch),
}

impl PromptProviderRun {
    /// The new process's provider handshake, which needs no app; a ready run has none.
    pub(crate) fn handshake(
        &self,
        spawn_gate: crate::provider::ProviderSpawnGate,
        start_cancel: crate::provider::ProviderStartCancellation,
    ) -> impl FnOnce() -> Result<Option<crate::provider::ProviderRuntimeBinding>, DaemonError>
           + Send
           + 'static {
        let started = match self {
            Self::Ready(_) => None,
            Self::Started(started) | Self::StartedWorkflow(started) => {
                Some((started.run.clone(), started.provider_credential_env.clone()))
            }
        };
        move || {
            let Some((run, credentials)) = started else {
                return Ok(None);
            };
            spawn_gate.refuse_if_closed()?;
            crate::provider::ProviderProcessService::initialize_runtime_binding_with_credentials_and_cancel(
                &run,
                &credentials,
                &spawn_gate,
                Some(&start_cancel),
            )
        }
    }

    /// The run the turn goes to; a started one takes turns once its handshake is applied.
    pub(crate) fn provider_run_id(&self) -> &str {
        match self {
            Self::Ready(provider_run_id) => provider_run_id,
            Self::Started(started) | Self::StartedWorkflow(started) => started.run.id(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::CreateAgentRequest;
    use crate::app::KernelSessionService;
    use crate::config::{DaemonConfig, WorkspaceLiveSyncMode};
    use crate::provider::ProviderWriteAccessMode;
    use crate::session::CreateSessionRequest;

    #[test]
    fn ordinary_turn_reuses_unchanged_environment_and_relaunches_changed_variables() {
        use crate::project_environment::*;
        let workspace = crate::test_support::TestWorktree::new("project-prompt-refresh");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(workspace.session_request())
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
            .unwrap();
        let store = ProjectEnvironmentStore::new(&app.config.private_runtime_state_root());
        let record = |variables: &str| ProjectEnvironmentRecord {
            schema: PROJECT_ENVIRONMENT_SCHEMA,
            variables: variables.into(),
            ..Default::default()
        };
        store
            .save(session.project_id(), 0, record("APP_LABEL=first"))
            .unwrap();
        let first = app
            .ensure_prompt_provider_run_for_agent(session.id(), agent.id())
            .unwrap();
        let unchanged = app
            .ensure_prompt_provider_run_for_agent(session.id(), agent.id())
            .unwrap();
        assert_eq!(first, unchanged);
        store
            .save(session.project_id(), 1, record("APP_LABEL=second"))
            .unwrap();
        // The idle process is replaced; the new one waits out its predecessor's retirement.
        // Review P2 on #1854: the replacement's handshake runs without the app, like any new
        // process's, so a caller that lets the app go meanwhile holds back no other agent.
        let started = crate::test_support::retry_while_retiring(&mut app, |app| {
            app.start_prompt_provider_run_for_agent(session.id(), agent.id())
        })
        .unwrap();
        assert!(
            matches!(started, PromptProviderRun::Started(_)),
            "the replacement process is started with its handshake still to come"
        );
        let changed = app.initialize_prompt_provider_run(started).unwrap();
        assert_ne!(first, changed);
        assert_eq!(
            app.providers.get_run(&first).unwrap().state(),
            ProviderRunState::Ended
        );
        assert_ne!(
            app.providers
                .get_run(&first)
                .unwrap()
                .project_environment_revision(),
            app.providers
                .get_run(&changed)
                .unwrap()
                .project_environment_revision()
        );
    }

    #[test]
    fn prompt_launched_agents_inherit_session_workspace_live_sync_mode() {
        let workspace = std::env::temp_dir().join(format!(
            "chariox-prompt-provider-live-sync-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&workspace).expect("workspace fixture should exist");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.to_string_lossy(),
                workspace.to_string_lossy(),
            ))
            .expect("session should be created");
        app.sessions_mut()
            .set_workspace_live_sync_mode(session.id(), WorkspaceLiveSyncMode::Managed)
            .expect("session sync mode should update");
        let worker = KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
            .expect("worker should spawn");

        let error = app
            .ensure_prompt_provider_run_for_agent(session.id(), worker.id())
            .expect_err("managed mode should fail closed for an unsupported adapter");
        assert!(matches!(
            error,
            DaemonError::ProviderWorkspaceLiveSyncUnsupported { .. }
        ));

        app.sessions_mut()
            .set_workspace_live_sync_mode(session.id(), WorkspaceLiveSyncMode::Tracked)
            .expect("session sync mode should update");
        let run_id = app
            .ensure_prompt_provider_run_for_agent(session.id(), worker.id())
            .expect("tracked worker provider run should launch");
        let run = app.providers.get_run(&run_id).expect("run should exist");

        assert_eq!(
            run.write_access_mode(),
            ProviderWriteAccessMode::WorkspaceLiveSyncTracked
        );
        assert!(!run.requires_workspace_live_sync());
        assert!(run.tracks_workspace_live_sync());
        assert_eq!(
            app.sessions
                .get_session(session.id())
                .expect("session should remain available")
                .active_provider_run_id(),
            Some(run_id.as_str()),
            "prompt-launched provider must replace any stale session runtime pointer",
        );
        drop(app);
        let _ = std::fs::remove_dir_all(workspace);
    }
}
