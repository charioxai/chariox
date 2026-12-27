use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderRuntimeBinding, RuntimeProviderRun,
};

use super::provider_activation::ProviderRunActivationState;
pub use super::provider_activation::StartedProviderLaunch;
use super::provider_launch_policy::failed_provider_resume_state_replacement;
use super::provider_liveness::clear_active_provider_run_session_pointer;
pub use super::provider_liveness::ProviderRunLivenessRuntime;
use super::provider_processes::ProviderLaunchProcessRuntime;
pub use super::provider_processes::ProviderProcessTracker;

impl DaemonApp {
    pub fn end_agent_provider_run(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(run) = self.providers().get_run_for_agent(session_id, agent_id) else {
            return Ok(());
        };
        if run.state() == crate::provider::ProviderRunState::Ended {
            return Ok(());
        }
        #[cfg(any(test, feature = "test-support"))]
        if crate::provider::take_provider_lifecycle_failure_for_test(
            run.id(),
            crate::provider::ProviderLifecycleFailureStage::End,
        ) {
            return Err(DaemonError::LocalTransport {
                operation: "end agent provider run",
                message: "injected provider teardown failure".into(),
            });
        }
        let ended = self
            .providers()
            .terminate_run_provider_only(session_id, run.id())?
            .into_run();
        clear_active_provider_run_session_pointer(self, session_id, ended.id())?;
        let _ = ProviderProcessTracker::new(self).remove_run(ended.id());
        self.update_provider_run_projection(ended);
        Ok(())
    }

    pub fn start_provider_launch(
        &mut self,
        request: LaunchProviderRequest,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        self.start_provider_launch_with_options(request, false, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn start_workflow_provider_launch(
        &mut self,
        request: LaunchProviderRequest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.start_workflow_provider_launch_for_node(request, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn start_workflow_provider_launch_for_node(
        &mut self,
        request: LaunchProviderRequest,
        workflow_node_run_id: Option<&str>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let started =
            self.begin_workflow_provider_launch_for_node(request, workflow_node_run_id)?;
        let binding = self.providers.initialize_runtime_binding_with_credentials(
            &started.run,
            &started.provider_credential_env,
        );
        self.finish_workflow_provider_launch(&started, binding)
    }

    /// Starts a workflow-capable run and its process; the provider handshake is still to come.
    /// A caller that must not hold the app through a slow handshake runs it, then
    /// [`Self::finish_workflow_provider_launch`].
    pub fn begin_workflow_provider_launch_for_node(
        &mut self,
        request: LaunchProviderRequest,
        workflow_node_run_id: Option<&str>,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        let started = self.start_provider_launch_with_options(request, false, true)?;
        if let Some(workflow_node_run_id) = workflow_node_run_id {
            self.providers
                .mark_workflow_fresh_context(started.run.id(), workflow_node_run_id)?;
        }
        Ok(started)
    }

    pub fn finish_workflow_provider_launch(
        &mut self,
        started: &StartedProviderLaunch,
        binding: Result<Option<ProviderRuntimeBinding>, DaemonError>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        // A handshake run without the app can end after its run did (its agent was stopped):
        // that end stands, and the handshake's result is dropped.
        let current = self.providers.get_run(started.run.id())?;
        if current.state() != crate::provider::ProviderRunState::Starting {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: current.id().to_string(),
                state: current.state(),
                operation: "finish launch",
            });
        }
        if let Err(error) =
            binding.and_then(|binding| self.finish_provider_launch(started, binding))
        {
            self.fail_provider_launch(started, &error);
            return Err(error);
        }
        self.providers.get_run(started.run.id())
    }

    fn start_provider_launch_with_lease(
        &mut self,
        request: LaunchProviderRequest,
        leased: bool,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        self.start_provider_launch_with_options(request, leased, false)
    }

    fn start_provider_launch_with_options(
        &mut self,
        mut request: LaunchProviderRequest,
        leased: bool,
        workflow_tools_enabled: bool,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        request = self.prepare_app_provider_launch_request(request, "launch provider run")?;
        crate::logging::info_with_fields(
            "daemon.app",
            "launching provider run",
            serde_json::json!({
                "adapter_key": request.adapter_key.clone(),
                "agent_id": request.agent_id.clone(),
                "provider": request.provider.clone(),
                "session_id": request.session_id.clone(),
            }),
        );
        let request_session_id = request.session_id.clone();
        let recipients = self
            .attachments
            .list_session_attachment_ids(&request_session_id);
        let mut started =
            ProviderRunActivationState::start_provider_run_for_session(self, request)?;
        let mut run = if workflow_tools_enabled {
            self.providers.enable_workflow_tools(started.run.id())?
        } else {
            started.run.clone()
        };
        // Publish lease identity before spawning the provider process. The provider's
        // first MCP tools/list can happen during PTY startup, before launch_provider
        // returns to the caller.
        if leased {
            self.mark_leased_provider_run(run.id());
            #[cfg(any(test, feature = "test-support"))]
            self.provider_run_projection_store()
                .notify_leased_provider_run_pre_spawn(run.id());
        }
        if let Some(previous_active_run_id) = started.previous_active_run_id.as_deref() {
            if let Ok(previous_run) = self.providers.get_run(previous_active_run_id) {
                self.update_provider_run_projection(previous_run);
            }
        }
        crate::logging::info_with_fields(
            "daemon.app",
            "prepared provider run endpoint metadata",
            serde_json::json!({
                "provider_run_id": run.id(),
                "endpoint_mode": run.endpoint_mode().to_string(),
                "session_id": run.session_id(),
                "provider": run.provider(),
            }),
        );
        if run.endpoint_mode() == AgentEndpointMode::Managed {
            run = self.detach_from_retiring_pty_target(run)?;
            started.run = run.clone();
            if let Err(error) = ProviderLaunchProcessRuntime::new(self)
                .spawn_for_launch_with_credentials(&run, &started.provider_credential_env)
            {
                crate::logging::error_with_fields(
                    "daemon.app",
                    "PTY spawn failed for provider run",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "session_id": run.session_id(),
                        "error": error.to_string(),
                    }),
                );
                if let Ok(outcome) = self
                    .providers
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    self.update_provider_run_projection(outcome.into_run());
                }
                match ProviderRunActivationState::restore_provider_launch_predecessor(
                    self,
                    &run,
                    started.previous_active_run_id.as_deref(),
                ) {
                    Ok(Some(resumed_run)) => {
                        self.record_notice(
                            run.session_id(),
                            Some(resumed_run.id()),
                            recipients,
                            format!(
                                "Provider switch failed for session `{}`. Chariox resumed the previous provider run `{}` automatically.",
                                run.session_id(),
                                resumed_run.id()
                            ),
                        );
                    }
                    Ok(None) => {}
                    Err(resume_error) => {
                        self.record_notice(
                            run.session_id(),
                            None,
                            recipients,
                            format!(
                                "Provider switch failed for session `{}` and Chariox could not resume the previous provider run: {}",
                                run.session_id(),
                                resume_error
                            ),
                        );
                    }
                }
                return Err(error);
            }
        }
        self.update_provider_run_projection(run.clone());
        Ok(started)
    }

    pub fn finish_provider_launch(
        &mut self,
        started: &StartedProviderLaunch,
        binding: Option<ProviderRuntimeBinding>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        if let Some(binding) = binding {
            self.providers
                .apply_runtime_binding(started.run.id(), binding)?;
        }
        ProviderProcessTracker::bind_endpoint_identity(
            &self.provider_process_tracking,
            &started.run,
        );
        self.finish_provider_launch_success(&started.run, started.focus_generation)
    }

    pub fn fail_provider_launch(&mut self, started: &StartedProviderLaunch, error: &DaemonError) {
        let pty_tail = self.pty.early_exit_diagnostic(started.run.id());
        let diagnostic = crate::provider::provider_launch_failure_diagnostic(
            started.run.id(),
            error,
            pty_tail.as_deref(),
        );
        crate::logging::error_with_fields(
            "daemon.app",
            "provider runtime initialization failed",
            serde_json::json!({
                "provider_run_id": started.run.id(),
                "session_id": started.run.session_id(),
                "error": error.to_string(),
                "managed_pty_early_exit_output": pty_tail,
            }),
        );
        let recipients = self
            .attachments
            .list_session_attachment_ids(started.run.session_id());
        self.record_error_notice(
            started.run.session_id(),
            Some(started.run.id()),
            recipients,
            diagnostic.clone(),
        );
        if let Ok(run) = self
            .providers
            .record_terminal_diagnostic(started.run.id(), diagnostic.clone())
        {
            self.update_provider_run_projection(run);
        }
        match self.clear_failed_provider_resume_state(started, error) {
            Ok(true) => {
                self.provider_launch_failure_retries.clear(started.run.id());
            }
            Ok(false) => {
                crate::logging::warn_with_fields(
                    "daemon.app",
                    "provider launch failure was superseded by a newer durable resume",
                    serde_json::json!({
                        "provider_run_id": started.run.id(),
                        "session_id": started.run.session_id(),
                    }),
                );
                self.provider_launch_failure_retries.clear(started.run.id());
            }
            Err(clear_error) => {
                crate::logging::error_with_fields(
                    "durable_state.recovery",
                    "failed to durably clear invalid provider resume",
                    serde_json::json!({
                        "provider_run_id": started.run.id(),
                        "session_id": started.run.session_id(),
                        "error": clear_error.to_string(),
                    }),
                );
                if crate::durable_state::is_retryable_durable_write_error(&clear_error) {
                    self.provider_launch_failure_retries.schedule_initial(
                        started,
                        error,
                        crate::session::unix_epoch_ms(),
                    );
                }
                return;
            }
        }
        if let Some(agent_id) = started.run.agent_instance_id() {
            if let Ok(Some(active_prompt)) =
                self.prompt_owner_active_prompt_for_agent(started.run.session_id(), agent_id)
            {
                if active_prompt.durable_delivery_phase().is_none() {
                    if active_prompt.workflow_run_id().is_some() {
                        let _ = crate::scheduler::runtime::on_workflow_provider_failure(
                            self,
                            started.run.session_id(),
                            &active_prompt,
                            Some(started.run.id()),
                            &diagnostic,
                        );
                    }
                    let _ = self.complete_active_prompt(
                        started.run.session_id(),
                        agent_id,
                        Some(started.run.id()),
                    );
                }
            }
        }
        let _ = ProviderProcessTracker::new(self).remove_run(started.run.id());
        self.providers.clear_runtime(started.run.id());
        if let Ok(outcome) = self
            .providers
            .terminate_run_provider_only(started.run.session_id(), started.run.id())
        {
            self.update_provider_run_projection(outcome.into_run());
        }
        // Only a launch that still holds the Room's active run hands it back to its predecessor:
        // a later launch in the Room (another agent's recovery) has taken it over and keeps it,
        // with its process.
        let previous = started.previous_active_run_id.as_deref().and_then(|id| {
            ProviderRunActivationState::resumable_provider_run(self, started.run.session_id(), id)
                .ok()
        });
        let _ = ProviderRunActivationState::hand_back_failed_launch(self, &started.run, previous);
        let _ = crate::app::KernelSessionReadService::new(self)
            .session_snapshot(started.run.session_id());
    }

    fn clear_failed_provider_resume_state(
        &mut self,
        started: &StartedProviderLaunch,
        error: &DaemonError,
    ) -> Result<bool, DaemonError> {
        if failed_provider_resume_state_replacement(&started.run, error).is_none() {
            return Ok(true);
        }
        let Some(agent_id) = started.run.agent_instance_id() else {
            return Ok(true);
        };
        let provider = started.run.adapter_key();
        let Some(stale_provider_session_id) = started
            .run
            .resume_state()
            .provider_session_id(provider)
            .map(str::to_string)
        else {
            return Ok(true);
        };
        match self.agents.clear_provider_resume_state_durably_if_matches(
            &self.durable_state,
            agent_id,
            provider,
            &stale_provider_session_id,
            started.run.id(),
            "failed_provider_resume_state_cleared",
        )? {
            crate::agent::ProviderResumeClearOutcome::Cleared => {}
            crate::agent::ProviderResumeClearOutcome::AlreadyAbsent => return Ok(true),
            crate::agent::ProviderResumeClearOutcome::Superseded { .. }
            | crate::agent::ProviderResumeClearOutcome::Required => return Ok(false),
        }
        self.record_notice(
            started.run.session_id(),
            Some(started.run.id()),
            self.attachments
                .list_session_attachment_ids(started.run.session_id()),
            crate::provider::provider_resume_failure_notice(provider, &stale_provider_session_id)
                .unwrap_or_else(|| {
                    format!(
                        "Provider session `{stale_provider_session_id}` is no longer available. Chariox cleared it from the agent profile so the next prompt can start a new durable provider session."
                    )
                }),
        );
        Ok(true)
    }

    fn finish_provider_launch_success(
        &mut self,
        run: &RuntimeProviderRun,
        focus_generation: u64,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let run = self.providers.mark_run_running(run.id())?;
        // The launch made its run the Room's active run when it started.
        self.publish_launched_run(&run, Some(run.id()), &[], focus_generation)?;
        crate::app::KernelSessionReadService::new(self).session_snapshot(run.session_id())?;
        crate::logging::info_with_fields(
            "daemon.app",
            "initializing provider runtime",
            serde_json::json!({
                "provider_run_id": run.id(),
                "session_id": run.session_id(),
            }),
        );
        crate::logging::info_with_fields(
            "daemon.app",
            "provider runtime initialized successfully",
            serde_json::json!({
                "provider_run_id": run.id(),
                "session_id": run.session_id(),
            }),
        );
        let _ = self.providers.record_run_activity(run.id());
        // A substitute run reruns its one turn; it never becomes the agent's
        // profile, and queued turns start on the agent's own provider.
        if let Some(agent_id) = run
            .agent_instance_id()
            .filter(|_| run.turn_substitute().is_none())
        {
            self.agents.sync_agent_profile_from_launched_run_durably(
                &self.durable_state,
                Some(&self.providers),
                agent_id,
                &run,
            )?;
            if !self
                .prompt_state_owner
                .has_idle_queue_promotion(run.session_id(), agent_id)
            {
                let _ = self.advance_next_queued_prompt(run.session_id(), agent_id)?;
            }
            crate::app::KernelSessionReadService::new(self).session_snapshot(run.session_id())?;
        }
        self.retain_leased_provider_run_if_leased(&run);
        self.update_provider_run_projection(run.clone());
        Ok(run)
    }

    /// Durably retains the launched/relaunched provider run identity when it belongs to a
    /// leased agent so post-restart recovery can still attach `provider_run` for successor
    /// rebinding (`PLAIN=0` profile/effort relaunches) and full `A -> B -> C` chain draining.
    pub fn retain_leased_provider_run_if_leased(&mut self, run: &RuntimeProviderRun) {
        if let Some((leased_agent_id, execution_lease_id)) = self
            .leased_agents
            .values()
            .find(|leased| {
                leased.backing_session_id == run.session_id()
                    && Some(leased.backing_agent_id.as_str()) == run.agent_instance_id()
            })
            .map(|leased| (leased.id.clone(), leased.lease_id.clone()))
        {
            if let Err(error) = crate::app::RemoteLeaseRuntime::new(self)
                .retain_leased_provider_run(&leased_agent_id, &execution_lease_id, run)
            {
                crate::logging::warn_with_fields(
                    "daemon.app",
                    "failed to retain leased provider run identity",
                    serde_json::json!({
                        "leased_agent_id": leased_agent_id,
                        "provider_run_id": run.id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    pub fn launch_provider(
        &mut self,
        request: LaunchProviderRequest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.launch_provider_with_lease(request, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn launch_leased_provider(
        &mut self,
        request: LaunchProviderRequest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.launch_provider_with_lease(request, true)
    }

    fn launch_provider_with_lease(
        &mut self,
        request: LaunchProviderRequest,
        leased: bool,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let prepared =
            self.prepare_app_provider_launch_request(request.clone(), "launch provider run")?;
        if let Some(run) =
            ProviderRunActivationState::reusable_provider_run_for_launch(self, &prepared)?
        {
            if leased {
                self.mark_leased_provider_run(run.id());
            }
            return Ok(run);
        }
        let started = if leased {
            self.start_provider_launch_with_lease(request, true)?
        } else {
            self.start_provider_launch(request)?
        };
        let binding = match self.providers.initialize_runtime_binding_with_credentials(
            &started.run,
            &started.provider_credential_env,
        ) {
            Ok(binding) => binding,
            Err(error) => {
                self.fail_provider_launch(&started, &error);
                return Err(error);
            }
        };
        if let Err(error) = self.finish_provider_launch(&started, binding) {
            self.fail_provider_launch(&started, &error);
            return Err(error);
        }
        self.providers.get_run(started.run.id())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn launch_provider_detached(
        &mut self,
        request: LaunchProviderRequest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.launch_provider_detached_with_options(request, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn launch_provider_detached_with_options(
        &mut self,
        request: LaunchProviderRequest,
        workflow_tools_enabled: bool,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let started = self.start_detached_provider_launch(request, workflow_tools_enabled)?;
        let binding = self.providers.initialize_runtime_binding_with_credentials(
            &started.run,
            &started.provider_credential_env,
        );
        self.finish_detached_provider_launch(&started, binding)
    }

    /// Starts the run and its process; the provider handshake is still to come. A caller that
    /// must not hold the app through a slow handshake runs it, then
    /// [`Self::finish_detached_provider_launch`].
    pub fn start_detached_provider_launch(
        &mut self,
        mut request: LaunchProviderRequest,
        workflow_tools_enabled: bool,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        request = self.prepare_app_provider_launch_request(request, "launch provider run")?;
        let session = self.sessions.get_session(&request.session_id)?;
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| self.agents.get_agent(agent_id).ok());
        if let Some(trusted) = crate::provider::prepare_claude_launch_state(
            &request,
            &crate::app::chosen_workspace(
                session.worktree_id(),
                agent.as_ref().and_then(|agent| agent.worktree_id()),
            ),
        )? {
            let recipients = self
                .attachments
                .list_session_attachment_ids(&request.session_id);
            self.record_notice_for_agent(
                &request.session_id,
                None,
                request.agent_id.as_deref(),
                recipients,
                crate::provider::trusted_workspace_notice(&trusted),
            );
        }
        let provider_credential_env = std::mem::take(&mut request.provider_credential_env);
        let (previous_active_run_id, focus_generation) = self
            .sessions
            .active_provider_run_and_focus_generation(&request.session_id)?;
        let older_launches = self
            .providers
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == request.session_id
                    && run.state() == crate::provider::ProviderRunState::Starting
            })
            .map(|run| run.id().to_owned())
            .collect();
        let initial_run = self.providers.start_run_provider_only(request)?.into_run();
        let spawned = (|| {
            let mut run = initial_run.clone();
            if workflow_tools_enabled {
                run = self.providers.enable_workflow_tools(run.id())?;
            }
            if run.endpoint_mode() == AgentEndpointMode::Managed {
                run = self.detach_from_retiring_pty_target(run)?;
            }
            self.update_provider_run_projection(run.clone());
            if run.endpoint_mode() == AgentEndpointMode::Managed {
                ProviderLaunchProcessRuntime::new(self)
                    .spawn_for_launch_with_credentials(&run, &provider_credential_env)?;
            }
            Ok(run)
        })();
        match spawned {
            Ok(run) => Ok(StartedProviderLaunch {
                run,
                // The run becomes the Room's active run once its handshake succeeds, unless a
                // later launch or an explicit focus change took the Room over meanwhile.
                previous_active_run_id,
                older_launches,
                focus_generation,
                provider_credential_env,
            }),
            Err(error) => {
                self.fail_detached_provider_launch(initial_run, &error);
                Err(error)
            }
        }
    }

    /// A synchronous replacement (substitute swap, workflow context flush,
    /// settings/env refresh) cannot wait under the app lock for an old process
    /// on the same shared PTY target to finish retiring. Try one non-blocking
    /// retirement pass; if the old process is still shutting down, detach this
    /// new run onto its own per-run target (`run.id()`) so it never joins or
    /// collides with the retiring process.
    fn detach_from_retiring_pty_target(
        &mut self,
        run: RuntimeProviderRun,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let Some(target) = run.pty_target() else {
            return Ok(run);
        };
        if !self.pty.is_process_key_retiring(target) {
            return Ok(run);
        }
        ProviderProcessTracker::new(self).finish_pending_retirements();
        if !self.pty.is_process_key_retiring(target) {
            return Ok(run);
        }
        self.providers.clear_pty_target(run.id())
    }

    /// Applies the provider handshake of a detached launch: the run goes live for its agent, or
    /// it ends with the handshake's error.
    pub fn finish_detached_provider_launch(
        &mut self,
        started: &StartedProviderLaunch,
        binding: Result<Option<ProviderRuntimeBinding>, DaemonError>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        // A handshake run without the app can end after its run did (its agent was stopped):
        // that end stands, and the handshake's result is dropped.
        let current = self.providers.get_run(started.run.id())?;
        if current.state() != crate::provider::ProviderRunState::Starting {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: current.id().to_string(),
                state: current.state(),
                operation: "finish launch",
            });
        }
        let launch_result = binding.and_then(|binding| {
            if let Some(binding) = binding {
                self.providers
                    .apply_runtime_binding(started.run.id(), binding)?;
            }
            // A native checkpoint is imported by runtime initialization.
            // Keep admission in Starting until that binding has been applied.
            let run = self.providers.mark_run_running(started.run.id())?;
            self.publish_launched_run(
                &run,
                started.previous_active_run_id.as_deref(),
                &started.older_launches,
                started.focus_generation,
            )?;
            let _ = self.providers.record_run_activity(run.id());
            // A substitute run reruns one turn; it never becomes the agent's profile.
            if let Some(agent_id) = run
                .agent_instance_id()
                .filter(|_| run.turn_substitute().is_none())
            {
                self.agents.sync_agent_profile_from_launched_run_durably(
                    &self.durable_state,
                    Some(&self.providers),
                    agent_id,
                    &run,
                )?;
            }
            self.retain_leased_provider_run_if_leased(&run);
            self.update_provider_run_projection(run.clone());
            Ok(run)
        });
        if let Err(error) = &launch_result {
            self.fail_detached_provider_launch(started.run.clone(), error);
        }
        launch_result
    }

    /// Makes a launched run the Room's active run unless a newer launch or a run chosen since
    /// holds the Room. Its handshake ran without the app, so another launch in the Room (another
    /// agent's recovery) or a person's focus may have taken the Room meanwhile; see
    /// [`crate::session::SessionService::publish_launched_provider_run`].
    fn publish_launched_run(
        &mut self,
        run: &RuntimeProviderRun,
        named: Option<&str>,
        older_launches: &[String],
        expected_focus_generation: u64,
    ) -> Result<(), DaemonError> {
        self.sessions.publish_launched_provider_run(
            run.session_id(),
            run.id(),
            named,
            older_launches,
            expected_focus_generation,
        )?;
        Ok(())
    }

    fn fail_detached_provider_launch(&mut self, run: RuntimeProviderRun, error: &DaemonError) {
        let started = StartedProviderLaunch {
            run: self.providers.get_run(run.id()).unwrap_or(run),
            previous_active_run_id: None,
            older_launches: Vec::new(),
            focus_generation: 0,
            provider_credential_env: Default::default(),
        };
        self.fail_provider_launch(&started, error);
    }
}

#[cfg(test)]
mod tests;
