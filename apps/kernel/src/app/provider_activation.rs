use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::provider::{
    LaunchProviderRequest, ProviderClientInterface, ProviderRunState, RuntimeProviderRun,
};

use super::provider_liveness::clear_active_provider_run_session_pointer;

#[derive(Debug, Clone)]
pub(crate) struct StartedProviderLaunch {
    pub(crate) run: RuntimeProviderRun,
    pub(crate) previous_active_run_id: Option<String>,
    /// A detached launch's Room launches still in their handshake when it started: they are
    /// older, so this launch takes the Room from one of them that went live first.
    pub(crate) older_launches: Vec<String>,
    /// The session's focus generation captured alongside `previous_active_run_id` (or right when
    /// this launch set itself active). Explicit focus changes advance the generation and block
    /// pending launches from taking or reclaiming the session.
    pub(crate) focus_generation: u64,
    pub(crate) provider_credential_env: crate::provider::ProviderCredentialEnvironment,
}

pub(super) struct ProviderRunActivationState;

impl ProviderRunActivationState {
    pub(super) fn reusable_provider_run_for_launch(
        app: &mut DaemonApp,
        request: &LaunchProviderRequest,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        let Some(agent_id) = request.agent_id.as_deref() else {
            return Ok(None);
        };
        let Some(run) = app
            .providers()
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == request.session_id
                    && run.agent_instance_id() == Some(agent_id)
                    && run.client_interface() == request.client_interface
                    && (run.state() == ProviderRunState::Starting
                        || (request.client_interface == ProviderClientInterface::NativeTui
                            && run.state() == ProviderRunState::Running))
            })
            .max_by(|left, right| left.active_selection_cmp(right))
        else {
            return Ok(None);
        };

        if !request.matches_existing_run_selection(&run) {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: run.id().to_string(),
                state: run.state(),
                operation: if request.client_interface == ProviderClientInterface::NativeTui {
                    "launch native TUI provider run with different parameters"
                } else {
                    "replace starting provider run with different parameters"
                },
            });
        }

        app.sessions
            .set_active_provider_run(&request.session_id, Some(run.id().to_string()))?;
        app.update_provider_run_projection(run.clone());
        Ok(Some(run))
    }

    pub(super) fn start_provider_run_for_session(
        app: &mut DaemonApp,
        mut request: LaunchProviderRequest,
    ) -> Result<StartedProviderLaunch, DaemonError> {
        let session_id = request.session_id.clone();
        let mut previous_active_run_id = app
            .sessions
            .get_session(&session_id)?
            .active_provider_run_id()
            .map(str::to_owned);

        if let Some(active_run_id) = previous_active_run_id.as_deref() {
            let (active_run, locally_owned) =
                Self::provider_run_for_activation(app, &session_id, active_run_id)?;
            if locally_owned {
                match active_run.state() {
                    ProviderRunState::Ended => {
                        app.sessions.set_active_provider_run(&session_id, None)?;
                        app.providers.clear_runtime(active_run_id);
                    }
                    // Another agent's process that is still starting belongs to that agent's own
                    // launch (a recovery handshake runs without the app): it is left to finish.
                    ProviderRunState::Starting => {
                        if active_run.client_interface().is_chariox()
                            && active_run.agent_instance_id() == request.agent_id.as_deref()
                        {
                            let outcome = app
                                .providers
                                .terminate_run_provider_only(&session_id, active_run_id)?;
                            let ended = outcome.into_run();
                            clear_active_provider_run_session_pointer(
                                app,
                                &session_id,
                                ended.id(),
                            )?;
                            let _ = super::provider_runtime::ProviderProcessTracker::new(app)
                                .remove_run(ended.id());
                            app.update_provider_run_projection(ended);
                        }
                    }
                    ProviderRunState::Running => {
                        if active_run.client_interface().is_chariox()
                            && !app.provider_run_has_prompt_work(&session_id, &active_run)?
                        {
                            let outcome = app
                                .providers
                                .park_run_provider_only(&session_id, active_run_id)?;
                            clear_active_provider_run_session_pointer(
                                app,
                                &session_id,
                                outcome.run().id(),
                            )?;
                            app.update_provider_run_projection(outcome.into_run());
                        }
                    }
                    ProviderRunState::Parked => {
                        app.sessions.set_active_provider_run(&session_id, None)?;
                    }
                }
            }
        }

        for run in Self::active_chariox_runs_for_target_agent(app, &request) {
            if run.state() == ProviderRunState::Running
                && app.provider_run_has_active_prompt(&session_id, &run)?
            {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id: run.id().to_string(),
                    state: run.state(),
                    operation: "replace agent provider run",
                });
            }
        }

        for run in Self::active_chariox_runs_for_target_agent(app, &request) {
            if previous_active_run_id.as_deref() == Some(run.id()) {
                continue;
            }
            let outcome = app
                .providers
                .terminate_run_provider_only(&session_id, run.id())?;
            let ended = outcome.into_run();
            clear_active_provider_run_session_pointer(app, &session_id, ended.id())?;
            if previous_active_run_id.as_deref() == Some(ended.id()) {
                previous_active_run_id = None;
            }
            let _ =
                super::provider_runtime::ProviderProcessTracker::new(app).remove_run(ended.id());
            app.update_provider_run_projection(ended);
        }

        let session = app.sessions.get_session(&session_id)?;
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| app.agents.get_agent(agent_id).ok());
        if let Some(trusted) = crate::provider::prepare_claude_launch_state(
            &request,
            &crate::app::chosen_workspace(
                session.worktree_id(),
                agent.as_ref().and_then(|agent| agent.worktree_id()),
            ),
        )? {
            let recipients = app.attachments.list_session_attachment_ids(&session_id);
            app.record_notice_for_agent(
                &session_id,
                None,
                request.agent_id.as_deref(),
                recipients,
                crate::provider::trusted_workspace_notice(&trusted),
            );
        }
        let provider_credential_env = std::mem::take(&mut request.provider_credential_env);
        let outcome = app.providers.start_run_provider_only(request)?;
        let (_, focus_generation) = app.sessions.set_active_provider_run_returning_generation(
            &session_id,
            Some(outcome.run().id().to_string()),
        )?;
        Ok(StartedProviderLaunch {
            run: outcome.into_run(),
            previous_active_run_id,
            older_launches: Vec::new(),
            focus_generation,
            provider_credential_env,
        })
    }

    fn active_chariox_runs_for_target_agent(
        app: &DaemonApp,
        request: &LaunchProviderRequest,
    ) -> Vec<RuntimeProviderRun> {
        let Some(agent_id) = request.agent_id.as_deref() else {
            return Vec::new();
        };
        if request.client_interface != ProviderClientInterface::Chariox {
            return Vec::new();
        }
        app.providers()
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == request.session_id
                    && run.agent_instance_id() == Some(agent_id)
                    && run.client_interface() == ProviderClientInterface::Chariox
                    && run.state() != ProviderRunState::Ended
            })
            .collect()
    }

    pub(super) fn restore_provider_launch_predecessor(
        app: &mut DaemonApp,
        failed: &RuntimeProviderRun,
        previous_id: Option<&str>,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        let previous = match previous_id
            .map(|id| Self::provider_run_for_activation(app, failed.session_id(), id))
            .transpose()
        {
            Ok(previous) => previous,
            Err(error) => {
                Self::hand_back_failed_launch(app, failed, None)?;
                return Err(error);
            }
        };
        let previous = previous
            .filter(|(previous, _)| previous.state() != ProviderRunState::Ended)
            .map(|(previous, locally_owned)| {
                let resume = locally_owned
                    && previous.state() == ProviderRunState::Parked
                    && previous.agent_instance_id() == failed.agent_instance_id();
                (previous, resume)
            });
        Self::hand_back_failed_launch(app, failed, previous)
    }

    /// Hands the Room from the failed launch `failed` back to `previous`, or to no run, and
    /// resumes `previous` when asked. The pointer moves only while `failed` still holds it, in
    /// one step under the session lock a new launch publishes its own pointer with: a launch
    /// that took the Room over keeps it, and no other run is parked or ended here.
    pub(super) fn hand_back_failed_launch(
        app: &mut DaemonApp,
        failed: &RuntimeProviderRun,
        previous: Option<(RuntimeProviderRun, bool)>,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        let session_id = failed.session_id();
        if !app.sessions.hand_back_active_provider_run(
            session_id,
            Some(failed.id()),
            previous
                .as_ref()
                .map(|(previous, _)| previous.id().to_owned()),
        )? {
            return Ok(None);
        }
        let Some((previous, resume)) = previous else {
            return Ok(None);
        };
        // A predecessor that ended or cannot resume gives the Room up again, unless a newer run
        // took it meanwhile; the runtime's hand-back explains the removal it covers.
        if resume {
            return match app
                .providers
                .resume_run_provider_only(session_id, previous.id())
            {
                Ok(outcome) => {
                    let run = outcome.into_run();
                    app.update_provider_run_projection(run.clone());
                    Ok(Some(run))
                }
                Err(error) => {
                    app.sessions.hand_back_active_provider_run(
                        session_id,
                        Some(previous.id()),
                        None,
                    )?;
                    Err(error)
                }
            };
        }
        let ended = Self::provider_run_for_activation(app, session_id, previous.id())
            .map_or(true, |(current, _)| {
                current.state() == ProviderRunState::Ended
            });
        if ended {
            app.sessions
                .hand_back_active_provider_run(session_id, Some(previous.id()), None)?;
            return Ok(None);
        }
        app.update_provider_run_projection(previous);
        Ok(None)
    }

    /// The run `run_id` and whether this kernel owns it, if it can take its Room back: a local
    /// run must be Parked, a projected one still Starting or Running.
    pub(super) fn resumable_provider_run(
        app: &DaemonApp,
        session_id: &str,
        run_id: &str,
    ) -> Result<(RuntimeProviderRun, bool), DaemonError> {
        let (target_run, locally_owned) =
            Self::provider_run_for_activation(app, session_id, run_id)?;
        let (resumable, operation) = if locally_owned {
            (target_run.state() == ProviderRunState::Parked, "resume")
        } else {
            (
                matches!(
                    target_run.state(),
                    ProviderRunState::Starting | ProviderRunState::Running
                ),
                "restore projected provider run",
            )
        };
        if !resumable {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: run_id.to_string(),
                state: target_run.state(),
                operation,
            });
        }
        Ok((target_run, locally_owned))
    }

    pub(super) fn resume_provider_run_for_session(
        app: &mut DaemonApp,
        session_id: &str,
        run_id: &str,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        // The target is checked before any other run changes: a run that cannot take the Room
        // back (another agent's process still starting) leaves the Room's current run alone.
        let (target_run, locally_owned) = Self::resumable_provider_run(app, session_id, run_id)?;
        let active_run_id = app
            .sessions
            .get_session(session_id)?
            .active_provider_run_id()
            .map(str::to_owned);

        if let Some(active_run_id) = active_run_id.as_deref() {
            if active_run_id != run_id {
                let (active_run, locally_owned) =
                    Self::provider_run_for_activation(app, session_id, active_run_id)?;
                if locally_owned {
                    match active_run.state() {
                        ProviderRunState::Running => {
                            if !app.provider_run_has_prompt_work(session_id, &active_run)? {
                                let outcome = app
                                    .providers
                                    .park_run_provider_only(session_id, active_run_id)?;
                                clear_active_provider_run_session_pointer(
                                    app,
                                    session_id,
                                    outcome.run().id(),
                                )?;
                                app.update_provider_run_projection(outcome.into_run());
                            }
                        }
                        ProviderRunState::Starting => {
                            let outcome = app
                                .providers
                                .terminate_run_provider_only(session_id, active_run_id)?;
                            let ended = outcome.into_run();
                            clear_active_provider_run_session_pointer(app, session_id, ended.id())?;
                            let _ = super::provider_runtime::ProviderProcessTracker::new(app)
                                .remove_run(ended.id());
                            app.update_provider_run_projection(ended);
                        }
                        ProviderRunState::Parked | ProviderRunState::Ended => {
                            app.sessions.set_active_provider_run(session_id, None)?;
                        }
                    }
                }
            }
        }

        if !locally_owned {
            app.sessions
                .set_active_provider_run(session_id, Some(run_id.to_string()))?;
            let _ = crate::app::KernelSessionReadService::new(app).session_snapshot(session_id)?;
            return Ok(target_run);
        }

        let outcome = app.providers.resume_run_provider_only(session_id, run_id)?;
        app.sessions
            .set_active_provider_run(session_id, Some(outcome.run().id().to_string()))?;
        let run = outcome.into_run();
        app.update_provider_run_projection(run.clone());
        Ok(run)
    }

    fn provider_run_for_activation(
        app: &DaemonApp,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(RuntimeProviderRun, bool), DaemonError> {
        let result = match app.providers.get_run(provider_run_id) {
            Ok(run) => Ok((run, true)),
            Err(DaemonError::ProviderRunNotFound { .. }) => app
                .provider_run_projection
                .get(provider_run_id)
                .map(|run| (run, false))
                .ok_or_else(|| DaemonError::ProviderRunNotFound {
                    provider_run_id: provider_run_id.to_string(),
                }),
            Err(error) => Err(error),
        };
        result.and_then(|(run, locally_owned)| {
            if run.session_id() == session_id {
                Ok((run, locally_owned))
            } else {
                Err(DaemonError::ProviderRunNotInSession {
                    session_id: session_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                })
            }
        })
    }
}
