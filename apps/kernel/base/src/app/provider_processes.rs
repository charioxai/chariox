use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::app::{DaemonApp, TrackedProviderProcess};
use crate::error::DaemonError;
use crate::provider::{
    AgentEndpointMode, ProviderProcessInfo, ProviderRunState, RuntimeProviderRun,
};

mod dead_kernel_leftovers;

use super::provider_liveness::{poll_provider_run_process_exit, ProviderProcessExit};

pub struct ProviderLaunchProcessRuntime<'a> {
    app: &'a mut DaemonApp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderProcessReapSummary {
    pub tracked_processes_reaped: usize,
    pub orphan_processes_reaped: usize,
    pub idle_runs_parked: usize,
}

struct LaunchedProcess<'a> {
    app: &'a mut DaemonApp,
    run_id: String,
    committed: bool,
}

impl LaunchedProcess<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for LaunchedProcess<'_> {
    fn drop(&mut self) {
        if !self.committed {
            if let Err(error) = ProviderProcessTracker::new(self.app).remove_run(&self.run_id) {
                crate::logging::error_with_fields(
                    "daemon.provider",
                    "uncommitted provider spawn cleanup failed",
                    serde_json::json!({"operation": "spawn_rollback", "provider_run_id": self.run_id, "error": error.to_string()}),
                );
            }
        }
    }
}

impl<'a> ProviderLaunchProcessRuntime<'a> {
    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self { app }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_for_launch(&mut self, run: &RuntimeProviderRun) -> Result<(), DaemonError> {
        self.spawn_for_launch_with_credentials(
            run,
            &crate::provider::ProviderCredentialEnvironment::default(),
        )
    }

    pub fn spawn_for_launch_with_credentials(
        &mut self,
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
    ) -> Result<(), DaemonError> {
        let store = self.app.providers.clone();
        store
            .with_current_live_launch(run, |current| {
                let launched = LaunchedProcess {
                    app: &mut *self.app,
                    run_id: current.id().to_string(),
                    committed: false,
                };
                Self::spawn_authorized_launch(&mut *launched.app, current, credentials)?;
                Ok(launched)
            })?
            .map(LaunchedProcess::commit)
            .ok_or_else(|| DaemonError::InvalidProviderRunState {
                provider_run_id: run.id().into(),
                state: store
                    .get_run(run.id())
                    .map(|run| run.state())
                    .unwrap_or(ProviderRunState::Ended),
                operation: "spawn current provider launch",
            })
    }

    fn spawn_authorized_launch(
        app: &mut DaemonApp,
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
    ) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if crate::provider::take_provider_lifecycle_failure_for_test(
            run.id(),
            crate::provider::ProviderLifecycleFailureStage::Spawn,
        ) {
            return Err(DaemonError::PtySpawn {
                provider_run_id: run.id().to_string(),
                message: "injected provider restart spawn failure".to_string(),
            });
        }
        #[cfg(any(test, feature = "test-support"))]
        if crate::provider::record_provider_credential_delivery_for_test(
            run.id(),
            "pty_spawn",
            credentials,
        ) {
            return Ok(());
        }
        if run.endpoint_mode() != AgentEndpointMode::Managed {
            return Ok(());
        }
        // The PTY records its process group for the stop's deadline exit as it starts.
        let spawn_gate = app.providers.spawn_gate();
        spawn_gate.start(|| app.pty.spawn_for_run_with_credentials(run, credentials))?;
        ProviderProcessTracker::new(app).register_managed_run(run)
    }

    pub fn remove_run(
        &mut self,
        provider_run_id: &str,
    ) -> Result<(bool, Option<String>), DaemonError> {
        remove_provider_pty_process(self.app, provider_run_id, None)
    }

    pub fn poll_exit(
        &mut self,
        provider_run_id: &str,
    ) -> Result<Option<ProviderProcessExit>, DaemonError> {
        poll_provider_run_process_exit(self.app, provider_run_id)
    }
}

pub struct ProviderProcessTracker<'a> {
    app: &'a mut DaemonApp,
}

impl<'a> ProviderProcessTracker<'a> {
    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self { app }
    }

    pub fn register_managed_run(&mut self, run: &RuntimeProviderRun) -> Result<(), DaemonError> {
        let process_key = self.app.pty.process_key(run.id())?;
        let pid = self.app.pty.process_id(run.id())?;
        let process_id = format!("managed:{}:{}", run.provider(), process_key);
        let identity = pid.and_then(|pid| {
            crate::runtime::kernel_access::process::inspect(pid)
                .ok()
                .map(|(identity, _)| identity)
        });
        run.launched_process().record(identity.clone());
        let mut tracking = self.app.provider_process_tracking.write();
        let entry = tracking
            .processes
            .entry(process_key.clone())
            .or_insert_with(|| TrackedProviderProcess {
                process_id: process_id.clone(),
                pid,
                identity,
                endpoint_identity: None,
                endpoint_mode: run.endpoint_mode(),
                process_label: run.process_label().to_string(),
                started_at_ms: run.started_at_ms(),
                owner_provider_run_ids: Vec::new(),
            });
        entry.pid = pid.or(entry.pid);
        if !entry.owner_provider_run_ids.iter().any(|id| id == run.id()) {
            entry.owner_provider_run_ids.push(run.id().to_string());
        }
        tracking
            .run_processes
            .insert(run.id().to_string(), process_key.clone());
        drop(tracking);
        crate::logging::info_with_fields(
            "daemon.provider_process_gc",
            "registered managed provider process",
            serde_json::json!({
                "pid": pid,
                "process_key": process_key,
                "provider_run_id": run.id(),
            }),
        );
        Ok(())
    }

    pub fn bind_endpoint_identity(
        tracking_store: &crate::app::ProviderProcessTrackingStore,
        run: &RuntimeProviderRun,
    ) {
        let mut tracking = tracking_store.write();
        let Some(key) = tracking.run_processes.get(run.id()).cloned() else {
            return;
        };
        let Some(process) = tracking.processes.get_mut(&key) else {
            return;
        };
        if process.endpoint_identity.is_none() {
            process.endpoint_identity = process
                .identity
                .as_ref()
                .zip(run.structured_endpoint())
                .and_then(|(launcher, endpoint)| {
                    crate::provider::endpoint_holder::capture(launcher, endpoint)
                });
        }
    }

    pub fn remove_run(&mut self, provider_run_id: &str) -> Result<bool, DaemonError> {
        self.remove_run_with_reaps(provider_run_id, None)
    }

    pub fn remove_run_with_reaps(
        &mut self,
        provider_run_id: &str,
        reaps: Option<&mut crate::pty::PtyShutdownReaps>,
    ) -> Result<bool, DaemonError> {
        let tracked_process_key = self
            .app
            .provider_process_tracking
            .read()
            .run_processes
            .get(provider_run_id)
            .cloned();
        let (removed, process_key) = remove_provider_pty_process(self.app, provider_run_id, reaps)?;
        // What the run's agent covered ends with the run, whether or not the run had a PTY.
        self.app
            .provider_process_tracking
            .write()
            .agent_covered
            .remove(provider_run_id);
        let process_key = tracked_process_key.or(process_key);
        let Some(process_key) = process_key else {
            return Ok(removed);
        };
        let mut tracking = self.app.provider_process_tracking.write();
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
        Ok(removed)
    }

    pub fn list(
        app: &DaemonApp,
        provider: Option<&str>,
    ) -> Result<Vec<ProviderProcessInfo>, DaemonError> {
        let processes = Self::snapshot(app);
        app.update_provider_process_projection(processes.clone());
        Ok(filter_provider_processes(processes, provider))
    }

    pub fn teardown_safe_processes(
        &mut self,
        provider: Option<&str>,
        force: bool,
    ) -> Result<Vec<ProviderProcessInfo>, DaemonError> {
        let safe_processes = Self::list(self.app, provider)?
            .into_iter()
            .filter(|process| {
                process.teardown_safe
                    || (force
                        && !process.teardown_blockers.iter().any(|blocker| {
                            blocker == "active prompt"
                                || blocker.starts_with("active workflow runs:")
                        }))
            })
            .collect::<Vec<_>>();
        for process in &safe_processes {
            let run_ids: Vec<String> = self
                .app
                .provider_process_tracking
                .read()
                .processes
                .values()
                .find(|tracked| tracked.process_id == process.process_id)
                .map(|tracked| tracked.owner_provider_run_ids.clone())
                .unwrap_or_else(|| process.owner_provider_run_ids.clone());
            for run_id in run_ids {
                let run = match self.app.providers.get_run(&run_id) {
                    Ok(run) => run,
                    Err(_) => continue,
                };
                if run.state() == ProviderRunState::Ended {
                    continue;
                }
                if let Ok(outcome) = self
                    .app
                    .providers
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    clear_active_provider_run_session_pointer(
                        self.app,
                        run.session_id(),
                        outcome.run().id(),
                    )?;
                    self.app.update_provider_run_projection(outcome.into_run());
                }
                let _ = self.remove_run(run.id());
            }
        }
        self.app
            .update_provider_process_projection(Self::snapshot(self.app));
        Ok(safe_processes)
    }

    /// Retirements a single-attempt teardown left pending (Room end, a manual teardown, a
    /// cancel whose finisher moved on) and managed provider processes whose runs all ended
    /// without retiring their PTY get one more attempt each, through their runs so tracking
    /// and state directories go with the process. Kernel maintenance calls it.
    pub fn finish_pending_retirements(&mut self) {
        let mut retired_any = false;
        for (process_key, runs) in Self::pending_retirements(self.app) {
            retired_any = true;
            if runs.is_empty() {
                if self
                    .app
                    .pty
                    .remove_process_by_key(&process_key, None)
                    .is_ok()
                {
                    let mut tracking = self.app.provider_process_tracking.write();
                    tracking.processes.remove(&process_key);
                    tracking.run_processes.retain(|_, key| key != &process_key);
                }
            } else {
                for run in runs {
                    let _ = self.remove_run(&run);
                }
            }
        }
        if retired_any {
            self.app
                .update_provider_process_projection(Self::snapshot(self.app));
        }
    }

    pub fn remove_remaining_provider_processes_for_shutdown(
        &mut self,
        offered_ptys: &[String],
        reaps: &mut crate::pty::PtyShutdownReaps,
    ) -> Result<(), DaemonError> {
        let mut first_error = None;
        for (process_key, retirement_requested, _) in self.app.pty.process_retirement_states() {
            let pty_runs = self.app.pty.process_run_ids(&process_key);
            let (tracked_present, tracked_runs) = {
                let tracking = self.app.provider_process_tracking.read();
                let tracked_present = tracking.processes.contains_key(&process_key);
                let tracked_runs = tracking
                    .run_processes
                    .iter()
                    .filter(|(_, key)| **key == process_key)
                    .map(|(run, _)| run.clone())
                    .collect::<Vec<_>>();
                (tracked_present, tracked_runs)
            };
            let all_runs = tracked_runs
                .iter()
                .chain(pty_runs.iter())
                .cloned()
                .collect::<BTreeSet<_>>();
            if all_runs
                .iter()
                .any(|run_id| offered_ptys.iter().any(|offered| offered == run_id))
            {
                continue;
            }
            let is_managed_provider = retirement_requested
                || tracked_present
                || !tracked_runs.is_empty()
                || pty_runs
                    .iter()
                    .any(|run_id| self.app.providers.get_run(run_id).is_ok());
            if !is_managed_provider {
                continue;
            }
            for run_id in &all_runs {
                if let Err(error) = self.remove_run_with_reaps(run_id, Some(reaps)) {
                    first_error.get_or_insert(error);
                }
            }
            if let Err(error) =
                self.app
                    .pty
                    .remove_process_by_key_with_reaps(&process_key, None, reaps)
            {
                first_error.get_or_insert(error);
            } else {
                let mut tracking = self.app.provider_process_tracking.write();
                tracking.processes.remove(&process_key);
                tracking.run_processes.retain(|_, key| key != &process_key);
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }

    pub fn pending_retirements(app: &DaemonApp) -> Vec<(String, Vec<String>)> {
        let mut pending = Vec::new();
        for (process_key, retirement_requested, stop_retiring) in
            app.pty.process_retirement_states()
        {
            let pty_runs = app.pty.process_run_ids(&process_key);
            let (tracked_present, tracked_runs) = {
                let tracking = app.provider_process_tracking.read();
                let tracked_present = tracking.processes.contains_key(&process_key);
                let tracked_runs = tracking
                    .run_processes
                    .iter()
                    .filter(|(_, key)| **key == process_key)
                    .map(|(run, _)| run.clone())
                    .collect::<Vec<_>>();
                (tracked_present, tracked_runs)
            };
            let all_runs = tracked_runs
                .iter()
                .chain(pty_runs.iter())
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if retirement_requested {
                // A Stop settlement keeps its retirement, and the run identity it ends, until the
                // run is ended without an active Cancelling prompt or is no longer its agent's
                // latest run (the finisher moved on).
                if stop_retiring
                    && pty_runs
                        .iter()
                        .any(|run| Self::stop_settlement_owns(app, run))
                {
                    continue;
                }
                pending.push((process_key, all_runs));
                continue;
            }
            let is_managed_provider = tracked_present
                || !tracked_runs.is_empty()
                || pty_runs
                    .iter()
                    .any(|run_id| app.providers.get_run(run_id).is_ok());
            if !is_managed_provider {
                continue;
            }
            let has_live_owner = all_runs.iter().any(|run_id| {
                app.providers
                    .get_run(run_id)
                    .is_ok_and(|run| run.state() != ProviderRunState::Ended)
            });
            if has_live_owner {
                continue;
            }
            // A Stop settlement can finish retiring an already-ended run's detached tool tree
            // while the agent's prompt is still Cancelling.
            if all_runs
                .iter()
                .any(|run_id| Self::stop_settlement_owns(app, run_id))
            {
                continue;
            }
            pending.push((process_key, all_runs));
        }
        pending
    }

    fn stop_settlement_owns(app: &DaemonApp, run_id: &str) -> bool {
        let Ok(run) = app.providers.get_run(run_id) else {
            return false;
        };
        let Some(agent_id) = run.agent_instance_id() else {
            return false;
        };
        if !app
            .providers
            .get_latest_run_for_agent(run.session_id(), agent_id)
            .is_some_and(|latest| latest.id() == run.id())
        {
            return false;
        }
        run.state() != ProviderRunState::Ended
            || Self::agent_has_cancelling_prompt(app, run.session_id(), agent_id)
    }

    fn agent_has_cancelling_prompt(app: &DaemonApp, session_id: &str, agent_id: &str) -> bool {
        app.sessions.get_session(session_id).is_ok_and(|session| {
            app.prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling)
        })
    }

    pub fn reap_idle_processes(
        &mut self,
        now_ms: u64,
        idle_ttl_ms: u64,
    ) -> Result<ProviderProcessReapSummary, DaemonError> {
        let mut summary = ProviderProcessReapSummary::default();
        self.finish_pending_retirements();
        let safe_processes = Self::snapshot(self.app)
            .into_iter()
            .filter(|process| {
                process.teardown_safe
                    || Self::idle_assistant_tracked_process_reapable(self.app, process)
            })
            .filter(|process| now_ms.saturating_sub(process.last_activity_at_ms) >= idle_ttl_ms)
            .collect::<Vec<_>>();

        for process in safe_processes {
            match self.reap_tracked_process(&process) {
                // Begun: a later sweep or kernel maintenance finishes a pending reap.
                Err(error) if !crate::pty::cleanup_retained_for_retry(&error) => return Err(error),
                _ => summary.tracked_processes_reaped += 1,
            }
        }

        summary.tracked_processes_reaped +=
            self.reap_idle_assistant_external_runs(now_ms, idle_ttl_ms)?;
        summary.idle_runs_parked = self.park_idle_provider_runs(now_ms, idle_ttl_ms)?;

        summary.orphan_processes_reaped =
            stop_processes_left_by_dead_kernels_for_store(&self.app.durable_state);

        self.app
            .update_provider_process_projection(Self::snapshot(self.app));
        Ok(summary)
    }

    /// An Assistant's thread stays attached whenever the home UI is open, so an unused pre-warmed
    /// or idle Assistant process must still retire once `provider_process_idle_ttl_ms` elapses.
    fn idle_assistant_tracked_process_reapable(
        app: &DaemonApp,
        process: &ProviderProcessInfo,
    ) -> bool {
        if !process.active_workflow_run_ids.is_empty()
            || process
                .teardown_blockers
                .iter()
                .any(|blocker| blocker == "active prompt")
            || process.owner_provider_run_ids.is_empty()
        {
            return false;
        }
        let mut checked_any = false;
        for run_id in &process.owner_provider_run_ids {
            let Ok(run) = app.providers.get_run(run_id) else {
                continue;
            };
            if run.state() == ProviderRunState::Ended {
                continue;
            }
            checked_any = true;
            if !Self::idle_assistant_run_reapable(app, &run) {
                return false;
            }
        }
        checked_any
    }

    fn idle_assistant_run_reapable(app: &DaemonApp, run: &RuntimeProviderRun) -> bool {
        if run.state() != ProviderRunState::Running {
            return false;
        }
        let Ok(session) = app.sessions.get_session(run.session_id()) else {
            return false;
        };
        if session.assistant().is_none() {
            return false;
        }
        if app.prompt_state_owner.has_any_active_prompt(&session) {
            return false;
        }
        if let Some(agent_id) = run.agent_instance_id() {
            if app
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
                .is_some()
            {
                return false;
            }
        }
        let has_active_workflow = session.workflow_runs().iter().any(|workflow_run| {
            !matches!(
                workflow_run.status(),
                crate::session::WorkflowRunStatus::Completed
                    | crate::session::WorkflowRunStatus::Failed
                    | crate::session::WorkflowRunStatus::Stopped
            )
        });
        if has_active_workflow {
            return false;
        }
        let has_background_calls = app
            .operational_history_store()
            .load_provider_tool_entries_for_run(run.session_id(), run.id())
            .is_ok_and(|entries| {
                !crate::app::live_running_background_calls(entries, &app.providers, run.id())
                    .is_empty()
            });
        !has_background_calls
    }

    fn reap_idle_assistant_external_runs(
        &mut self,
        now_ms: u64,
        idle_ttl_ms: u64,
    ) -> Result<usize, DaemonError> {
        let candidates = self
            .app
            .providers
            .list_runs()
            .into_iter()
            .filter(|run| run.endpoint_mode() == AgentEndpointMode::External)
            .filter(|run| now_ms.saturating_sub(run.last_activity_at_ms()) >= idle_ttl_ms)
            .filter(|run| Self::idle_assistant_run_reapable(self.app, run))
            .collect::<Vec<_>>();
        let mut reaped = 0usize;
        for run in candidates {
            let Ok(session) = self.app.sessions.get_session(run.session_id()) else {
                continue;
            };
            let providers = &self.app.providers;
            let Some(outcome) =
                self.app
                    .prompt_state_owner
                    .while_sessions_idle(&[session], || {
                        Ok(providers
                            .terminate_run_provider_only(run.session_id(), run.id())
                            .ok())
                    })?
            else {
                continue;
            };
            let Some(outcome) = outcome else {
                continue;
            };
            clear_active_provider_run_session_pointer(
                self.app,
                outcome.run().session_id(),
                outcome.run().id(),
            )?;
            self.app.update_provider_run_projection(outcome.into_run());
            reaped += 1;
        }
        Ok(reaped)
    }

    /// Parks idle structured provider CLI runs (e.g. resident `claude` processes)
    /// once they exceed `idle_ttl_ms` without active prompts or workflows, using
    /// `ProviderRunService::park_run_provider_only` so the next prompt resumes
    /// seamlessly with `--resume` and zero lost conversation state.
    fn park_idle_provider_runs(
        &mut self,
        now_ms: u64,
        idle_ttl_ms: u64,
    ) -> Result<usize, DaemonError> {
        let busy_runs: BTreeSet<String> = self
            .app
            .providers
            .run_actor_mailbox()
            .busy_runs()
            .into_iter()
            .collect();
        let candidates = self
            .app
            .providers
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.adapter_key() == "claude"
                    && run.client_interface().is_chariox()
                    && matches!(
                        run.state(),
                        ProviderRunState::Running | ProviderRunState::Parked
                    )
                    && !busy_runs.contains(run.id())
                    && now_ms.saturating_sub(run.last_activity_at_ms()) >= idle_ttl_ms
                    && self
                        .app
                        .providers
                        .claude_run_has_live_unparked_process(run.id())
            })
            .collect::<Vec<_>>();

        let mut parked_count = 0usize;
        for run in candidates {
            let Ok(session) = self.app.sessions.get_session(run.session_id()) else {
                continue;
            };
            let has_active_workflow = session.workflow_runs().iter().any(|wf| {
                !matches!(
                    wf.status(),
                    crate::session::WorkflowRunStatus::Completed
                        | crate::session::WorkflowRunStatus::Failed
                        | crate::session::WorkflowRunStatus::Stopped
                )
            });
            if has_active_workflow {
                continue;
            }
            let providers = &self.app.providers;
            let Some(parked_result) = self.app.prompt_state_owner.while_sessions_idle(
                std::slice::from_ref(&session),
                || {
                    let Ok(current) = providers.get_run(run.id()) else {
                        return Ok(None);
                    };
                    if !matches!(
                        current.state(),
                        ProviderRunState::Running | ProviderRunState::Parked
                    ) || providers
                        .run_actor_mailbox()
                        .busy_runs()
                        .iter()
                        .any(|id| id == current.id())
                    {
                        return Ok(None);
                    }
                    if !providers.park_idle_claude_process(&current) {
                        return Ok(None);
                    }
                    let outcome = if current.state() == ProviderRunState::Running {
                        match providers.park_run_provider_only(current.session_id(), current.id()) {
                            Ok(outcome) => Some(outcome),
                            Err(DaemonError::InvalidProviderRunState { .. }) => None,
                            Err(error) => return Err(error),
                        }
                    } else {
                        None
                    };
                    Ok(Some((current, outcome)))
                },
            )?
            else {
                continue;
            };
            let Some((parked_run, maybe_outcome)) = parked_result else {
                continue;
            };
            if let Some(outcome) = maybe_outcome {
                clear_active_provider_run_session_pointer(
                    self.app,
                    outcome.run().session_id(),
                    outcome.run().id(),
                )?;
                self.app.update_provider_run_projection(outcome.into_run());
            }
            parked_count += 1;
            crate::logging::info_with_fields(
                "daemon.provider_process_gc",
                "parked idle provider CLI process after idle TTL",
                serde_json::json!({
                    "provider_run_id": parked_run.id(),
                    "session_id": parked_run.session_id(),
                    "agent_id": parked_run.agent_instance_id(),
                    "provider": parked_run.provider(),
                    "idle_ttl_ms": idle_ttl_ms,
                }),
            );
        }
        Ok(parked_count)
    }

    pub fn reap_tracked_process(
        &mut self,
        process: &ProviderProcessInfo,
    ) -> Result<(), DaemonError> {
        let (process_key, run_ids, pid) = {
            let tracking = self.app.provider_process_tracking.read();
            let Some((process_key, tracked)) = tracking
                .processes
                .iter()
                .find(|(_, tracked)| tracked.process_id == process.process_id)
            else {
                return Ok(());
            };
            (
                process_key.clone(),
                tracked.owner_provider_run_ids.clone(),
                tracked.pid,
            )
        };

        let live_runs = run_ids
            .iter()
            .filter_map(|run_id| self.app.providers.get_run(run_id).ok())
            .filter(|run| run.state() != ProviderRunState::Ended)
            .collect::<Vec<_>>();
        let sessions = live_runs
            .iter()
            .filter_map(|run| self.app.sessions.get_session(run.session_id()).ok())
            .collect::<Vec<_>>();
        // The process looked idle when the sweep began; a prompt given to one
        // of its runs since then keeps it.
        let providers = &self.app.providers;
        let Some(ended) = self
            .app
            .prompt_state_owner
            .while_sessions_idle(&sessions, || {
                Ok(live_runs
                    .iter()
                    .filter_map(|run| {
                        providers
                            .terminate_run_provider_only(run.session_id(), run.id())
                            .ok()
                    })
                    .collect::<Vec<_>>())
            })?
        else {
            crate::logging::info_with_fields(
                "daemon.provider_process_gc",
                "kept idle managed provider process: a prompt became active",
                serde_json::json!({
                    "process_id": process.process_id,
                    "owner_provider_run_ids": run_ids,
                }),
            );
            return Ok(());
        };
        for outcome in ended {
            clear_active_provider_run_session_pointer(
                self.app,
                outcome.run().session_id(),
                outcome.run().id(),
            )?;
            self.app.update_provider_run_projection(outcome.into_run());
        }
        for run_id in &run_ids {
            let _ = self.remove_run(run_id);
        }

        let removed_by_key = self.app.pty.remove_process_by_key(&process_key, None)?;
        // A run whose first removal waited on the reap drops its tracking with the process.
        for run_id in &run_ids {
            let _ = self.remove_run(run_id);
        }
        if !removed_by_key {
            if let Some(pid) = pid {
                let _ = crate::runtime::process_health::terminate_process_tree(pid);
            }
            self.app
                .provider_process_tracking
                .write()
                .processes
                .remove(&process_key);
        }

        crate::logging::warn_with_fields(
            "daemon.provider_process_gc",
            "reaped idle managed provider process",
            serde_json::json!({
                "process_id": process.process_id,
                "pid": pid,
                "owner_provider_run_ids": run_ids,
            }),
        );

        Ok(())
    }

    fn snapshot(app: &DaemonApp) -> Vec<ProviderProcessInfo> {
        let mut processes = Vec::new();
        let tracking = app.provider_process_tracking.read();
        for tracked in tracking.processes.values() {
            let runs = tracked
                .owner_provider_run_ids
                .iter()
                .filter_map(|run_id| app.providers.get_run(run_id).ok())
                .filter(|run| run.state() != ProviderRunState::Ended)
                .collect::<Vec<_>>();
            if runs.is_empty() {
                continue;
            }
            let owner_session_ids = runs
                .iter()
                .map(|run| run.session_id().to_string())
                .collect::<BTreeSet<_>>();
            let attached_session_ids = owner_session_ids
                .iter()
                .filter(|session_id| {
                    !app.attachments
                        .list_session_attachment_ids(session_id)
                        .is_empty()
                })
                .cloned()
                .collect::<BTreeSet<_>>();
            let active_workflow_run_ids = owner_session_ids
                .iter()
                .flat_map(|session_id| {
                    app.sessions
                        .get_session(session_id)
                        .ok()
                        .map(|session| session.workflow_runs().to_vec())
                        .into_iter()
                        .flatten()
                        .filter(|run| {
                            !matches!(
                                run.status(),
                                crate::session::WorkflowRunStatus::Completed
                                    | crate::session::WorkflowRunStatus::Failed
                                    | crate::session::WorkflowRunStatus::Stopped
                            )
                        })
                        .map(|run| run.id().to_string())
                })
                .collect::<BTreeSet<_>>();
            let has_active_prompt = owner_session_ids.iter().any(|session_id| {
                app.sessions
                    .get_session(session_id)
                    .ok()
                    .is_some_and(|session| app.prompt_state_owner.has_any_active_prompt(&session))
            });
            let mut teardown_blockers = Vec::new();
            if !attached_session_ids.is_empty() {
                teardown_blockers.push(format!(
                    "attached sessions: {}",
                    attached_session_ids
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                ));
            }
            if has_active_prompt {
                teardown_blockers.push("active prompt".to_string());
            }
            if !active_workflow_run_ids.is_empty() {
                teardown_blockers.push(format!(
                    "active workflow runs: {}",
                    active_workflow_run_ids
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                ));
            }
            let teardown_safe = attached_session_ids.is_empty()
                && active_workflow_run_ids.is_empty()
                && !has_active_prompt;
            if let Some(mut process) = ProviderProcessInfo::from_runs(
                tracked.process_id.clone(),
                &runs,
                attached_session_ids,
                active_workflow_run_ids,
                teardown_safe,
                teardown_blockers,
            ) {
                process.pid = tracked.pid;
                process.resident_set_bytes = tracked
                    .pid
                    .and_then(crate::runtime::process_health::resident_set_bytes_for_pid);
                process.process_label = tracked.process_label.clone();
                process.endpoint_mode = tracked.endpoint_mode;
                process.started_at_ms = tracked.started_at_ms;
                processes.push(process);
            }
        }
        processes
    }
}

fn remove_provider_pty_process(
    app: &mut DaemonApp,
    provider_run_id: &str,
    mut reaps: Option<&mut crate::pty::PtyShutdownReaps>,
) -> Result<(bool, Option<String>), DaemonError> {
    let process_key = app.pty.process_key(provider_run_id).ok();
    let cleanup_root = app
        .providers
        .get_run(provider_run_id)
        .ok()
        .and_then(|run| claude_native_tui_cleanup_root(&run));
    let removed = app
        .pty
        .remove_process_with_reaps(provider_run_id, reaps.as_deref_mut())?;
    let process_still_running = process_key
        .as_deref()
        .is_some_and(|key| app.pty.has_process_key(key));
    if !process_still_running {
        if let Some(root) = cleanup_root {
            if let Some(reaps) = reaps {
                reaps.remove_state_dir_after_reap(root);
            } else {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }
    Ok((removed, process_key))
}

fn claude_native_tui_cleanup_root(run: &RuntimeProviderRun) -> Option<PathBuf> {
    if run.endpoint_mode() != AgentEndpointMode::Managed
        || !run.process_label().starts_with("claude:")
    {
        return None;
    }
    let events_file = PathBuf::from(run.pty_env().get("CHARIOX_CLAUDE_NATIVE_EVENTS")?);
    let root = events_file.parent()?;
    if root.parent() != Some(std::env::temp_dir().as_path())
        || !root
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.starts_with("chariox-claude-remote-native-"))
    {
        return None;
    }
    for key in [
        "CHARIOX_CLAUDE_NATIVE_CONTEXT",
        "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
        "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
        "CHARIOX_CLAUDE_USAGE_FILE",
    ] {
        if Path::new(run.pty_env().get(key)?).parent() != Some(root) {
            return None;
        }
    }
    Some(root.to_path_buf())
}

/// End the previous kernel's abandoned provider work before resuming interrupted turns.
pub fn stop_processes_left_by_dead_kernels() -> usize {
    dead_kernel_leftovers::stop()
}

/// End the previous kernel's abandoned provider work while sparing live commands
/// (`adopted_process` wakes in `starting` or `running`) whose PID and start time
/// match a saved wait, along with their own descendant trees.
pub fn stop_processes_left_by_dead_kernels_for_store(
    store: &crate::durable_state::DurableKernelStateStore,
) -> usize {
    let wakes = match store.agent_wakes(None, None) {
        Ok(wakes) => wakes,
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.provider_process_gc",
                "could not read armed wakes before reaping dead-kernel leftovers; skipping sweep",
                serde_json::json!({"error": error.to_string()}),
            );
            return 0;
        }
    };
    let preserved: Vec<(u32, u64)> = wakes
        .into_iter()
        .filter(|wake| {
            wake.kind == "adopted_process" && matches!(wake.state.as_str(), "starting" | "running")
        })
        .filter_map(|wake| {
            let pid = wake
                .detail
                .get("pid")
                .and_then(serde_json::Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok())?;
            let start_ticks = wake
                .detail
                .get("start_ticks")
                .and_then(serde_json::Value::as_u64)?;
            (pid > 1 && start_ticks > 0).then_some((pid, start_ticks))
        })
        .collect();
    dead_kernel_leftovers::stop_preserving(&preserved)
}

fn clear_active_provider_run_session_pointer(
    app: &mut DaemonApp,
    session_id: &str,
    provider_run_id: &str,
) -> Result<(), DaemonError> {
    if app
        .sessions
        .get_session(session_id)?
        .active_provider_run_id()
        == Some(provider_run_id)
    {
        app.sessions.set_active_provider_run(session_id, None)?;
    }
    Ok(())
}

fn filter_provider_processes(
    processes: Vec<ProviderProcessInfo>,
    provider: Option<&str>,
) -> Vec<ProviderProcessInfo> {
    let Some(provider) = provider else {
        return processes;
    };
    processes
        .into_iter()
        .filter(|process| process.provider == provider)
        .collect()
}

impl DaemonApp {
    pub fn list_provider_processes(
        &self,
        provider: Option<&str>,
    ) -> Result<Vec<ProviderProcessInfo>, DaemonError> {
        ProviderProcessTracker::list(self, provider)
    }

    pub fn teardown_provider_processes(
        &mut self,
        provider: Option<&str>,
        force: bool,
    ) -> Result<Vec<ProviderProcessInfo>, DaemonError> {
        ProviderProcessTracker::new(self).teardown_safe_processes(provider, force)
    }

    /// One kernel maintenance pass over the retirements still pending.
    pub fn finish_pending_provider_retirements(&mut self) {
        ProviderProcessTracker::new(self).finish_pending_retirements();
    }

    /// Whether a single-attempt removal left a provider process retiring or an ended
    /// provider run left a managed process without a live owner.
    #[cfg(any(test, feature = "test-support"))]
    pub fn provider_retirements_pending(&self) -> bool {
        !self.pty.retiring_process_keys().is_empty()
            || !ProviderProcessTracker::pending_retirements(self).is_empty()
    }

    pub fn reap_idle_provider_processes(
        &mut self,
        now_ms: u64,
        idle_ttl_ms: u64,
    ) -> Result<ProviderProcessReapSummary, DaemonError> {
        ProviderProcessTracker::new(self).reap_idle_processes(now_ms, idle_ttl_ms)
    }
}
