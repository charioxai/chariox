//! Provider-run launch, liveness, and process-tracking mutations.
//!
//! This module keeps the owned provider registry coherent with sessions, including active-run
//! launch/finish transitions, liveness reconciliation, and provider-output bookkeeping.

use super::owned::OwnedProviderRunExit;
use super::*;

#[cfg(test)]
thread_local! {
    /// Runs once on this thread after a launch is planned, before its session pointer is set.
    pub(super) static AFTER_LAUNCH_PLANNED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_after_launch_planned_hook() {
    if let Some(hook) = AFTER_LAUNCH_PLANNED.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn reusable_provider_run_for_launch(
        &self,
        request: &crate::provider::LaunchProviderRequest,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        let Some(agent_id) = request.agent_id.as_deref() else {
            return Ok(None);
        };
        let Some(run) = self
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == request.session_id
                    && run.agent_instance_id() == Some(agent_id)
                    && run.client_interface() == request.client_interface
                    && (run.state() == crate::provider::ProviderRunState::Starting
                        || (request.client_interface
                            == crate::provider::ProviderClientInterface::NativeTui
                            && run.state() == crate::provider::ProviderRunState::Running))
            })
            .max_by(|left, right| left.active_selection_cmp(right))
        else {
            return Ok(None);
        };

        if !request.matches_existing_run_selection(&run) {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: run.id().to_string(),
                state: run.state(),
                operation: if request.client_interface
                    == crate::provider::ProviderClientInterface::NativeTui
                {
                    "launch native TUI provider run with different parameters"
                } else {
                    "replace starting provider run with different parameters"
                },
            });
        }

        self.session_store
            .set_active_provider_run(&request.session_id, Some(run.id().to_string()))?;
        self.provider_run_projection.update(run.clone());
        Ok(Some(run))
    }

    pub(super) fn start_provider_launch(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::app::StartedProviderLaunch, DaemonError> {
        let session = self.session_snapshot_without_projection_update(&request.session_id)?;
        let agent_id = request
            .agent_id
            .clone()
            .or_else(|| session.focused_agent_id().map(str::to_owned));
        let agent_id = agent_id.ok_or_else(|| DaemonError::LocalTransport {
            operation: "launch provider",
            message: "Select or unarchive an agent before starting its provider.".into(),
        })?;
        if self.agent_store.get_agent(&agent_id)?.archived() {
            return Err(DaemonError::LocalTransport {
                operation: "launch provider",
                message: "Unarchive this agent before starting its provider.".into(),
            });
        }
        // Pin focus before asynchronous callers can change it.
        request.agent_id = Some(agent_id);
        self.start_unarchived_provider_launch(request)
    }

    fn start_unarchived_provider_launch(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::app::StartedProviderLaunch, DaemonError> {
        let session_id = request.session_id.clone();
        let active_run_id = self
            .session_store
            .get_session(&session_id)?
            .active_provider_run_id()
            .map(str::to_owned);
        let previous_active_run_id = active_run_id;

        if let Some(active_run_id) = previous_active_run_id.as_deref() {
            let (active_run, locally_owned) =
                self.provider_run_for_activation(&session_id, active_run_id)?;
            if locally_owned && active_run.agent_instance_id() == request.agent_id.as_deref() {
                match active_run.state() {
                    crate::provider::ProviderRunState::Ended => {
                        self.session_store
                            .set_active_provider_run(&session_id, None)?;
                        self.provider_store.clear_runtime(active_run_id);
                    }
                    crate::provider::ProviderRunState::Starting => {
                        if active_run.client_interface().is_chariox() {
                            let outcome = self
                                .provider_store
                                .terminate_run_provider_only(&session_id, active_run_id)?;
                            self.clear_active_provider_run_session_pointer(
                                &session_id,
                                outcome.run().id(),
                            )?;
                            self.provider_run_projection.update(outcome.into_run());
                        }
                    }
                    crate::provider::ProviderRunState::Running => {
                        if active_run.client_interface().is_chariox()
                            && !self.provider_run_has_prompt_work(&session_id, &active_run)?
                        {
                            let outcome = self
                                .provider_store
                                .park_run_provider_only(&session_id, active_run_id)?;
                            self.clear_active_provider_run_session_pointer(
                                &session_id,
                                outcome.run().id(),
                            )?;
                            self.provider_run_projection.update(outcome.into_run());
                        }
                    }
                    crate::provider::ProviderRunState::Parked => {
                        self.session_store
                            .set_active_provider_run(&session_id, None)?;
                    }
                }
            }
        }

        let session = self.session_store.get_session(&session_id)?;
        let agent_id = request
            .agent_id
            .clone()
            .expect("launch target was resolved before preparation");
        if let Some(trusted) = crate::provider::prepare_claude_launch_state(
            &request,
            &crate::app::chosen_workspace(
                session.worktree_id(),
                self.agent_store.get_agent(&agent_id)?.worktree_id(),
            ),
        )? {
            self.record_notice_for_agent(
                &session_id,
                None,
                Some(&agent_id),
                self.attachment_store
                    .list_session_attachment_ids(&session_id),
                crate::provider::trusted_workspace_notice(&trusted),
            );
        }
        let provider_credential_env = std::mem::take(&mut request.provider_credential_env);
        // The kernel's lock order is sessions, then prompts. Planning and spawn admission can
        // wait for seconds, so a launch holds neither the prompt owner nor the session store
        // while it plans, and it sets the session pointer with the prompt owner released.
        self.prompt_state_owner
            .ensure_unarchived_agent(&session, &agent_id)?;
        let outcome = self.provider_store.start_run_provider_only(request)?;
        #[cfg(test)]
        run_after_launch_planned_hook();
        let (_, active_run_generation) =
            self.session_store.set_active_provider_run_with_generation(
                &session_id,
                Some(outcome.run().id().to_string()),
            )?;
        Ok(crate::app::StartedProviderLaunch {
            run: outcome.into_run(),
            previous_active_run_id,
            active_run_generation,
            older_launches: Vec::new(),
            provider_credential_env,
        })
    }

    // A failed launch may have temporarily replaced another agent's pointer.
    // A live predecessor needs its pointer restored, never a second resume.
    pub(super) fn restore_provider_launch_predecessor(
        &self,
        failed: &crate::provider::RuntimeProviderRun,
        previous_id: Option<&str>,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        let previous = match previous_id
            .map(|id| self.provider_run_for_activation(failed.session_id(), id))
            .transpose()
        {
            Ok(previous) => previous,
            Err(error) => {
                self.hand_back_failed_launch(failed, None)?;
                return Err(error);
            }
        };
        let previous = previous
            .filter(|(previous, _)| previous.state() != crate::provider::ProviderRunState::Ended)
            .map(|(previous, locally_owned)| {
                let resume = locally_owned
                    && previous.state() == crate::provider::ProviderRunState::Parked
                    && previous.agent_instance_id() == failed.agent_instance_id();
                (previous, resume)
            });
        self.hand_back_failed_launch(failed, previous)
    }

    /// Hands the Room from the failed launch `failed` back to `previous`, or to no run, and
    /// resumes `previous` when asked. The pointer moves only while `failed` still holds it, in
    /// one step under the session lock a new launch publishes its own pointer with: a launch
    /// that took the Room over keeps it, and no other run is parked or ended here.
    pub(super) fn hand_back_failed_launch(
        &self,
        failed: &crate::provider::RuntimeProviderRun,
        previous: Option<(crate::provider::RuntimeProviderRun, bool)>,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        let session_id = failed.session_id();
        if !self.session_store.hand_back_active_provider_run(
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
        // `previous` was checked before the hand-back. Removing its agent in between ends it while
        // the Room still named the failed launch, so the removal left the pointer alone: a
        // predecessor that ended or cannot resume gives the Room up again, unless a newer run
        // took it meanwhile.
        if resume {
            return match self
                .provider_store
                .resume_run_provider_only(session_id, previous.id())
            {
                Ok(outcome) => {
                    let run = outcome.into_run();
                    self.provider_run_projection.update(run.clone());
                    Ok(Some(run))
                }
                Err(error) => {
                    self.session_store.hand_back_active_provider_run(
                        session_id,
                        Some(previous.id()),
                        None,
                    )?;
                    Err(error)
                }
            };
        }
        let ended = self
            .provider_run_for_activation(session_id, previous.id())
            .map_or(true, |(current, _)| {
                current.state() == crate::provider::ProviderRunState::Ended
            });
        if ended {
            self.session_store.hand_back_active_provider_run(
                session_id,
                Some(previous.id()),
                None,
            )?;
            return Ok(None);
        }
        self.provider_run_projection.update(previous);
        Ok(None)
    }

    /// The run `run_id` and whether this kernel owns it, if it can take its Room back: a local
    /// run must be Parked, a projected one still Starting or Running.
    pub(super) fn resumable_provider_run(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<(crate::provider::RuntimeProviderRun, bool), DaemonError> {
        let (target_run, locally_owned) = self.provider_run_for_activation(session_id, run_id)?;
        let (resumable, operation) = if locally_owned {
            (
                target_run.state() == crate::provider::ProviderRunState::Parked,
                "resume",
            )
        } else {
            (
                matches!(
                    target_run.state(),
                    crate::provider::ProviderRunState::Starting
                        | crate::provider::ProviderRunState::Running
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
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        // The target is checked before any other run changes: a run that cannot take the Room
        // back (another agent's process still starting) leaves the Room's current run alone.
        let (target_run, locally_owned) = self.resumable_provider_run(session_id, run_id)?;
        let active_run_id = self
            .session_store
            .get_session(session_id)?
            .active_provider_run_id()
            .map(str::to_owned);

        if let Some(active_run_id) = active_run_id.as_deref() {
            if active_run_id != run_id {
                let (active_run, locally_owned) =
                    self.provider_run_for_activation(session_id, active_run_id)?;
                if locally_owned {
                    match active_run.state() {
                        crate::provider::ProviderRunState::Running => {
                            if active_run.client_interface().is_chariox()
                                && !self.provider_run_has_prompt_work(session_id, &active_run)?
                            {
                                let outcome = self
                                    .provider_store
                                    .park_run_provider_only(session_id, active_run_id)?;
                                self.clear_active_provider_run_session_pointer(
                                    session_id,
                                    outcome.run().id(),
                                )?;
                                self.provider_run_projection.update(outcome.into_run());
                            }
                        }
                        crate::provider::ProviderRunState::Starting => {
                            let outcome = self
                                .provider_store
                                .terminate_run_provider_only(session_id, active_run_id)?;
                            self.clear_active_provider_run_session_pointer(
                                session_id,
                                outcome.run().id(),
                            )?;
                            self.provider_run_projection.update(outcome.into_run());
                        }
                        crate::provider::ProviderRunState::Parked
                        | crate::provider::ProviderRunState::Ended => {
                            self.session_store
                                .set_active_provider_run(session_id, None)?;
                        }
                    }
                }
            }
        }

        if !locally_owned {
            self.session_store
                .set_active_provider_run(session_id, Some(run_id.to_string()))?;
            let _ = self.session_snapshot(session_id)?;
            return Ok(target_run);
        }

        let outcome = self
            .provider_store
            .resume_run_provider_only(session_id, run_id)?;
        self.session_store
            .set_active_provider_run(session_id, Some(outcome.run().id().to_string()))?;
        let run = outcome.into_run();
        self.provider_run_projection.update(run.clone());
        Ok(run)
    }

    pub(super) fn provider_run_for_activation(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(crate::provider::RuntimeProviderRun, bool), DaemonError> {
        let result = match self.provider_store.get_run(provider_run_id) {
            Ok(run) => Ok((run, true)),
            Err(DaemonError::ProviderRunNotFound { .. }) => self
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

    pub(super) fn finish_provider_launch_success(
        &self,
        started: &crate::app::StartedProviderLaunch,
        binding: Option<crate::provider::ProviderRuntimeBinding>,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        let run = self
            .provider_store
            .finish_current_launch(&started.run, binding)?;
        crate::app::ProviderProcessTracker::bind_endpoint_identity(
            &self.provider_process_tracking,
            &run,
        );
        // The launch made its run the Room's active run when it started.
        self.session_store.publish_launched_provider_run(
            run.session_id(),
            run.id(),
            Some(run.id()),
            started.active_run_generation,
            &started.older_launches,
        )?;
        let _ = self.session_snapshot(run.session_id())?;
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
        let _ = self.provider_store.record_run_activity(run.id());
        // A substitute run reruns one turn; it never becomes the agent's profile.
        if let Some(agent_id) = run
            .agent_instance_id()
            .filter(|_| run.turn_substitute().is_none())
        {
            self.agent_store.set_agent_runtime_profile_durably(
                &self.durable_state_store,
                agent_id,
                run.provider(),
                Some(run.model().to_string()),
                run.variant().map(str::to_string),
                Some(crate::account_profile::provider_account_selection_for_run(&run).to_string()),
                run.resume_state().clone(),
                Some(run.id()),
                None,
            )?;
        }
        self.provider_run_projection.update(run.clone());
        Ok(run)
    }

    pub(super) fn ensure_provider_run_in_session(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        let provider_run = self.provider_store.get_run(provider_run_id)?;
        if provider_run.session_id() != session_id {
            return Err(DaemonError::ProviderRunNotInSession {
                session_id: session_id.to_string(),
                provider_run_id: provider_run_id.to_string(),
            });
        }
        Ok(provider_run)
    }

    pub(super) fn remove_provider_process_tracking_for_run(
        &self,
        provider_run_id: &str,
        pty_process_key: Option<String>,
    ) {
        self.workspace_identity_monitor
            .remove_provider_run(provider_run_id);
        // What the run's agent covered ends with the run, whether or not the run had a PTY.
        self.provider_process_tracking
            .write()
            .agent_covered
            .remove(provider_run_id);
        let process_key = self
            .provider_process_tracking
            .read()
            .run_processes
            .get(provider_run_id)
            .cloned()
            .or(pty_process_key);
        let Some(process_key) = process_key else {
            return;
        };
        let mut tracking = self.provider_process_tracking.write();
        tracking.run_processes.remove(provider_run_id);
        let should_remove_entry = if let Some(entry) = tracking.processes.get_mut(&process_key) {
            entry
                .owner_provider_run_ids
                .retain(|id| id != provider_run_id);
            entry.owner_provider_run_ids.is_empty()
        } else {
            false
        };
        if should_remove_entry {
            tracking.processes.remove(&process_key);
        }
    }

    pub(super) fn reconcile_provider_run_liveness_provider_phase(
        &self,
        session_id: &str,
        provider_run_id: &str,
        process_running: Option<bool>,
    ) -> Result<Option<OwnedProviderRunExit>, DaemonError> {
        let provider_run = self.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let _ = provider_run
            .agent_instance_id()
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: "provider run has no agent".to_string(),
            })?;
        let reconciliation = self.provider_store.reconcile_run_liveness_provider_only(
            session_id,
            provider_run_id,
            process_running,
        )?;
        match reconciliation {
            crate::provider::ProviderRunLivenessReconciliation::AlreadyEnded(run) => {
                self.clear_active_provider_run_session_pointer(session_id, provider_run_id)?;
                self.provider_run_projection.update(run.clone());
                Ok(Some(OwnedProviderRunExit {
                    ended_run: run,
                    already_ended: true,
                }))
            }
            crate::provider::ProviderRunLivenessReconciliation::NewlyEnded(run) => {
                self.clear_active_provider_run_session_pointer(session_id, provider_run_id)?;
                self.provider_run_projection.update(run.clone());
                Ok(Some(OwnedProviderRunExit {
                    ended_run: run,
                    already_ended: false,
                }))
            }
            crate::provider::ProviderRunLivenessReconciliation::ExternalEndpoint(_)
            | crate::provider::ProviderRunLivenessReconciliation::StillRunning(_) => Ok(None),
        }
    }
}
