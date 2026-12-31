// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;

mod outcomes;
mod prompt_envelope;
mod run_lifecycle;
mod runtime_io;
mod store;
pub use outcomes::{
    ProviderRunEndedOutcome, ProviderRunLivenessReconciliation, ProviderRunStartedOutcome,
    ProviderSessionRunsTerminatedOutcome,
};
#[doc(hidden)]
pub use outcomes::{ProviderRunParkedOutcome, ProviderRunResumedOutcome};
pub use runtime_io::ProviderRuntimeBinding;
pub use store::ProviderProcessServiceStore;
pub use store::{PreparingPromptStartGuard, ProviderStartCancellation};

use super::{
    LaunchProviderRequest, ProviderNativeInteractionBridge, ProviderRegistry,
    ProviderRunActorCompletionSignal, ProviderRunActorMailbox, ProviderRunState,
    RuntimeProviderRun,
};

pub struct ProviderProcessService {
    registry: ProviderRegistry,
    run_actor_mailbox: ProviderRunActorMailbox,
    runs: BTreeMap<String, RuntimeProviderRun>,
    next_run_number: u64,
    launching: std::collections::BTreeSet<(String, String)>,
    session_retirement_epochs: BTreeMap<String, u64>,
    /// Closed by the kernel's stop: it ends the runs committed and the provider
    /// processes started before it, so none may start after it.
    spawn_gate: super::ProviderSpawnGate,
}

impl ProviderProcessService {
    #[cfg(any(test, feature = "test-support"))]
    pub fn claude_owned_process(
        &self,
        run_id: &str,
    ) -> Option<super::claude_runtime::ClaudeRuntimeProcess> {
        self.run_actor_mailbox.claude_owned_process(run_id)
    }

    pub fn claude_owned_processes(
        &self,
        run_id: &str,
    ) -> Vec<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        self.run_actor_mailbox.claude_owned_processes(run_id)
    }

    pub fn new() -> Self {
        Self::with_registry(ProviderRegistry::new())
    }

    pub fn with_test_fixtures() -> Self {
        Self::with_registry(ProviderRegistry {
            dev_stub_enabled: true,
        })
    }

    fn with_registry(registry: ProviderRegistry) -> Self {
        Self {
            registry,
            run_actor_mailbox: ProviderRunActorMailbox::default(),
            runs: BTreeMap::new(),
            next_run_number: 0,
            launching: Default::default(),
            session_retirement_epochs: Default::default(),
            spawn_gate: Default::default(),
        }
    }

    pub fn launched_process_identities(
        &self,
    ) -> Vec<(
        String,
        crate::runtime::kernel_access::process::ProcessIdentity,
    )> {
        self.run_actor_mailbox.claude_process_identities()
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    pub fn set_native_interaction_bridge(
        &self,
        bridge: std::sync::Arc<dyn ProviderNativeInteractionBridge>,
    ) {
        self.run_actor_mailbox.set_native_interaction_bridge(bridge);
    }

    pub fn native_interaction_bridge(
        &self,
    ) -> Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>> {
        self.run_actor_mailbox.native_interaction_bridge()
    }

    pub fn output_ready_signal(&self) -> super::output_ready::ProviderOutputReadySignal {
        self.run_actor_mailbox.output_ready_signal()
    }

    pub fn run_actor_completion_signal(&self) -> ProviderRunActorCompletionSignal {
        self.run_actor_mailbox.completion_signal()
    }

    /// The run mailbox, to watch which runs a command holds without the service lock.
    pub fn run_actor_mailbox(&self) -> ProviderRunActorMailbox {
        self.run_actor_mailbox.clone()
    }

    pub fn claude_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<(String, bool)> {
        self.run_actor_mailbox.claude_runs_exited_while_idle(only)
    }

    pub fn antigravity_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<String> {
        self.run_actor_mailbox
            .antigravity_runs_exited_while_idle(only)
    }

    pub fn claude_run_has_live_unparked_process(&self, run_id: &str) -> bool {
        self.run_actor_mailbox
            .claude_run_has_live_unparked_process(run_id)
    }

    pub fn background_process_liveness(&self, run_id: &str) -> super::BackgroundProcessLiveness {
        self.run_actor_mailbox.background_process_liveness(run_id)
    }

    pub fn park_idle_claude_process(&self, run: &RuntimeProviderRun) -> bool {
        self.run_actor_mailbox.park_idle_claude_process(run)
    }

    pub fn prepare_claude_context_warmup(
        &self,
        run_id: &str,
        now_ms: u64,
        min_idle_ms: u64,
    ) -> Option<crate::provider::claude_runtime::ClaudeContextWarmupSpec> {
        self.run_actor_mailbox
            .prepare_claude_context_warmup(run_id, now_ms, min_idle_ms)
    }
}

impl Default for ProviderProcessService {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
