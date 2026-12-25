//! Provider-run focus and active-run projection mutations.
//!
//! This module owns synchronizing the session active provider pointer with focused agents, active
//! prompts, and parked/running provider runs.

use super::*;

impl KernelRuntimeOwnedState {
    fn provider_run_for_focus(
        &self,
        provider_run_id: &str,
    ) -> Result<Option<crate::provider::RuntimeProviderRun>, DaemonError> {
        match self.provider_store.get_run(provider_run_id) {
            Ok(run) => Ok(Some(run)),
            Err(DaemonError::ProviderRunNotFound { .. }) => {
                Ok(self.provider_run_projection.get(provider_run_id))
            }
            Err(error) => Err(error),
        }
    }

    pub fn should_defer_provider_run_sync_for_focus_change(
        &self,
        session_id: &str,
        target_agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.session_snapshot(session_id)?;
        let Some(active_provider_run_id) = session.active_provider_run_id().map(str::to_string)
        else {
            return Ok(false);
        };
        let Some(active_run) = self.provider_run_for_focus(&active_provider_run_id)? else {
            // A settled/recovered worker may have removed its old projection.
            // Active prompt ownership still prevents a focus change from
            // repointing a provider handoff that is in progress.
            return Ok(self.prompt_state_owner.has_any_active_prompt(&session));
        };
        if active_run.agent_instance_id() == Some(target_agent_id) {
            return Ok(false);
        }
        if active_run.state() == crate::provider::ProviderRunState::Starting {
            return Ok(true);
        }
        if active_run.state() != crate::provider::ProviderRunState::Running {
            return Ok(false);
        }

        Ok(self.prompt_state_owner.has_any_active_prompt(&session))
    }

    pub fn sync_active_provider_run_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        // The worker kernel owns provider lifecycle for remotely executed
        // agents. The home session stores an opaque projected run id only for
        // routing; trying to resolve or park it in the home provider store
        // makes ordinary terminal attachment fail after a remote launch.
        if self
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .is_some()
        {
            return Ok(());
        }
        let current_active_run_id = self
            .session_store
            .get_session(session_id)?
            .active_provider_run_id()
            .map(str::to_string);

        if let Some(current_active_run_id) = current_active_run_id.as_deref() {
            let active_run =
                match self.provider_run_for_activation(session_id, current_active_run_id) {
                    Ok(found) => Some(found),
                    Err(DaemonError::ProviderRunNotFound { .. }) => None,
                    Err(error) => return Err(error),
                };
            if let Some((active_run, locally_owned)) = active_run {
                let worker_owned = active_run
                    .agent_instance_id()
                    .and_then(|id| self.agent_store.get_agent(id).ok())
                    .is_some_and(|agent| agent.remote_execution().is_some());
                if locally_owned
                    && !worker_owned
                    && active_run.agent_instance_id() != Some(agent_id)
                    && active_run.state() == crate::provider::ProviderRunState::Running
                    && active_run.client_interface().is_chariox()
                    && !self.provider_run_has_prompt_work(session_id, &active_run)?
                {
                    let outcome = self
                        .provider_store
                        .park_run_provider_only(session_id, current_active_run_id)?;
                    self.clear_active_provider_run_session_pointer(session_id, outcome.run().id())?;
                    self.provider_run_projection.update(outcome.into_run());
                }
            }
        }

        if let Some(agent_run) = self.provider_store.get_run_for_agent(session_id, agent_id) {
            match agent_run.state() {
                crate::provider::ProviderRunState::Running
                | crate::provider::ProviderRunState::Starting => {
                    self.session_store
                        .set_active_provider_run(session_id, Some(agent_run.id().to_string()))?;
                }
                crate::provider::ProviderRunState::Parked => {
                    let _ = self.resume_provider_run_for_session(session_id, agent_run.id())?;
                }
                crate::provider::ProviderRunState::Ended => {
                    self.session_store
                        .set_active_provider_run(session_id, None)?;
                }
            }
        } else if let Some(agent_run) = self
            .provider_run_projection
            .get_for_agent(session_id, agent_id)
        {
            match agent_run.state() {
                crate::provider::ProviderRunState::Running
                | crate::provider::ProviderRunState::Starting => {
                    self.session_store
                        .set_active_provider_run(session_id, Some(agent_run.id().to_string()))?;
                }
                crate::provider::ProviderRunState::Parked
                | crate::provider::ProviderRunState::Ended => {
                    self.session_store
                        .set_active_provider_run(session_id, None)?;
                }
            }
        } else {
            self.session_store
                .set_active_provider_run(session_id, None)?;
        }

        Ok(())
    }

    pub fn sync_focused_provider_run_if_idle(&self, session_id: &str) -> Result<(), DaemonError> {
        let session = self.session_snapshot(session_id)?;
        if let Some(active_provider_run_id) = session.active_provider_run_id() {
            if self
                .provider_run_for_focus(active_provider_run_id)?
                .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Starting)
            {
                return Ok(());
            }
        }
        if session.agents().len() > 1 {
            let focused_agent_id = session.focused_agent_id().map(str::to_string);
            if let Some(focused_agent_id) = focused_agent_id {
                let active_prompt_agent_id =
                    self.prompt_state_owner.active_prompt_agent_id(&session);
                let has_active_prompt = self.prompt_state_owner.has_any_active_prompt(&session);
                if !has_active_prompt {
                    let current_active_run_id =
                        session.active_provider_run_id().map(str::to_string);
                    if let Some(current_active_run_id) = current_active_run_id.as_deref() {
                        let active_run = self
                            .provider_store
                            .get_run(current_active_run_id)
                            .or_else(|_| {
                                self.provider_run_projection
                                    .get(current_active_run_id)
                                    .ok_or_else(|| DaemonError::ProviderRunNotFound {
                                        provider_run_id: current_active_run_id.to_string(),
                                    })
                            });
                        match active_run {
                            Ok(active_run) => {
                                let active_run_is_remote = active_run
                                    .agent_instance_id()
                                    .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok())
                                    .is_some_and(|agent| agent.remote_execution().is_some());
                                if active_run_is_remote {
                                    self.session_store
                                        .set_active_provider_run(session_id, None)?;
                                } else if active_run.agent_instance_id()
                                    != Some(focused_agent_id.as_str())
                                    && active_run.state()
                                        == crate::provider::ProviderRunState::Running
                                    && active_run.client_interface().is_chariox()
                                    && !self
                                        .provider_run_has_prompt_work(session_id, &active_run)?
                                {
                                    match self
                                        .provider_store
                                        .park_run_provider_only(session_id, current_active_run_id)
                                    {
                                        Ok(outcome) => {
                                            self.clear_active_provider_run_session_pointer(
                                                session_id,
                                                outcome.run().id(),
                                            )?;
                                            self.provider_run_projection.update(outcome.into_run());
                                        }
                                        Err(DaemonError::ProviderRunNotFound { .. }) => {
                                            self.session_store
                                                .set_active_provider_run(session_id, None)?;
                                        }
                                        Err(error) => return Err(error),
                                    }
                                }
                            }
                            Err(DaemonError::ProviderRunNotFound { .. }) => {
                                self.session_store
                                    .set_active_provider_run(session_id, None)?;
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
                if has_active_prompt {
                    if let Some(projected_agent_id) = active_prompt_agent_id.as_deref() {
                        self.project_active_provider_run_for_agent(session_id, projected_agent_id)?;
                    }
                } else {
                    self.sync_active_provider_run_for_agent(session_id, &focused_agent_id)?;
                }
            } else {
                self.session_store
                    .set_active_provider_run(session_id, None)?;
            }
            return Ok(());
        }

        if self.prompt_state_owner.has_any_active_prompt(&session) {
            return Ok(());
        }

        if let Some(focused_agent_id) = session.focused_agent_id() {
            self.sync_active_provider_run_for_agent(session_id, focused_agent_id)?;
        } else {
            self.session_store
                .set_active_provider_run(session_id, None)?;
        }
        Ok(())
    }

    pub fn project_active_provider_run_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let projected_run_id = self
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .or_else(|| {
                self.provider_run_projection
                    .get_for_agent(session_id, agent_id)
            })
            .and_then(|run| match run.state() {
                crate::provider::ProviderRunState::Running
                | crate::provider::ProviderRunState::Starting => Some(run.id().to_string()),
                crate::provider::ProviderRunState::Parked
                | crate::provider::ProviderRunState::Ended => None,
            });
        self.session_store
            .set_active_provider_run(session_id, projected_run_id)?;
        Ok(())
    }

    /// Takes the sessions, so never call it from inside the prompt state: a skill delivery holds
    /// the sessions while it waits for the prompts.
    pub fn clear_active_provider_run_session_pointer(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        self.session_store.hand_back_active_provider_run(
            session_id,
            Some(provider_run_id),
            None,
        )?;
        Ok(())
    }

    /// Ends a projected (leased) run. Its end is published before the Room lets go of it, and the
    /// Room lets go only while it still names that run: a failed launch that hands the Room back
    /// to the run in between rechecks it, sees it ended and gives the Room up again, and a newer
    /// owner of the Room keeps it.
    pub fn end_projected_provider_run(
        &self,
        session_id: &str,
        mut run: crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        run.mark_ended();
        let run_id = run.id().to_string();
        #[cfg(any(test, feature = "test-support"))]
        pause_projected_run_end(&run_id);
        self.provider_run_projection.update(run);
        self.session_store
            .hand_back_active_provider_run(session_id, Some(&run_id), None)?;
        self.clear_prompt_activity(&run_id);
        Ok(())
    }

    pub fn provider_run_has_prompt_work(
        &self,
        session_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<bool, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(false);
        };
        let session = self.session_store.get_session(session_id)?;
        // Take one snapshot so promotion from queued to active cannot look idle.
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        let is_current_run = self
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .or_else(|| {
                self.provider_run_projection
                    .get_for_agent(session_id, agent_id)
            })
            .is_some_and(|current| current.id() == provider_run.id());
        // Launch completion promotes queued prompts after the run becomes Running.
        // Focus reconciliation must keep that agent's current provider available.
        Ok(active_prompt.as_ref().is_some_and(|prompt| {
            crate::runtime::prompt_state::prompt_claims_provider_run(
                prompt,
                provider_run.id(),
                is_current_run || session.active_provider_run_id() == Some(provider_run.id()),
            )
        }) || (is_current_run && !queued_prompts.is_empty()))
    }

    /// Whether the agent's active prompt was dispatched to this run.
    pub fn provider_run_has_bound_prompt(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let provider_run = self.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(false);
        };
        let session = self.session_store.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.durable_delivery_provider_run_id() == Some(provider_run_id)
            }))
    }

    pub fn provider_run_has_active_prompt(
        &self,
        session_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<bool, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(false);
        };
        let session = self.session_store.get_session(session_id)?;
        // Active-only lifecycle selection stays distinct from the parking guard,
        // which preserves current-agent pending work across parallel focus changes.
        Ok(self
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id)
            .is_some_and(|prompt| {
                crate::runtime::prompt_state::prompt_holds_provider_run(
                    &prompt,
                    provider_run,
                    &session,
                    &self.provider_store,
                )
            }))
    }
}

/// Test hook: ending a projected run (named by id) waits here, after the run is marked ended and
/// before that end is published, until the test lets it go.
#[cfg(any(test, feature = "test-support"))]
type ProjectedRunEndPause = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(any(test, feature = "test-support"))]
static PROJECTED_RUN_END_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, ProjectedRunEndPause>>,
> = std::sync::LazyLock::new(Default::default);

#[cfg(any(test, feature = "test-support"))]
pub struct ProjectedRunEndPauseGuard {
    run_id: String,
    release: Option<std::sync::mpsc::Sender<()>>,
}

#[cfg(any(test, feature = "test-support"))]
impl ProjectedRunEndPauseGuard {
    pub fn release(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ProjectedRunEndPauseGuard {
    fn drop(&mut self) {
        PROJECTED_RUN_END_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.run_id);
        self.release();
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn pause_projected_run_end_for_test(
    run_id: impl Into<String>,
) -> (
    ProjectedRunEndPauseGuard,
    tokio::sync::oneshot::Receiver<()>,
) {
    let run_id = run_id.into();
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let replaced = PROJECTED_RUN_END_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(run_id.clone(), (reached_tx, release_rx));
    assert!(
        replaced.is_none(),
        "projected run end pause already registered for `{run_id}`"
    );
    (
        ProjectedRunEndPauseGuard {
            run_id,
            release: Some(release_tx),
        },
        reached_rx,
    )
}

#[cfg(any(test, feature = "test-support"))]
fn pause_projected_run_end(run_id: &str) {
    let pause = PROJECTED_RUN_END_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(run_id);
    if let Some((reached, release)) = pause {
        let _ = reached.send(());
        let _ = release.recv();
    }
}
