// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
mod utility_cancellation;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc as tokio_mpsc, Notify, Semaphore};

pub mod assessment;
mod command_enqueue;
pub mod command_execution;
#[cfg(any(test, feature = "test-support"))]
pub use command_execution::codex_accounting_runs_for_test;
#[cfg(any(test, feature = "test-support"))]
pub use submit_probe::ProviderSubmitProbe;
mod finished_jobs;
mod in_flight;
mod native_interaction;
mod operation_lanes;
#[cfg(test)]
mod refusal_tests;
pub mod runtime_slots;
#[cfg(test)]
mod safe_point_tests;
#[cfg(any(test, feature = "test-support"))]
mod submit_probe;
mod worker;
pub use command_execution::run_room_commands_on_fresh_claude;
pub use runtime_slots::BackgroundProcessLiveness;

/// Why a run's provider is being stopped. Only the cleanup of a kernel that is handing over to
/// its replacement may pass a running turn on; every other stop, an agent deletion during a
/// prepared reload included, ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnding {
    Ended,
    HandedOverToReload,
}
use finished_jobs::push_finished_output_poll;
use finished_jobs::{
    drain_finished_aborts, drain_finished_output_polls, drain_finished_selection_syncs,
    drain_finished_submits, push_finished_submit,
};
pub use finished_jobs::{
    DeliveryFailureReport, FinishedProviderOutputPollJob, FinishedProviderPromptAbortJob,
    FinishedProviderPromptSubmitJob, FinishedProviderRunSelectionSyncJob, LocalDeliveryFailure,
    OutputPublicationClaim, ProviderOutputPromptIdentity, ProviderPromptSubmitAcknowledgement,
    ProviderPromptSubmitReceipt,
};
use in_flight::ProviderRunInFlightState;
pub use native_interaction::{
    setup_turn_origin, CodexApprovalHandover, CodexApprovalOutcome, NativeApprovalGoal,
    ProviderNativeInteractionBridge, ProviderNativeInteractionBridgeStore,
    ProviderNativeInteractionResolution,
};
pub use operation_lanes::{ProviderRunOperationLanes, ProviderRunOperationPermit};
use runtime_slots::ProviderRunRuntimeRegistry;
use worker::{ProviderRunActorCommand, ProviderRunWorkerDeps};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;

use super::{
    opencode_runtime::OpenCodeRuntimeState, ClaudeRuntimeState, CodexRuntimeState,
    ProviderUtilityExecutionPolicy, RuntimeProviderRun,
};

#[derive(Clone)]
pub struct ProviderRunActorMailbox {
    pub submit_epoch: u64,
    operation_lanes: ProviderRunOperationLanes,
    native_interaction_bridge: ProviderNativeInteractionBridgeStore,
    workers: Arc<Mutex<BTreeMap<String, tokio_mpsc::Sender<ProviderRunActorCommand>>>>,
    pub runtime_registry: ProviderRunRuntimeRegistry,
    in_flight: ProviderRunInFlightState,
    utility_cancellations: utility_cancellation::MetadataUtilityCancellations,
    finished_submits: Arc<Mutex<Vec<FinishedProviderPromptSubmitJob>>>,
    finished_aborts: Arc<Mutex<Vec<FinishedProviderPromptAbortJob>>>,
    finished_selection_syncs: Arc<Mutex<Vec<FinishedProviderRunSelectionSyncJob>>>,
    finished_output_polls: Arc<Mutex<Vec<FinishedProviderOutputPollJob>>>,
    output_publications: finished_jobs::OutputPublications,
    closed_output_admission: Arc<Mutex<BTreeSet<String>>>,
    completion_signal: ProviderRunActorCompletionSignal,
    pub output_ready_signal: super::output_ready::ProviderOutputReadySignal,
    output_poll_delays: Arc<Mutex<BTreeMap<String, Duration>>>,
    #[cfg(any(test, feature = "test-support"))]
    manual_output_polls: Arc<std::sync::atomic::AtomicBool>,
    /// Test seam: a terminate waits for its actor's acknowledgement as long as production does.
    #[cfg(any(test, feature = "test-support"))]
    production_terminate_wait: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    recorded_submits: Arc<Mutex<Vec<(String, String, String)>>>,
    blocking_executor_permits: Arc<Semaphore>,
}

/// Work admitted for a run on its way to the mailbox: see `reserve_provider_work`. Never held
/// across an await: the thread stays admitted while it lives.
pub struct ReservedProviderWork {
    _admission: crate::hot_reload::ProviderWorkAdmission,
    in_flight: ProviderRunInFlightState,
    run_id: String,
}

impl Drop for ReservedProviderWork {
    fn drop(&mut self) {
        self.in_flight.clear_reserved(&self.run_id);
    }
}

impl Default for ProviderRunActorMailbox {
    fn default() -> Self {
        let runtime_registry = ProviderRunRuntimeRegistry::default();
        Self {
            submit_epoch: rand::random(),
            operation_lanes: ProviderRunOperationLanes::default(),
            native_interaction_bridge: ProviderNativeInteractionBridgeStore::default(),
            workers: Arc::new(Mutex::new(BTreeMap::new())),
            finished_output_polls: runtime_registry.finished_output_polls.clone(),
            output_publications: runtime_registry.output_publications.clone(),
            closed_output_admission: Default::default(),
            runtime_registry,
            in_flight: ProviderRunInFlightState::default(),
            utility_cancellations: utility_cancellation::MetadataUtilityCancellations::default(),
            finished_submits: Arc::new(Mutex::new(Vec::new())),
            finished_aborts: Arc::new(Mutex::new(Vec::new())),
            finished_selection_syncs: Arc::new(Mutex::new(Vec::new())),
            completion_signal: ProviderRunActorCompletionSignal::default(),
            output_ready_signal: Default::default(),
            output_poll_delays: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(any(test, feature = "test-support"))]
            manual_output_polls: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            production_terminate_wait: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            recorded_submits: Arc::new(Mutex::new(Vec::new())),
            blocking_executor_permits: Arc::new(Semaphore::new(64)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderRunActorCompletionSignal {
    inner: Arc<ProviderRunActorCompletionSignalState>,
}

#[derive(Debug, Default)]
struct ProviderRunActorCompletionSignalState {
    sequence: AtomicU64,
    notify: Notify,
    ready_provider_runs: Mutex<BTreeSet<String>>,
}

impl ProviderRunActorMailbox {
    #[cfg(any(test, feature = "test-support"))]
    pub fn recorded_structured_submit_prompts(&self) -> Vec<(String, String, String)> {
        self.recorded_submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// A test that needs the closing output of a terminated run waits for the actor as production
    /// does; the short default only keeps the tests of an actor that never answers quick.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_terminate_like_production_in_tests(&self) {
        self.production_terminate_wait
            .store(true, Ordering::Relaxed);
    }

    pub fn close_prompt_abort_output_admission(&self, run_id: &str) {
        self.closed_output_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string());
    }

    pub fn queue_cancelled_claude_output(
        &self,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let _handoff = self.output_publications.claim(run_id);
        for batch in self.runtime_registry.take_cancelled_claude_output(run_id)? {
            push_finished_output_poll(
                &self.finished_output_polls,
                &self.output_publications,
                FinishedProviderOutputPollJob {
                    prompt_identity: ProviderOutputPromptIdentity::Captured(prompt_id.to_string()),
                    provider_run_id: run_id.to_string(),
                    result: Ok(Some(batch)),
                    publication: None,
                    settlement_retry_attempt: 0,
                },
            );
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn use_manual_output_polls_for_tests(&self) {
        self.manual_output_polls.store(true, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_probe_for_run(&self, run_id: &str) -> ProviderSubmitProbe {
        self.runtime_registry.submit_probes.for_run(run_id)
    }

    pub fn operation_lanes(&self) -> ProviderRunOperationLanes {
        self.operation_lanes.clone()
    }

    pub fn output_ready_signal(&self) -> super::output_ready::ProviderOutputReadySignal {
        self.output_ready_signal.clone()
    }

    pub fn output_publication_pending(&self, run_id: &str) -> bool {
        self.output_publications.pending(run_id)
    }

    pub fn completion_signal(&self) -> ProviderRunActorCompletionSignal {
        self.completion_signal.clone()
    }

    pub fn set_native_interaction_bridge(&self, bridge: Arc<dyn ProviderNativeInteractionBridge>) {
        self.native_interaction_bridge.set(bridge);
    }

    pub fn native_interaction_bridge(&self) -> Option<Arc<dyn ProviderNativeInteractionBridge>> {
        self.native_interaction_bridge.read()
    }

    pub fn claude_process_identities(
        &self,
    ) -> Vec<(
        String,
        crate::runtime::kernel_access::process::ProcessIdentity,
    )> {
        self.runtime_registry.claude_process_identities()
    }

    /// Runs a command holds: their turns are not at a safe point for a hot reload.
    pub fn busy_runs(&self) -> Vec<String> {
        // Admitted work and a prompt or steer queued behind the worker are work too: they take
        // the runtime next. Read before the runtime, the stage that work moves on to.
        let mut runs = self.in_flight.reserved_or_queued_runs();
        runs.extend(self.runtime_registry.busy_runs());
        runs.extend(self.in_flight.output_poll_in_flight_runs());
        // A finished poll not yet published can still end the turn and start the queued prompt:
        // that start would meet a closed admission and the queued prompt would be cancelled.
        runs.extend(self.output_publications.pending_runs());
        runs.extend(self.in_flight.plan_publication_in_flight_runs());
        runs.sort();
        runs.dedup();
        runs
    }

    pub fn claude_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<(String, bool)> {
        self.runtime_registry.claude_runs_exited_while_idle(only)
    }

    pub fn antigravity_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<String> {
        self.runtime_registry
            .antigravity_runs_exited_while_idle(only)
    }

    pub fn claude_run_has_live_unparked_process(&self, run_id: &str) -> bool {
        self.runtime_registry
            .claude_run_has_live_unparked_process(run_id)
    }

    pub fn background_process_liveness(&self, run_id: &str) -> BackgroundProcessLiveness {
        self.runtime_registry.background_process_liveness(run_id)
    }

    #[cfg(test)]
    pub(crate) fn insert_empty_claude_slot_for_test(
        &self,
        run_id: &str,
    ) -> runtime_slots::ClaudeRuntimeSlot {
        self.runtime_registry
            .insert_empty_claude_slot_for_test(run_id)
    }

    pub fn park_idle_claude_process(&self, run: &RuntimeProviderRun) -> bool {
        self.runtime_registry.park_idle_claude_process(run)
    }

    pub fn prepare_claude_context_warmup(
        &self,
        run_id: &str,
        now_ms: u64,
        min_idle_ms: u64,
    ) -> Option<crate::provider::claude_runtime::ClaudeContextWarmupSpec> {
        self.runtime_registry
            .prepare_claude_context_warmup(run_id, now_ms, min_idle_ms)
    }

    pub fn insert_claude_runtime(&self, run_id: String, state: ClaudeRuntimeState) {
        state
            .output_notifier
            .bind(run_id.clone(), self.output_ready_signal.clone());
        self.runtime_registry.insert_claude_runtime(run_id, state);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn claude_owned_process(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        self.runtime_registry.claude_owned_process(run_id)
    }

    pub fn claude_owned_processes(
        &self,
        run_id: &str,
    ) -> Vec<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        self.runtime_registry.claude_owned_processes(run_id)
    }

    pub fn insert_codex_runtime(&self, run_id: String, mut state: CodexRuntimeState) {
        state.bind_output_ready(run_id.clone(), self.output_ready_signal.clone());
        self.runtime_registry.insert_codex_runtime(run_id, state);
    }

    pub fn insert_opencode_runtime(&self, run_id: String, state: OpenCodeRuntimeState) {
        state.bind_output_ready(run_id.clone(), self.output_ready_signal.clone());
        self.runtime_registry.insert_opencode_runtime(run_id, state);
    }

    pub fn insert_antigravity_runtime(
        &self,
        run_id: String,
        state: crate::provider::AntigravityRuntimeState,
    ) {
        state.bind_output_ready(run_id.clone(), self.output_ready_signal.clone());
        self.runtime_registry
            .insert_antigravity_runtime(run_id, state);
    }

    /// Whether any run still has an output poll queued or running: its result
    /// is not yet there to apply.
    pub fn any_output_poll_in_flight(&self) -> bool {
        self.in_flight.any_output_poll_in_flight()
    }

    pub fn structured_prompt_io_in_flight(&self, run_id: &str) -> bool {
        self.in_flight.prompt_io_in_flight(run_id)
    }

    pub fn structured_runtime_state_bound(&self, run_id: &str) -> bool {
        self.runtime_registry.state_bound(run_id)
    }

    /// Admits work for `run_id` that reaches this mailbox later on the same thread, and counts
    /// the run busy until then. The gate's lock is taken inside the provider service lock and
    /// let go at once: the provider calls on the way (the durable pre-send mark, the submit) keep
    /// that order, and no planned reload commits before the work is queued or dropped.
    pub fn reserve_provider_work(
        &self,
        run_id: &str,
    ) -> Result<ReservedProviderWork, &'static str> {
        let admission = crate::hot_reload::admit_provider_work()?;
        self.in_flight.mark_reserved(run_id.to_string());
        Ok(ReservedProviderWork {
            _admission: admission.release_gate(),
            in_flight: self.in_flight.clone(),
            run_id: run_id.to_string(),
        })
    }

    pub fn mark_structured_prompt_io_in_flight(&self, run_id: String) {
        self.in_flight.mark_prompt_io_in_flight(run_id);
    }

    pub fn clear_structured_prompt_io_in_flight(&self, run_id: &str) {
        self.in_flight.clear_prompt_io_in_flight(run_id);
    }

    pub fn clear_runtime(&self, run_id: &str) {
        self.output_poll_delays
            .lock()
            .expect("provider output poll delay map poisoned")
            .remove(run_id);
        self.in_flight.reset_prompt_io_in_flight(run_id);
        self.clear_structured_output_poll_in_flight(run_id);
        self.runtime_registry.clear_runtime(run_id, true);
    }

    #[doc(hidden)]
    pub fn set_output_poll_delay_for_tests(&self, run_id: &str, delay: Duration) {
        let mut delays = self
            .output_poll_delays
            .lock()
            .expect("provider output poll delay map poisoned");
        if delay.is_zero() {
            delays.remove(run_id);
        } else {
            delays.insert(run_id.to_string(), delay);
        }
    }

    fn mark_structured_output_poll_in_flight(&self, run_id: String) -> bool {
        self.in_flight.mark_output_poll_in_flight(run_id)
    }

    fn clear_structured_output_poll_in_flight(&self, run_id: &str) {
        self.in_flight.clear_output_poll_in_flight(run_id);
    }

    #[cfg(test)]
    fn structured_output_poll_in_flight(&self, run_id: &str) -> bool {
        self.in_flight.output_poll_in_flight(run_id)
    }
}

impl ProviderRunActorCompletionSignal {
    pub fn sequence(&self) -> u64 {
        self.inner.sequence.load(Ordering::Acquire)
    }

    pub async fn wait_for_change_after(&self, sequence: u64) {
        if self.sequence() != sequence {
            return;
        }
        let notified = self.inner.notify.notified();
        if self.sequence() != sequence {
            return;
        }
        notified.await;
    }

    pub fn take_ready_provider_run_ids(&self) -> BTreeSet<String> {
        let mut ready = self
            .inner
            .ready_provider_runs
            .lock()
            .expect("provider run completion ready set poisoned");
        std::mem::take(&mut *ready)
    }

    pub fn record_completion(&self, provider_run_id: &str) {
        self.inner
            .ready_provider_runs
            .lock()
            .expect("provider run completion ready set poisoned")
            .insert(provider_run_id.to_string());
        self.inner.sequence.fetch_add(1, Ordering::AcqRel);
        self.inner.notify.notify_waiters();
    }
}

fn provider_actor_enqueue_error(
    operation: &'static str,
    provider_run_id: &str,
    error_message: String,
) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: format!(
            "provider run actor queue rejected command for `{provider_run_id}`: {error_message}"
        ),
    }
}
