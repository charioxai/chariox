use crate::runtime::checked_lock::{CheckedMutex, CheckedMutexGuard};
use std::sync::Arc;

use crate::error::DaemonError;
use crate::prompt_assembly::PromptAssemblyMode;
use crate::provider::{
    FinishedProviderOutputPollJob, FinishedProviderPromptAbortJob, FinishedProviderPromptSubmitJob,
    LaunchProviderRequest, ProviderNativeInteractionBridge, ProviderPromptSignalBatch,
    ProviderRegistry, ProviderRunOperationLanes, ProviderRunTokenUsage, RuntimeProviderRun,
};
use crate::session::PromptAttachment;

use super::{
    ProviderProcessService, ProviderRunEndedOutcome, ProviderRunLivenessReconciliation,
    ProviderRunParkedOutcome, ProviderRunResumedOutcome, ProviderRunStartedOutcome,
    ProviderRuntimeBinding, ProviderSessionRunsTerminatedOutcome,
};

#[derive(Clone)]
pub struct ProviderProcessServiceStore {
    inner: Arc<CheckedMutex<ProviderProcessService>>,
    spawn_lanes: ProviderRunOperationLanes,
    agent_move_admission: Arc<CheckedMutex<Option<crate::agent_move::AgentMoveStore>>>,
    skill_prompt_bridge:
        Arc<CheckedMutex<Option<Arc<dyn crate::provider::skill_delivery::SkillPromptBridge>>>>,
    managed_admission_gate:
        Arc<CheckedMutex<Option<Arc<crate::runtime::state::ManagedKernelQuiescenceGate>>>>,
}

struct LaunchTicket {
    store: ProviderProcessServiceStore,
    key: Option<(String, String)>,
}

impl Drop for LaunchTicket {
    fn drop(&mut self) {
        if let Some(key) = &self.key {
            self.store.write().launching.remove(key);
        }
    }
}

impl std::fmt::Debug for ProviderProcessServiceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderProcessServiceStore")
            .finish_non_exhaustive()
    }
}

impl ProviderProcessServiceStore {
    pub fn new(service: ProviderProcessService) -> Self {
        Self {
            inner: Arc::new(CheckedMutex::new("provider_service", service)),
            spawn_lanes: Default::default(),
            agent_move_admission: Arc::new(CheckedMutex::new("provider_move_admission", None)),
            skill_prompt_bridge: Arc::new(CheckedMutex::new("provider_skill_prompt_bridge", None)),
            managed_admission_gate: Arc::new(CheckedMutex::new("provider_managed_admission", None)),
        }
    }

    pub(crate) fn set_agent_move_admission(&self, store: crate::agent_move::AgentMoveStore) {
        *self
            .agent_move_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(store);
    }

    fn with_agent_move_admission<T>(
        &self,
        session: &str,
        agent: Option<&str>,
        preparation: Option<&str>,
        action: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let store = self
            .agent_move_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match store {
            Some(store) => store.with_admission(session, agent, preparation, action),
            None => action(),
        }
    }

    pub(crate) fn set_skill_prompt_bridge(
        &self,
        bridge: Arc<dyn crate::provider::skill_delivery::SkillPromptBridge>,
    ) {
        *self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bridge);
    }

    pub(crate) fn set_managed_kernel_admission_gate(
        &self,
        gate: Option<Arc<crate::runtime::state::ManagedKernelQuiescenceGate>>,
    ) {
        *self
            .managed_admission_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = gate;
    }

    fn with_managed_admission<T>(
        &self,
        action: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let gate = self
            .managed_admission_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match gate {
            Some(gate) => gate.with_open_admission(action),
            None => action(),
        }
    }

    /// Runs a synchronous admission commit only while the shared managed-kernel
    /// gate is open. `None` means the gate is fenced or could not be restored;
    /// callers can leave durable queued work pending and retry after release.
    pub(crate) fn with_managed_admission_if_open<T>(
        &self,
        action: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<Option<T>, DaemonError> {
        let gate = self
            .managed_admission_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match gate {
            Some(gate) => {
                let Ok(_admission) = gate.admission_guard() else {
                    return Ok(None);
                };
                action().map(Some)
            }
            None => action().map(Some),
        }
    }

    #[track_caller]
    pub fn read(&self) -> CheckedMutexGuard<'_, ProviderProcessService> {
        self.inner.lock().expect("provider service mutex poisoned")
    }

    #[track_caller]
    pub fn write(&self) -> CheckedMutexGuard<'_, ProviderProcessService> {
        self.inner.lock().expect("provider service mutex poisoned")
    }

    pub fn registry(&self) -> ProviderRegistry {
        *self.read().registry()
    }

    pub(crate) fn run_operation_lanes(&self) -> ProviderRunOperationLanes {
        self.read().run_operation_lanes()
    }

    pub(crate) fn set_native_interaction_bridge(
        &self,
        bridge: Arc<dyn ProviderNativeInteractionBridge>,
    ) {
        self.read().set_native_interaction_bridge(bridge);
    }

    pub(crate) fn native_interaction_bridge(
        &self,
    ) -> Option<Arc<dyn ProviderNativeInteractionBridge>> {
        self.read().native_interaction_bridge()
    }

    pub(crate) fn output_ready_signal(
        &self,
    ) -> crate::provider::output_ready::ProviderOutputReadySignal {
        self.read().output_ready_signal()
    }

    pub(crate) fn run_actor_completion_signal(
        &self,
    ) -> crate::provider::ProviderRunActorCompletionSignal {
        self.read().run_actor_completion_signal()
    }

    /// Claude runs (all, or `only` that one) whose process ended while idle,
    /// each with whether it ended before it took any turn.
    pub(crate) fn claude_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<(String, bool)> {
        self.read().claude_runs_exited_while_idle(only)
    }

    pub(crate) fn run_actor_mailbox(&self) -> crate::provider::ProviderRunActorMailbox {
        self.read().run_actor_mailbox()
    }

    pub(crate) fn claude_run_has_live_unparked_process(&self, run_id: &str) -> bool {
        self.read().claude_run_has_live_unparked_process(run_id)
    }

    pub(crate) fn park_idle_claude_process(&self, run: &RuntimeProviderRun) -> bool {
        self.read().park_idle_claude_process(run)
    }

    /// A per-run execution permit orders credential-bearing spawn against retirement.
    /// The lane map and STORE are released before any process or filesystem work.
    fn acquire_spawn_permit(
        &self,
        run_id: &str,
    ) -> Result<crate::provider::ProviderRunOperationPermit, DaemonError> {
        let _watch =
            crate::runtime::stall_watchdog::watch("provider.spawn", "wait_execution_permit");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(permit) = self.spawn_lanes.try_acquire(run_id) {
                return Ok(permit);
            }
            if std::time::Instant::now() >= deadline {
                return Err(DaemonError::LocalTransport {
                    operation: "provider_spawn_admission",
                    message: "provider spawn is still in progress; retry the operation".into(),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// An agent has one program at a time: a new one starts only once the last one, whose run is
    /// already marked ended, has really stopped.
    fn wait_for_the_last_program_of(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let _watch = crate::runtime::stall_watchdog::watch("provider.spawn", "wait_last_program");
        // A program that hangs is given up after about 25 s.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self
            .read()
            .agent_has_a_stopping_program(session_id, agent_id)
        {
            if std::time::Instant::now() >= deadline {
                return Err(DaemonError::LocalTransport {
                    operation: "start_provider_run",
                    message: "the agent's last program has not stopped yet; retry".into(),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    fn current_live_launch_snapshot(
        &self,
        expected: &RuntimeProviderRun,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        let service = self.read();
        let current = service.get_run(expected.id())?;
        // Native and leased workflow launches can coexist with an older run
        // during handoff. Agent selection ranks Running above Starting, so it
        // cannot decide whether this specific run is still allowed to spawn.
        if !matches!(
            expected.state(),
            crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running
        ) || current.state() != expected.state()
            || current.started_at_ms() != expected.started_at_ms()
            || current.agent_instance_id() != expected.agent_instance_id()
        {
            return Ok(None);
        }
        Ok(Some(current))
    }

    pub(crate) fn with_current_live_launch<T>(
        &self,
        expected: &RuntimeProviderRun,
        action: impl FnOnce(&RuntimeProviderRun) -> Result<T, DaemonError>,
    ) -> Result<Option<T>, DaemonError> {
        let _session = self.acquire_spawn_permit(&format!("session:{}", expected.session_id()))?;
        let _spawn = self.acquire_spawn_permit(expected.id())?;
        let Some(current) = self.current_live_launch_snapshot(expected)? else {
            return Ok(None);
        };
        let result = action(&current)?;
        if self.current_live_launch_snapshot(expected)?.is_none() {
            // A caller-provided process guard rolls back before the execution
            // permits are released, so retirement cannot miss a late attachment.
            drop(result);
            return Ok(None);
        }
        Ok(Some(result))
    }

    pub(crate) fn finish_current_launch(
        &self,
        expected: &RuntimeProviderRun,
        binding: Option<ProviderRuntimeBinding>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let mut service = self.write();
        let current = service.get_run(expected.id())?;
        if current.state() != crate::provider::ProviderRunState::Starting
            || current.started_at_ms() != expected.started_at_ms()
            || expected.agent_instance_id().is_some_and(|agent| {
                service
                    .get_run_for_agent(expected.session_id(), agent)
                    .is_none_or(|run| run.id() != expected.id())
            })
        {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: expected.id().into(),
                state: current.state(),
                operation: "finish current provider launch",
            });
        }
        if let Some(binding) = binding {
            service.apply_runtime_binding(expected.id(), binding)?;
        }
        service.mark_run_running(expected.id())
    }

    pub fn export_native_checkpoint(
        &self,
        run_id: &str,
    ) -> Result<crate::provider::ProviderNativeCheckpoint, DaemonError> {
        let run = {
            let service = self.read();
            let run = service.get_run(run_id)?;
            if service.structured_prompt_io_in_flight(run_id)
                || service.structured_runtime_state_bound(run_id)
            {
                return Err(
                    crate::provider::NativeCheckpointFailure::NotQuiescent.into_daemon_error()
                );
            }
            run
        };
        crate::provider::ProviderNativeCheckpoint::export(&run)
            .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)
    }

    pub fn get_run(&self, run_id: &str) -> Result<RuntimeProviderRun, DaemonError> {
        self.read().get_run(run_id)
    }

    /// Presentation may use its last published projection while credential-bearing
    /// launch holds the authority mutex. Admission and run mutation must keep using
    /// the blocking authority reads.
    pub(crate) fn try_get_run_for_projection(&self, run_id: &str) -> Option<RuntimeProviderRun> {
        match self.inner.try_lock() {
            Ok(service) => service.get_run(run_id).ok(),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("provider service mutex poisoned"),
        }
    }

    pub(crate) fn try_get_agent_run_for_projection(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<RuntimeProviderRun> {
        match self.inner.try_lock() {
            Ok(service) => service.get_run_for_agent(session_id, agent_id),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("provider service mutex poisoned"),
        }
    }

    #[doc(hidden)]
    pub fn structured_runtime_state_bound_for_tests(&self, provider_run_id: &str) -> bool {
        self.read()
            .structured_runtime_state_bound_for_tests(provider_run_id)
    }

    pub(crate) fn start_run_provider_only(
        &self,
        request: LaunchProviderRequest,
    ) -> Result<ProviderRunStartedOutcome, DaemonError> {
        let session = request.session_id.clone();
        let agent = request.agent_id.clone();
        let preparation = request.agent_move_preparation.clone();
        let (registry, run_id, previous, session_epoch) = self.with_managed_admission(|| {
            self.with_agent_move_admission(
                &session,
                agent.as_deref(),
                preparation.as_deref(),
                || {
                    let mut service = self.write();
                    if let Some(agent) = &agent {
                        if !service.launching.insert((session.clone(), agent.clone())) {
                            return Err(DaemonError::LocalTransport {
                                operation: "start_provider_run",
                                message:
                                    "provider launch for this agent is already in progress; retry"
                                        .into(),
                            });
                        }
                    }
                    let previous = agent
                        .as_deref()
                        .and_then(|agent| service.get_run_for_agent(&session, agent))
                        .map(|run| run.id().to_string());
                    Ok((
                        service.registry,
                        service.next_run_id(),
                        previous,
                        service
                            .session_retirement_epochs
                            .get(&session)
                            .copied()
                            .unwrap_or(0),
                    ))
                },
            )
        })?;
        let _ticket = LaunchTicket {
            store: self.clone(),
            key: agent.as_ref().map(|agent| (session.clone(), agent.clone())),
        };
        if let Some(agent) = &agent {
            self.wait_for_the_last_program_of(&session, agent)?;
        }
        // Neither STORE nor an admission registry spans planning or connect.
        let outcome = ProviderProcessService::prepare_run_provider_only(registry, run_id, request)?;
        let _session_spawn = self.acquire_spawn_permit(&format!("session:{session}"))?;
        let _previous_spawn = previous
            .as_deref()
            .map(|run_id| self.acquire_spawn_permit(run_id))
            .transpose()?;
        self.with_managed_admission(|| {
            self.with_agent_move_admission(
                &session,
                agent.as_deref(),
                preparation.as_deref(),
                || {
                    let mut service = self.write();
                    let current = agent
                        .as_deref()
                        .and_then(|agent| service.get_run_for_agent(&session, agent))
                        .map(|run| run.id().to_string());
                    if current != previous
                        || service
                            .session_retirement_epochs
                            .get(&session)
                            .copied()
                            .unwrap_or(0)
                            != session_epoch
                    {
                        return Err(DaemonError::LocalTransport {
                            operation: "commit_provider_launch",
                            message: "agent provider run changed during launch planning; retry"
                                .into(),
                        });
                    }
                    service.commit_prepared_run(outcome)
                },
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn launch_run_detached(
        &self,
        request: LaunchProviderRequest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let outcome = self.start_run_provider_only(request)?;
        self.write().mark_run_running(outcome.run().id())
    }

    #[doc(hidden)]
    pub fn park_run_provider_only(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<ProviderRunParkedOutcome, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        self.write().park_run_provider_only(session_id, run_id)
    }

    #[doc(hidden)]
    pub fn resume_run_provider_only(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<ProviderRunResumedOutcome, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        self.with_managed_admission(|| {
            let run = self.read().get_run(run_id)?;
            self.with_agent_move_admission(session_id, run.agent_instance_id(), None, || {
                self.write().resume_run_provider_only(session_id, run_id)
            })
        })
    }

    pub fn resume_run_detached(&self, run_id: &str) -> Result<RuntimeProviderRun, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        self.with_managed_admission(|| {
            let run = self.read().get_run(run_id)?;
            self.with_agent_move_admission(run.session_id(), run.agent_instance_id(), None, || {
                self.write().resume_run_detached(run_id)
            })
        })
    }

    pub(crate) fn terminate_run_provider_only(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<ProviderRunEndedOutcome, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        // The lock ends with this statement: a program that hangs holds up nobody else.
        let ending = self
            .write()
            .terminate_run_provider_only(session_id, run_id)?;
        Ok(ending.finish())
    }

    pub(crate) fn retire_run_before_prompt_write(
        &self,
        session_id: &str,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        let mut service = self.write();
        let ending = service.terminate_run_provider_only(session_id, run_id)?;
        service
            .get_run_mut(run_id)?
            .preserve_unwritten_prompt(prompt_id);
        let run = service.get_run(run_id)?;
        drop(service);
        ending.finish();
        Ok(run)
    }

    pub(crate) fn run_ids_for_session(&self, session_id: &str) -> Vec<String> {
        self.read()
            .runs
            .values()
            .filter(|run| run.session_id() == session_id)
            .map(|run| run.id().to_owned())
            .collect()
    }

    pub(crate) fn run_owners_for_session(&self, session_id: &str) -> Vec<(String, String)> {
        self.read()
            .runs
            .values()
            .filter_map(|run| {
                if run.session_id() != session_id {
                    return None;
                }
                Some((run.agent_instance_id()?.to_owned(), run.id().to_owned()))
            })
            .collect()
    }

    pub(crate) fn observed_run_owners_for_session(
        &self,
        session_id: &str,
        observed_keys: &[String],
    ) -> Vec<(String, String)> {
        let service = self.read();
        observed_keys
            .iter()
            .filter_map(|key| {
                let run = service.runs.get(key)?;
                if run.session_id() != session_id {
                    return None;
                }
                Some((run.agent_instance_id()?.to_owned(), key.clone()))
            })
            .collect()
    }

    /// Non-blocking run-owner lookup for wake-scheduler projections: returns `None`
    /// while a slow provider operation holds the authority mutex.
    pub(crate) fn try_observed_run_owners_for_session(
        &self,
        session_id: &str,
        observed_keys: &[String],
    ) -> Option<Vec<(String, String)>> {
        match self.inner.try_lock() {
            Ok(service) => Some(
                observed_keys
                    .iter()
                    .filter_map(|key| {
                        let run = service.runs.get(key)?;
                        if run.session_id() != session_id {
                            return None;
                        }
                        Some((run.agent_instance_id()?.to_owned(), key.clone()))
                    })
                    .collect(),
            ),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("provider service mutex poisoned"),
        }
    }

    pub fn list_runs(&self) -> Vec<RuntimeProviderRun> {
        self.read().list_runs()
    }

    pub fn get_run_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<RuntimeProviderRun> {
        self.read().get_run_for_agent(session_id, agent_id)
    }

    pub fn get_tool_run_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<RuntimeProviderRun> {
        self.read().get_tool_run_for_agent(session_id, agent_id)
    }

    pub fn get_latest_run_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<RuntimeProviderRun> {
        self.read().get_latest_run_for_agent(session_id, agent_id)
    }

    /// An unbound prompt waits for its agent's newest run, so a run that a
    /// later one has replaced cannot hold it.
    pub(crate) fn agent_started_a_later_run(&self, run: &RuntimeProviderRun) -> bool {
        self.read().runs.values().any(|other| {
            other.session_id() == run.session_id()
                && other.agent_instance_id() == run.agent_instance_id()
                && other.start_order() > run.start_order()
        })
    }

    pub fn get_session_run_for_provider(
        &self,
        session_id: &str,
        provider: &str,
    ) -> Option<RuntimeProviderRun> {
        self.read()
            .get_session_run_for_provider(session_id, provider)
    }

    pub fn get_run_by_runtime_mcp_auth_token(
        &self,
        auth_token: &str,
    ) -> Option<RuntimeProviderRun> {
        self.read().get_run_by_runtime_mcp_auth_token(auth_token)
    }

    pub fn get_runs_by_runtime_mcp_auth_token(&self, auth_token: &str) -> Vec<RuntimeProviderRun> {
        self.read().get_runs_by_runtime_mcp_auth_token(auth_token)
    }

    pub(crate) fn any_output_poll_in_flight(&self) -> bool {
        self.read().any_output_poll_in_flight()
    }

    pub(crate) fn structured_prompt_io_in_flight(&self, provider_run_id: &str) -> bool {
        self.read().structured_prompt_io_in_flight(provider_run_id)
    }

    /// Admission for provider work on `provider_run_id` that the caller registers next, after
    /// provider calls of its own: see `ProviderRunActorMailbox::reserve_provider_work`.
    pub(crate) fn reserve_provider_work(
        &self,
        provider_run_id: &str,
    ) -> Result<crate::provider::run_actor::ReservedProviderWork, &'static str> {
        self.read().reserve_provider_work(provider_run_id)
    }

    pub fn record_run_activity(&self, run_id: &str) -> Result<(), DaemonError> {
        self.write().record_run_activity(run_id)
    }

    pub fn record_run_output(&self, run_id: &str) -> Result<(), DaemonError> {
        self.write().record_run_output(run_id)
    }

    pub(crate) fn mark_run_running(&self, run_id: &str) -> Result<RuntimeProviderRun, DaemonError> {
        self.write().mark_run_running(run_id)
    }

    pub(crate) fn adapter_supports_turn_scoped_execution_config(&self, adapter_key: &str) -> bool {
        self.read()
            .adapter_supports_turn_scoped_execution_config(adapter_key)
    }

    pub(crate) fn adapter_resumes_conversation_in_new_process(&self, adapter_key: &str) -> bool {
        self.read()
            .adapter_resumes_conversation_in_new_process(adapter_key)
    }

    pub(crate) fn mark_run_settings_stale(
        &self,
        run_id: &str,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write().mark_run_settings_stale(run_id)
    }

    pub(crate) fn mark_agent_runs_settings_stale(&self, session_id: &str, agent_id: &str) {
        self.write()
            .mark_agent_runs_settings_stale(session_id, agent_id);
    }

    pub(crate) fn update_run_execution_config(
        &self,
        run_id: &str,
        execution_mode: crate::provider::AgentExecutionMode,
        permission_level: crate::provider::AgentPermissionLevel,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .update_run_execution_config(run_id, execution_mode, permission_level)
    }

    pub(crate) fn mark_run_ended_provider_only(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<ProviderRunEndedOutcome, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        self.write()
            .mark_run_ended_provider_only(session_id, run_id)
    }

    pub(crate) fn update_run_remote_extension_manifest(
        &self,
        run_id: &str,
        manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .update_run_remote_extension_manifest(run_id, manifest)
    }

    pub(crate) fn observe_runtime_tool_catalog(
        &self,
        run_id: &str,
        expected_hash: &str,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        self.write()
            .observe_runtime_tool_catalog(run_id, expected_hash)
    }

    pub(crate) fn compare_update_run_remote_extension_manifest(
        &self,
        run_id: &str,
        expected_revision: u64,
        manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<Option<RuntimeProviderRun>, DaemonError> {
        self.write().compare_update_run_remote_extension_manifest(
            run_id,
            expected_revision,
            manifest,
        )
    }

    pub(crate) fn enable_workflow_tools(
        &self,
        run_id: &str,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write().enable_workflow_tools(run_id)
    }

    pub(crate) fn clear_pty_target(&self, run_id: &str) -> Result<RuntimeProviderRun, DaemonError> {
        self.write().clear_pty_target(run_id)
    }

    pub(crate) fn mark_workflow_fresh_context(
        &self,
        run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .mark_workflow_fresh_context(run_id, workflow_node_run_id)
    }

    pub(crate) fn apply_deferred_project_environment(
        &self,
        run_id: &str,
        revision: String,
        missing_inputs_json: Option<String>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .apply_deferred_project_environment(run_id, revision, missing_inputs_json)
    }

    pub(crate) fn reconcile_run_liveness_provider_only(
        &self,
        session_id: &str,
        run_id: &str,
        process_running: Option<bool>,
    ) -> Result<ProviderRunLivenessReconciliation, DaemonError> {
        let _spawn = self.acquire_spawn_permit(run_id)?;
        self.write()
            .reconcile_run_liveness_provider_only(session_id, run_id, process_running)
    }

    /// From here on no provider run or process starts, so the stop's own
    /// termination of the committed runs, or its deadline exit, ends every
    /// provider process this kernel launched. Waits for a start in progress.
    pub(crate) fn stop_launches_for_shutdown(&self) {
        let gate = self.spawn_gate();
        gate.close();
    }

    /// Every provider process start of this kernel goes through it.
    pub(crate) fn spawn_gate(&self) -> crate::provider::ProviderSpawnGate {
        self.read().spawn_gate.clone()
    }

    pub(crate) fn terminate_session_runs_provider_only(
        &self,
        session_id: &str,
        ending: crate::provider::RunEnding,
    ) -> Result<ProviderSessionRunsTerminatedOutcome, DaemonError> {
        let _session = self.acquire_spawn_permit(&format!("session:{session_id}"))?;
        let mut ids = self
            .read()
            .list_runs()
            .into_iter()
            .filter(|run| run.session_id() == session_id)
            .map(|run| run.id().to_string())
            .collect::<Vec<_>>();
        ids.sort();
        let _spawns = ids
            .iter()
            .map(|id| self.acquire_spawn_permit(id))
            .collect::<Result<Vec<_>, _>>()?;
        let ending = self
            .write()
            .terminate_session_runs_provider_only(session_id, ending)?;
        Ok(ending.finish())
    }

    pub fn initialize_runtime(&self, run: &RuntimeProviderRun) -> Result<(), DaemonError> {
        self.initialize_runtime_with_credentials(
            run,
            &crate::provider::ProviderCredentialEnvironment::default(),
        )
    }

    pub(crate) fn initialize_runtime_with_credentials(
        &self,
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
    ) -> Result<(), DaemonError> {
        if let Some(binding) = self.initialize_runtime_binding_with_credentials(run, credentials)? {
            self.write().apply_runtime_binding(run.id(), binding)?;
        }
        Ok(())
    }

    /// A structured provider's child (Claude's `-p` process) starts here, outside
    /// the run's retirement, which never sees it: it starts only through the
    /// spawn gate, so none starts once the kernel stops.
    pub(crate) fn initialize_runtime_binding_with_credentials(
        &self,
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
    ) -> Result<Option<ProviderRuntimeBinding>, DaemonError> {
        let gate = self.spawn_gate();
        gate.refuse_if_closed()?;
        ProviderProcessService::initialize_runtime_binding_with_credentials(run, credentials, &gate)
    }
    pub(crate) fn apply_runtime_binding(
        &self,
        run_id: &str,
        binding: ProviderRuntimeBinding,
    ) -> Result<(), DaemonError> {
        self.write().apply_runtime_binding(run_id, binding)
    }

    pub(crate) fn run_uses_structured_prompt_io(&self, run: &RuntimeProviderRun) -> bool {
        self.read().run_uses_structured_prompt_io(run)
    }

    pub fn enqueue_run_selection_sync(&self, provider_run_id: &str) -> Result<(), DaemonError> {
        self.write().enqueue_run_selection_sync(provider_run_id)
    }

    pub(crate) fn update_run_selection(
        &self,
        provider_run_id: &str,
        model: Option<String>,
        variant: Option<String>,
        clear_variant: bool,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .update_run_selection(provider_run_id, model, variant, clear_variant)
    }

    pub(crate) fn record_observed_usage(
        &self,
        provider_run_id: &str,
        usage: ProviderRunTokenUsage,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write().record_observed_usage(provider_run_id, usage)
    }

    pub(crate) fn apply_finished_provider_run_selection_sync_jobs(&self) {
        self.write()
            .apply_finished_provider_run_selection_sync_jobs()
    }

    pub fn clear_runtime(&self, provider_run_id: &str) {
        self.write().clear_runtime(provider_run_id)
    }

    pub(crate) fn prepare_skill_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        origin_prompt_id: &str,
        run: &RuntimeProviderRun,
        mut envelope: crate::prompt_assembly::PromptEnvelope,
    ) -> Result<crate::prompt_assembly::PromptEnvelope, DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(bridge) = bridge {
            if let Some(delivery) = bridge.prepare(
                run,
                session_id,
                agent_id,
                prompt_id,
                origin_prompt_id,
                &envelope,
            )? {
                envelope = envelope.with_skill_delivery(delivery);
            }
        }
        Ok(envelope)
    }

    pub(crate) fn capture_claude_prompt_abort(
        &self,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.read().close_prompt_abort_output_admission(run_id);
        let processes = self.read().claude_owned_processes(run_id);
        for process in processes {
            process
                .capture_prompt_abort()
                .map_err(|error| DaemonError::PtyCleanup {
                    provider_run_id: run_id.into(),
                    message: error.to_string(),
                })?;
            process.set_prompt_abort_context(Some(prompt_id));
        }
        Ok(())
    }

    pub(crate) fn close_prompt_abort_output_admission(&self, run_id: &str) {
        self.read().close_prompt_abort_output_admission(run_id);
    }

    pub(crate) fn queue_cancelled_claude_output(
        &self,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.read().queue_cancelled_claude_output(run_id, prompt_id)
    }

    pub(crate) fn settle_claude_prompt_abort(
        &self,
        run_id: &str,
        force_retirement: bool,
    ) -> Result<Option<bool>, DaemonError> {
        let processes = self.read().claude_owned_processes(run_id);
        let mut retired = None;
        for process in processes {
            let result = process
                .settle_prompt_abort(force_retirement)
                .map_err(|error| DaemonError::PtyCleanup {
                    provider_run_id: run_id.into(),
                    message: error.to_string(),
                })?;
            retired = Some(retired.unwrap_or(false) || result);
        }
        Ok(retired)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing enqueue_structured_prompt_submit operation signature and explicit context arguments"
    )]
    pub(crate) fn enqueue_structured_prompt_submit(
        &self,
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        origin_prompt_id: &str,
        run: &RuntimeProviderRun,
        prompt: &str,
        hidden_system_context: &str,
        attachments: &[PromptAttachment],
        mode: PromptAssemblyMode,
        private_assessment_evidence: Option<crate::prompt_assembly::AssessmentEvidence>,
        steering: bool,
        render_handoff: Option<&crate::provider::switch_turn::RenderHandoff<'_>>,
    ) -> Result<
        tokio::sync::oneshot::Receiver<crate::provider::ProviderPromptSubmitReceipt>,
        DaemonError,
    > {
        let envelope = super::prompt_envelope::assemble(
            run,
            prompt,
            hidden_system_context,
            attachments,
            mode,
            private_assessment_evidence,
            steering,
            origin_prompt_id,
        )?;
        let envelope = if let Some(render_handoff) = render_handoff {
            let (mut envelope, handoff) = self.prepare_switch_skill_prompt(
                run,
                &prompt_id,
                origin_prompt_id,
                envelope,
                false,
                render_handoff,
            )?;
            if let Some(handoff) = handoff {
                envelope.visible_user_prompt = crate::provider::encode_account_handoff(
                    &handoff.text,
                    &envelope.visible_user_prompt,
                );
            }
            envelope
        } else {
            self.prepare_skill_prompt(
                &session_id,
                &agent_id,
                &prompt_id,
                origin_prompt_id,
                run,
                envelope,
            )?
        };
        let move_session = session_id.clone();
        let move_agent = agent_id.clone();
        self.with_agent_move_admission(&move_session, Some(&move_agent), None, || {
            self.write().enqueue_structured_prompt_submit(
                session_id,
                provider_run_id,
                agent_id,
                prompt_id,
                run,
                envelope,
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn run_structured_utility_prompt(
        &self,
        run: &RuntimeProviderRun,
        visible_user_prompt: &str,
        hidden_system_context: &str,
        timeout: std::time::Duration,
        policy: super::super::ProviderUtilityExecutionPolicy,
    ) -> Result<String, DaemonError> {
        self.run_structured_utility_prompt_with_admission(
            run,
            visible_user_prompt,
            hidden_system_context,
            timeout,
            policy,
            None,
            None,
        )
    }

    /// `stop` ends a fresh metadata child only; a utility on the run's own conversation runs to its end.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_structured_utility_prompt_with_admission(
        &self,
        run: &RuntimeProviderRun,
        visible_user_prompt: &str,
        hidden_system_context: &str,
        timeout: std::time::Duration,
        policy: super::super::ProviderUtilityExecutionPolicy,
        admission: Option<crate::provider::ProviderUtilityAdmission>,
        stop: Option<crate::provider::UtilityStop>,
    ) -> Result<String, DaemonError> {
        let response_rx = self.write().enqueue_structured_utility_prompt(
            run,
            visible_user_prompt,
            hidden_system_context,
            timeout,
            policy,
            admission,
            stop,
        )?;
        response_rx
            .recv()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "run structured utility prompt",
                message: format!("provider run actor utility response failed: {error}"),
            })?
    }

    pub(crate) fn enqueue_structured_prompt_abort(
        &self,
        session_id: String,
        provider_run_id: String,
        prompt_id: String,
    ) -> Result<(), DaemonError> {
        self.write()
            .enqueue_structured_prompt_abort(session_id, provider_run_id, prompt_id)
    }

    pub(crate) fn publish_claude_plan(
        &self,
        run: RuntimeProviderRun,
        prompt_id: String,
        tool_use_id: Option<String>,
        plan: String,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, DaemonError> {
        self.read()
            .publish_claude_plan(run, prompt_id, tool_use_id, plan)
    }

    pub(crate) fn structured_submit_epoch(&self) -> u64 {
        self.read().structured_submit_epoch()
    }

    pub(crate) fn drain_finished_structured_prompt_submit_jobs(
        &self,
    ) -> Vec<FinishedProviderPromptSubmitJob> {
        self.write().drain_finished_structured_prompt_submit_jobs()
    }

    #[cfg(test)]
    pub(crate) fn recorded_structured_submit_prompts(&self) -> Vec<(String, String, String)> {
        self.read().recorded_structured_submit_prompts()
    }

    pub(crate) fn schedule_finished_structured_prompt_submit_retry(
        &self,
        finished: FinishedProviderPromptSubmitJob,
    ) {
        self.write()
            .schedule_finished_structured_prompt_submit_retry(finished);
    }

    pub(crate) fn schedule_finished_structured_output_poll_retry(
        &self,
        finished: FinishedProviderOutputPollJob,
    ) {
        self.write()
            .schedule_finished_structured_output_poll_retry(finished);
    }

    pub(crate) fn preview_structured_output_metadata(
        &self,
        provider_run_id: &str,
        batch: &ProviderPromptSignalBatch,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.read()
            .preview_structured_output_metadata(provider_run_id, batch)
    }

    #[cfg(test)]
    pub(crate) fn push_finished_structured_prompt_submit_for_test(
        &self,
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        result: Result<crate::provider::ProviderPromptSubmitAcknowledgement, DaemonError>,
    ) {
        self.write()
            .push_finished_structured_prompt_submit_for_test(
                session_id,
                provider_run_id,
                agent_id,
                prompt_id,
                result,
            );
    }

    #[cfg(test)]
    pub(crate) fn bind_opencode_runtime_for_test(
        &self,
        run_id: &str,
        endpoint: &str,
        session_id: &str,
    ) {
        self.write()
            .bind_opencode_runtime_for_test(run_id, endpoint, session_id);
    }

    /// Records the skills a provider-accepted prompt delivered. Only a retryable
    /// durable write fails here, so the delivery settlement retries it. Any other
    /// failure, such as a leased worker's home refusing or not answering the
    /// receipt, costs only the skills' Loaded mark: the prompt still becomes
    /// Delivered, so its output is read and its turn ends (row 787).
    pub(crate) fn acknowledge_skill_prompt_delivery(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(bridge) = bridge else {
            return Ok(());
        };
        let run = self.get_run(provider_run_id)?;
        match bridge.acknowledge_prompt(&run, session_id, agent_id, prompt_id) {
            Err(error) if crate::durable_state::is_retryable_durable_write_error(&error) => {
                Err(error)
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "skill delivery receipt was not recorded; the prompt is delivered",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt_id,
                        "provider_run_id": provider_run_id,
                        "error": error.to_string(),
                    }),
                );
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    pub(crate) fn acknowledge_skill_hook_delivery(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(bridge) = bridge {
            let run = self.get_run(provider_run_id)?;
            bridge.acknowledge_hook_context(&run, session_id, agent_id, prompt_id)?;
        }
        Ok(())
    }

    pub(crate) fn prepare_typed_leased_skills(
        &self,
        run: &RuntimeProviderRun,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        prompt: &crate::session::PromptQueueItem,
        lease_id: &str,
        names: Option<&crate::skill::leased_names::LeasedSkillNames>,
    ) -> Result<crate::provider::skill_delivery::ProviderSkillDelivery, DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "prepare native worker skills",
                message: "Skills startup is incomplete; reattach the native provider".into(),
            })?;
        bridge.prepare_typed_leased(run, context, prompt, lease_id, names)
    }

    pub(crate) fn acknowledge_typed_leased_skills(
        &self,
        provider_run_id: &str,
        context: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        prompt_id: &str,
        skills: &[crate::provider::skill_delivery::TypedSkillLoad],
    ) -> Result<(), DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(bridge) = bridge {
            let run = self.get_run(provider_run_id)?;
            bridge.acknowledge_typed_leased(&run, context, prompt_id, skills)?;
        }
        Ok(())
    }

    pub(crate) fn apply_prompt_submit_acknowledgement(
        &self,
        provider_run_id: &str,
        acknowledgement: &crate::provider::ProviderPromptSubmitAcknowledgement,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .apply_prompt_submit_acknowledgement(provider_run_id, acknowledgement)
    }

    pub(crate) fn drain_finished_structured_prompt_abort_jobs(
        &self,
    ) -> Vec<FinishedProviderPromptAbortJob> {
        self.write().drain_finished_structured_prompt_abort_jobs()
    }

    pub fn enqueue_structured_output_poll(
        &self,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        self.write().enqueue_structured_output_poll(provider_run_id)
    }

    pub fn set_output_poll_delay_for_tests(
        &self,
        provider_run_id: &str,
        delay: std::time::Duration,
    ) {
        self.read()
            .set_output_poll_delay_for_tests(provider_run_id, delay);
    }

    pub(crate) fn drain_finished_structured_output_poll_jobs(
        &self,
    ) -> Vec<FinishedProviderOutputPollJob> {
        self.write().drain_finished_structured_output_poll_jobs()
    }

    pub(crate) fn output_publication_pending(&self, run_id: &str) -> bool {
        self.read().output_publication_pending(run_id)
    }

    pub(crate) fn drain_finished_structured_output_poll_jobs_for_run(
        &self,
        run_id: &str,
    ) -> Vec<FinishedProviderOutputPollJob> {
        self.write()
            .drain_finished_structured_output_poll_jobs_for_run(run_id)
    }

    pub(crate) fn apply_structured_output_metadata(
        &self,
        provider_run_id: &str,
        batch: &ProviderPromptSignalBatch,
    ) -> Result<(), DaemonError> {
        let bridge = self
            .skill_prompt_bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(bridge) = bridge {
            let run = self.get_run(provider_run_id)?;
            bridge.acknowledge_tools(&run, batch)?;
        }
        self.write()
            .apply_structured_output_metadata(provider_run_id, batch)
    }

    pub(crate) fn record_terminal_diagnostic(
        &self,
        provider_run_id: &str,
        diagnostic: impl Into<String>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        self.write()
            .record_terminal_diagnostic(provider_run_id, diagnostic)
    }
}

#[cfg(test)]
mod manifest_revision_tests {
    use super::*;

    fn manifest(available: bool) -> crate::extension::RemoteExtensionManifest {
        crate::extension::RemoteExtensionManifest {
            room_browser_available: available,
            ..Default::default()
        }
    }

    fn fixture() -> ProviderProcessServiceStore {
        let mut service = ProviderProcessService::new();
        service.insert_run_for_test(RuntimeProviderRun::from_control_capability_inference(
            "run",
            "room".to_string(),
            Some("agent".to_string()),
            "codex".to_string(),
        ));
        ProviderProcessServiceStore::new(service)
    }

    #[test]
    fn stale_manifest_compare_update_preserves_newer_snapshot() {
        let store = fixture();
        let before = store.get_run("run").unwrap();
        assert_eq!(before.remote_extension_manifest_revision(), 0);
        let pushed = store
            .update_run_remote_extension_manifest("run", manifest(true))
            .unwrap();
        assert_eq!(pushed.remote_extension_manifest_revision(), 1);
        assert!(store
            .compare_update_run_remote_extension_manifest(
                "run",
                before.remote_extension_manifest_revision(),
                manifest(false),
            )
            .unwrap()
            .is_none());
        assert_eq!(store.get_run("run").unwrap(), pushed);
        let accepted = store
            .compare_update_run_remote_extension_manifest(
                "run",
                pushed.remote_extension_manifest_revision(),
                manifest(false),
            )
            .unwrap()
            .unwrap();
        assert_eq!(accepted.remote_extension_manifest_revision(), 2);
        assert!(!accepted.remote_extension_manifest().room_browser_available);
    }

    #[test]
    fn equal_and_aba_manifest_updates_invalidate_old_revisions() {
        let store = fixture();
        store
            .update_run_remote_extension_manifest("run", manifest(false))
            .unwrap();
        store
            .update_run_remote_extension_manifest("run", manifest(true))
            .unwrap();
        let current = store
            .update_run_remote_extension_manifest("run", manifest(false))
            .unwrap();
        assert_eq!(current.remote_extension_manifest_revision(), 3);
        for stale in 0..3 {
            assert!(store
                .compare_update_run_remote_extension_manifest("run", stale, manifest(true),)
                .unwrap()
                .is_none());
        }
        assert_eq!(store.get_run("run").unwrap(), current);
    }

    #[test]
    fn manifest_revision_is_not_serialized_or_accepted_from_serialized_input() {
        let store = fixture();
        let updated = store
            .update_run_remote_extension_manifest("run", manifest(true))
            .unwrap();
        let mut serialized = serde_json::to_value(&updated).unwrap();
        assert!(serialized
            .get("remote_extension_manifest_revision")
            .is_none());
        serialized["remote_extension_manifest_revision"] = serde_json::json!(900);
        let restored: RuntimeProviderRun = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.remote_extension_manifest_revision(), 0);
        assert_eq!(
            restored.remote_extension_manifest(),
            updated.remote_extension_manifest()
        );
    }

    #[test]
    fn competing_manifest_compare_updates_have_exactly_one_winner() {
        let store = fixture();
        let start = Arc::new(std::sync::Barrier::new(3));
        let tasks = [false, true].map(|available| {
            let store = store.clone();
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                store
                    .compare_update_run_remote_extension_manifest("run", 0, manifest(available))
                    .unwrap()
                    .is_some()
            })
        });
        start.wait();
        let wins = tasks
            .into_iter()
            .map(|task| usize::from(task.join().unwrap()))
            .sum::<usize>();
        assert_eq!(wins, 1);
        assert_eq!(
            store
                .get_run("run")
                .unwrap()
                .remote_extension_manifest_revision(),
            1
        );
    }

    #[test]
    fn missing_run_manifest_compare_update_returns_error() {
        assert!(matches!(
            fixture().compare_update_run_remote_extension_manifest("missing", 0, manifest(true),),
            Err(DaemonError::ProviderRunNotFound { .. })
        ));
    }
}

#[cfg(test)]
mod launch_lock_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn blocked_connect_releases_store_for_mcp_lookup_and_duplicate_refusal() {
        crate::test_support::isolated_env_test!();
        let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        *super::super::run_lifecycle::LAUNCH_TEST_HOOK
            .lock()
            .unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        let request = LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
            .with_agent_id("a");
        let launching = store.clone();
        let first = request.clone();
        let launch = std::thread::spawn(move || launching.start_run_provider_only(first));
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let (reply, replies) = mpsc::channel();
        let querying = store.clone();
        let query = std::thread::spawn(move || {
            let lookup = querying.get_runs_by_runtime_mcp_auth_token("unrelated-fixture");
            let duplicate = querying.start_run_provider_only(request);
            reply.send((lookup, duplicate.is_err())).unwrap();
        });
        let progress = replies.recv_timeout(Duration::from_millis(200));
        release.send(()).unwrap();
        let outcome = launch.join().unwrap().unwrap();
        query.join().unwrap();
        let (lookup, duplicate_refused) =
            progress.expect("MCP lookup and duplicate refusal must progress during connect");
        assert!(lookup.is_empty());
        assert!(duplicate_refused);
        assert_eq!(store.read().list_runs().len(), 1);
        assert_eq!(
            store.get_run(outcome.run().id()).unwrap().id(),
            outcome.run().id()
        );
    }

    #[test]
    fn failed_plan_releases_the_agent_launch_reservation() {
        let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
        let bad = LaunchProviderRequest::new("s", "missing-adapter", "stub", "default", "test")
            .with_agent_id("a");
        assert!(store.start_run_provider_only(bad).is_err());
        let good = LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
            .with_agent_id("a");
        assert!(store.start_run_provider_only(good).is_ok());
    }
}

#[cfg(test)]
mod spawn_lock_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn spawn_and_retirement_are_ordered_without_holding_store() {
        crate::test_support::isolated_env_test!();
        let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
        let run = store
            .start_run_provider_only(
                LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
                    .with_agent_id("a"),
            )
            .unwrap()
            .into_run();
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let spawning = store.clone();
        let expected = run.clone();
        let spawn = std::thread::spawn(move || {
            spawning.with_current_live_launch(&expected, |_| {
                entered.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let retiring = store.clone();
        let id = run.id().to_string();
        let (ended, ending) = mpsc::channel();
        let retirement = std::thread::spawn(move || {
            let outcome = retiring.terminate_run_provider_only("s", &id);
            ended.send(outcome).unwrap();
        });
        let (read, reading) = mpsc::channel();
        let querying = store.clone();
        let query = std::thread::spawn(move || {
            read.send(querying.get_runs_by_runtime_mcp_auth_token("unrelated-fixture"))
                .unwrap();
        });
        let progress = reading.recv_timeout(Duration::from_millis(200));
        let still_waiting = ending.try_recv().is_err();
        release.send(()).unwrap();
        assert!(spawn.join().unwrap().unwrap().is_some());
        retirement.join().unwrap();
        query.join().unwrap();
        assert!(
            progress.is_ok(),
            "MCP lookups must progress during spawn and retirement waiting"
        );
        assert!(
            still_waiting,
            "retirement overtook a credential-bearing spawn"
        );
        assert_eq!(
            ending.recv().unwrap().unwrap().run().state(),
            crate::provider::ProviderRunState::Ended
        );
        assert!(store
            .with_current_live_launch(&run, |_| -> Result<(), DaemonError> {
                panic!("a retired run reached credential dispatch")
            })
            .unwrap()
            .is_none());
    }

    /// Timers, prompts and the clients of every room read the provider service: a program that
    /// does not answer must not keep it from them while its run ends.
    #[test]
    fn a_hanging_program_does_not_hold_the_provider_service_while_its_run_ends() {
        crate::test_support::isolated_env_test!();
        type End = fn(&ProviderProcessServiceStore, &str);
        let ways: [(&str, End); 3] = [
            ("one run", |store, id| {
                store.terminate_run_provider_only("s", id).unwrap();
            }),
            ("every run of a room", |store, _| {
                store
                    .terminate_session_runs_provider_only("s", crate::provider::RunEnding::Ended)
                    .unwrap();
            }),
            ("a run before its prompt was written", |store, id| {
                store
                    .retire_run_before_prompt_write("s", id, "prompt")
                    .unwrap();
            }),
        ];
        for (way, end) in ways {
            let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
            let id = store
                .start_run_provider_only(
                    LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
                        .with_agent_id("a"),
                )
                .unwrap()
                .into_run()
                .id()
                .to_string();
            let mailbox = store.read().run_actor_mailbox.clone();
            mailbox.wait_for_terminate_like_production_in_tests();
            let hanging = mailbox.hang_program_for_test(&id);
            let (ending, ended_id) = (store.clone(), id.clone());
            let ended = std::thread::spawn(move || end(&ending, &ended_id));
            let (seen, seeing) = mpsc::channel();
            let querying = store.clone();
            let query = std::thread::spawn(move || {
                while querying.get_run(&id).unwrap().state()
                    != crate::provider::ProviderRunState::Ended
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                seen.send(()).unwrap();
            });
            let answered = seeing.recv_timeout(Duration::from_secs(2));
            let still_waiting = !ended.is_finished();
            drop(hanging);
            ended.join().unwrap();
            query.join().unwrap();
            assert!(
                answered.is_ok(),
                "{way}: the provider service must answer while the program is waited for"
            );
            assert!(still_waiting, "{way}: the end must wait for the program");
        }
    }

    /// The run is marked ended while its program may still live. Until it is gone the agent gets
    /// no second program and the first one no new message; every other agent goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agents_next_program_waits_until_its_last_one_is_gone() {
        crate::test_support::isolated_env_test!();
        fn start(
            store: &ProviderProcessServiceStore,
            agent: &str,
        ) -> Result<RuntimeProviderRun, DaemonError> {
            let request = LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
                .with_agent_id(agent);
            Ok(store.start_run_provider_only(request)?.into_run())
        }
        type End = fn(&ProviderProcessServiceStore, &str);
        let ways: [(&str, End); 2] = [
            ("removed or replaced", |store, id| {
                store.terminate_run_provider_only("s", id).unwrap();
            }),
            ("retired before its prompt", |store, id| {
                store
                    .retire_run_before_prompt_write("s", id, "prompt")
                    .unwrap();
            }),
        ];
        for (way, end) in ways {
            let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
            let first = start(&store, "a").unwrap();
            let mailbox = store.run_actor_mailbox();
            mailbox.wait_for_terminate_like_production_in_tests();
            let hanging = mailbox.hang_program_for_test(first.id());
            let (ending, id) = (store.clone(), first.id().to_string());
            let ended = std::thread::spawn(move || end(&ending, &id));
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !mailbox.is_stopping(first.id()) {
                assert!(std::time::Instant::now() < deadline, "{way}: no stop began");
                std::thread::sleep(Duration::from_millis(5));
            }

            let (starting, (started, next)) = (store.clone(), mpsc::channel());
            let start_next = std::thread::spawn(move || started.send(start(&starting, "a")));
            let refused = mailbox.spawn_submit(
                "s".into(),
                first.id().into(),
                "a".into(),
                "late".into(),
                first.clone(),
                crate::prompt_assembly::PromptEnvelope::new(
                    "late",
                    "",
                    Vec::new(),
                    Default::default(),
                ),
            );
            let other = start(&store, "b");
            let early = next.recv_timeout(Duration::from_millis(300));
            drop(hanging);
            ended.join().unwrap();
            start_next.join().unwrap().unwrap();

            assert!(
                refused.is_err(),
                "{way}: the stopping program took a message"
            );
            assert!(other.is_ok(), "{way}: another agent had to wait");
            assert!(
                early.is_err(),
                "{way}: a second program started beside the first"
            );
            let second = next.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert_ne!(second.id(), first.id());
        }
    }

    #[test]
    fn ending_a_session_invalidates_an_unpublished_launch_plan() {
        crate::test_support::isolated_env_test!();
        let store = ProviderProcessServiceStore::new(ProviderProcessService::new());
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        *super::super::run_lifecycle::LAUNCH_TEST_HOOK
            .lock()
            .unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        let launching = store.clone();
        let launch = std::thread::spawn(move || {
            launching.start_run_provider_only(
                LaunchProviderRequest::new("s", "dev-stub", "stub", "default", "test")
                    .with_agent_id("a"),
            )
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        store
            .terminate_session_runs_provider_only("s", crate::provider::RunEnding::Ended)
            .unwrap();
        release.send(()).unwrap();
        assert!(launch.join().unwrap().is_err());
        assert!(store.list_runs().is_empty());
    }
}
