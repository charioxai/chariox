use crate::error::DaemonError;
use crate::prompt_assembly::{PromptAssemblyMode, PromptAssemblyService};
use crate::provider::{
    CodexRunSelection, FinishedProviderOutputPollJob, FinishedProviderPromptAbortJob,
    FinishedProviderPromptSubmitJob, ProviderPromptSignalBatch, ProviderRunOperationLanes,
    ProviderRunTokenUsage, RuntimeProviderRun,
};

use super::super::{
    antigravity_runtime::{
        initialize_antigravity_runtime_with_credentials, AntigravityRunSelection,
        AntigravityRuntimeBinding,
    },
    claude_runtime::{
        initialize_claude_runtime_with_credentials, ClaudeRunSelection, ClaudeRuntimeBinding,
    },
    codex_runtime::{initialize_codex_runtime, CodexRuntimeBinding},
    opencode_binding::{
        initialize_opencode_runtime_with_cancel, OpenCodeRunSelection, OpenCodeRuntimeBinding,
    },
};
use super::ProviderProcessService;

#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing ProviderRuntimeBinding typed actor payload layout"
)]
pub enum ProviderRuntimeBinding {
    Antigravity(AntigravityRuntimeBinding),
    Claude(ClaudeRuntimeBinding),
    Codex(CodexRuntimeBinding),
    OpenCode(OpenCodeRuntimeBinding),
}

impl ProviderProcessService {
    pub fn publish_claude_plan(
        &self,
        run: RuntimeProviderRun,
        prompt_id: String,
        tool_use_id: Option<String>,
        plan: String,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, DaemonError> {
        self.run_actor_mailbox
            .publish_claude_plan(run, prompt_id, tool_use_id, plan)
    }

    pub fn structured_submit_epoch(&self) -> u64 {
        self.run_actor_mailbox.submit_epoch
    }

    pub fn initialize_runtime(&mut self, run: &RuntimeProviderRun) -> Result<(), DaemonError> {
        let gate = self.spawn_gate.clone();
        gate.refuse_if_closed()?;
        if let Some(binding) = Self::initialize_runtime_binding_with_credentials(
            run,
            &crate::provider::ProviderCredentialEnvironment::default(),
            &gate,
        )? {
            self.apply_runtime_binding(run.id(), binding)?;
        }
        Ok(())
    }

    /// Callers outside the service start a child through the store, which
    /// refuses it once the kernel stops.
    pub fn initialize_runtime_binding_with_credentials(
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
        spawn_gate: &crate::provider::ProviderSpawnGate,
    ) -> Result<Option<ProviderRuntimeBinding>, DaemonError> {
        Self::initialize_runtime_binding_with_credentials_and_cancel(
            run,
            credentials,
            spawn_gate,
            None,
        )
    }

    pub fn initialize_runtime_binding_with_credentials_and_cancel(
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
        spawn_gate: &crate::provider::ProviderSpawnGate,
        start_cancel: Option<&crate::provider::ProviderStartCancellation>,
    ) -> Result<Option<ProviderRuntimeBinding>, DaemonError> {
        // A held handshake can be failed on release: the failure is read after the hold.
        #[cfg(any(test, feature = "test-support"))]
        crate::provider::wait_out_provider_initialization_hold_for_test(run);
        #[cfg(any(test, feature = "test-support"))]
        if crate::provider::take_provider_lifecycle_failure_for_test(
            run.id(),
            crate::provider::ProviderLifecycleFailureStage::Bind,
        ) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "injected_provider_restart_binding",
                message: "injected provider restart binding failure".to_string(),
            });
        }
        #[cfg(any(test, feature = "test-support"))]
        if crate::provider::record_provider_credential_delivery_for_test(
            run.id(),
            "runtime_binding",
            credentials,
        ) {
            return Ok(None);
        }
        // Cold prompt launches can reach this synchronous provider handshake
        // from an async worker. The provider calls back into this kernel's MCP
        // server during initialization, so yield the worker while waiting.
        // Calls already on a blocking thread or outside Tokio stay synchronous.
        let initialize =
            || Self::initialize_runtime_binding_sync(run, credentials, spawn_gate, start_cancel);
        if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
            handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        }) {
            tokio::task::block_in_place(initialize)
        } else {
            initialize()
        }
    }

    fn initialize_runtime_binding_sync(
        run: &RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
        spawn_gate: &crate::provider::ProviderSpawnGate,
        start_cancel: Option<&crate::provider::ProviderStartCancellation>,
    ) -> Result<Option<ProviderRuntimeBinding>, DaemonError> {
        if run.adapter_key() == "dev-stub" && run.provider() == "runtime-init-fail" {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "dev_stub_runtime_init",
                message: "forced dev-stub runtime initialization failure".to_string(),
            });
        }
        if run.adapter_key() == "codex" {
            return initialize_codex_runtime(run)
                .map(ProviderRuntimeBinding::Codex)
                .map(Some);
        }
        if run.adapter_key() == "antigravity" {
            return initialize_antigravity_runtime_with_credentials(run, credentials, spawn_gate)
                .map(ProviderRuntimeBinding::Antigravity)
                .map(Some);
        }
        if run.adapter_key() == "claude"
            && run.client_interface().is_chariox()
            && !crate::provider::provider_run_uses_claude_native_bridge(run)
        {
            return initialize_claude_runtime_with_credentials(run, credentials, spawn_gate)
                .map(ProviderRuntimeBinding::Claude)
                .map(Some);
        }
        if crate::provider::provider_run_uses_opencode_io(run) {
            return initialize_opencode_runtime_with_cancel(run, || {
                spawn_gate.is_closed()
                    || start_cancel
                        .is_some_and(crate::provider::ProviderStartCancellation::is_cancelled)
            })
            .map(ProviderRuntimeBinding::OpenCode)
            .map(Some);
        }
        Ok(None)
    }

    pub fn apply_runtime_binding(
        &mut self,
        run_id: &str,
        binding: ProviderRuntimeBinding,
    ) -> Result<(), DaemonError> {
        match binding {
            ProviderRuntimeBinding::Antigravity(binding) => {
                let session_id = binding.state.session_id().map(str::to_string);
                self.run_actor_mailbox
                    .insert_antigravity_runtime(run_id.to_string(), binding.state);
                if let Some(session_id) = session_id {
                    self.get_run_mut(run_id)?
                        .set_provider_session_id(Some(session_id));
                }
                self.apply_antigravity_run_selection(run_id, binding.selection)?;
            }
            ProviderRuntimeBinding::Claude(mut binding) => {
                binding
                    .state
                    .bind_run_process_start(self.get_run(run_id)?.process_start());
                let session_id = binding.state.session_id().map(str::to_string);
                self.run_actor_mailbox
                    .insert_claude_runtime(run_id.to_string(), binding.state);
                if let Some(session_id) = session_id {
                    let run = self.get_run_mut(run_id)?;
                    record_initialized_claude_session(run, session_id);
                }
                self.apply_claude_run_selection(run_id, binding.selection)?;
            }
            ProviderRuntimeBinding::Codex(binding) => {
                // An unindexed rollout still needs its exact artifact during the
                // first native resume. Acceptance releases it in set_resume_state.
                self.run_actor_mailbox
                    .insert_codex_runtime(run_id.to_string(), binding.state);
                self.apply_codex_run_selection(run_id, binding.selection)?;
                self.get_run_mut(run_id)?.mark_native_checkpoint_imported();
            }
            ProviderRuntimeBinding::OpenCode(binding) => {
                self.run_actor_mailbox
                    .insert_opencode_runtime(run_id.to_string(), binding.state);
                let run_mut = self.get_run_mut(run_id)?;
                let resume_state = run_mut
                    .resume_state()
                    .with_opencode_resume_state(&binding.resume_state);
                run_mut.set_resume_state(resume_state.clone());
                run_mut.set_provider_session_id(
                    resume_state.opencode_session_id().map(str::to_string),
                );
                self.apply_opencode_run_selection(run_id, binding.selection)?;
            }
        }
        Ok(())
    }

    pub fn run_uses_structured_prompt_io(&self, run: &RuntimeProviderRun) -> bool {
        crate::provider::provider_run_uses_structured_prompt_io(run)
    }

    pub fn any_output_poll_in_flight(&self) -> bool {
        self.run_actor_mailbox.any_output_poll_in_flight()
    }

    pub fn reserve_provider_work(
        &self,
        provider_run_id: &str,
    ) -> Result<crate::provider::run_actor::ReservedProviderWork, &'static str> {
        self.run_actor_mailbox
            .reserve_provider_work(provider_run_id)
    }

    pub fn structured_prompt_io_in_flight(&self, provider_run_id: &str) -> bool {
        self.run_actor_mailbox
            .structured_prompt_io_in_flight(provider_run_id)
    }

    pub fn structured_runtime_state_bound(&self, provider_run_id: &str) -> bool {
        self.run_actor_mailbox
            .structured_runtime_state_bound(provider_run_id)
    }

    #[doc(hidden)]
    pub fn structured_runtime_state_bound_for_tests(&self, provider_run_id: &str) -> bool {
        self.run_actor_mailbox
            .structured_runtime_state_bound(provider_run_id)
    }

    pub fn run_operation_lanes(&self) -> ProviderRunOperationLanes {
        self.run_actor_mailbox.operation_lanes()
    }

    pub fn enqueue_run_selection_sync(&mut self, provider_run_id: &str) -> Result<(), DaemonError> {
        let run = self.get_run(provider_run_id)?;
        if !crate::provider::provider_run_supports_selection_sync(&run) {
            return Ok(());
        }
        self.run_actor_mailbox
            .spawn_selection_sync(provider_run_id.to_string(), run)
    }

    pub fn apply_finished_provider_run_selection_sync_jobs(&mut self) {
        for finished in self.run_actor_mailbox.drain_finished_selection_syncs() {
            match finished.result {
                Ok(selection) => {
                    let Ok(current_run) = self.get_run(&finished.provider_run_id) else {
                        continue;
                    };
                    let selection = Self::merge_opencode_run_selection(&current_run, selection);
                    if let Err(error) =
                        self.apply_opencode_run_selection(&finished.provider_run_id, selection)
                    {
                        crate::logging::error_with_fields(
                            "daemon.provider",
                            "provider run selection sync apply failed",
                            serde_json::json!({
                                "provider_run_id": finished.provider_run_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
                Err(error) => {
                    crate::logging::debug_with_fields(
                        "daemon.provider",
                        "provider run selection sync failed",
                        serde_json::json!({
                            "provider_run_id": finished.provider_run_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
    }

    pub fn clear_runtime(&mut self, provider_run_id: &str) {
        self.run_actor_mailbox.clear_runtime(provider_run_id);
        self.run_actor_mailbox.stop_run(provider_run_id);
    }

    pub fn enqueue_structured_prompt_submit(
        &mut self,
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        run: &RuntimeProviderRun,
        mut envelope: crate::prompt_assembly::PromptEnvelope,
    ) -> Result<
        tokio::sync::oneshot::Receiver<crate::provider::ProviderPromptSubmitReceipt>,
        DaemonError,
    > {
        if let Ok(active_run) = self.get_run_mut(run.id()) {
            active_run.clear_terminal_diagnostic();
            active_run.touch_activity();
        }
        if !self.run_uses_structured_prompt_io(run) {
            return Err(DaemonError::LocalTransport {
                operation: "enqueue structured prompt dispatch",
                message: format!(
                    "provider run `{provider_run_id}` does not use structured prompt I/O"
                ),
            });
        }
        if envelope.steering && envelope.steer_prompt_id.is_none() {
            envelope.steer_prompt_id = Some(prompt_id.clone());
        }
        self.run_actor_mailbox.spawn_submit(
            session_id,
            provider_run_id,
            agent_id,
            prompt_id,
            run.clone(),
            envelope,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_structured_utility_prompt(
        &mut self,
        run: &RuntimeProviderRun,
        visible_user_prompt: &str,
        hidden_system_context: &str,
        timeout: std::time::Duration,
        policy: super::super::ProviderUtilityExecutionPolicy,
        admission: Option<crate::provider::ProviderUtilityAdmission>,
        stop: Option<crate::provider::UtilityStop>,
    ) -> Result<std::sync::mpsc::Receiver<Result<String, DaemonError>>, DaemonError> {
        if !self.run_uses_structured_prompt_io(run) {
            return Err(DaemonError::LocalTransport {
                operation: "run structured utility prompt",
                message: format!(
                    "provider run `{}` does not use structured prompt I/O",
                    run.id()
                ),
            });
        }
        let envelope = if policy.sends_bare_prompt() {
            crate::prompt_assembly::PromptEnvelope::new(
                visible_user_prompt,
                hidden_system_context,
                Vec::new(),
                crate::prompt_assembly::PromptManifest::current(),
            )
        } else {
            PromptAssemblyService::from_env()?.assemble_provider_turn(
                run,
                visible_user_prompt,
                Some(hidden_system_context),
                Vec::new(),
                PromptAssemblyMode::UtilityTurn,
            )?
        };
        self.run_actor_mailbox.enqueue_utility(
            run.id().to_string(),
            run.clone(),
            envelope,
            timeout,
            policy,
            admission,
            stop,
        )
    }

    pub fn enqueue_structured_prompt_abort(
        &mut self,
        session_id: String,
        provider_run_id: String,
        prompt_id: String,
    ) -> Result<(), DaemonError> {
        let run = self.get_run(&provider_run_id)?;
        if !self.run_uses_structured_prompt_io(&run) {
            return Err(DaemonError::LocalTransport {
                operation: "enqueue structured prompt abort",
                message: format!(
                    "provider run `{provider_run_id}` does not use structured prompt I/O"
                ),
            });
        }
        self.run_actor_mailbox
            .spawn_abort(session_id, provider_run_id, prompt_id, run)
    }

    pub fn drain_finished_structured_prompt_submit_jobs(
        &mut self,
    ) -> Vec<FinishedProviderPromptSubmitJob> {
        self.run_actor_mailbox.drain_finished_submits()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn recorded_structured_submit_prompts(&self) -> Vec<(String, String, String)> {
        self.run_actor_mailbox.recorded_structured_submit_prompts()
    }

    pub fn schedule_finished_structured_prompt_submit_retry(
        &mut self,
        finished: FinishedProviderPromptSubmitJob,
    ) {
        self.run_actor_mailbox
            .schedule_finished_submit_retry(finished);
    }

    pub fn apply_prompt_submit_acknowledgement(
        &mut self,
        provider_run_id: &str,
        acknowledgement: &crate::provider::ProviderPromptSubmitAcknowledgement,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        run.set_resume_state(acknowledgement.resume_state.clone());
        run.set_provider_session_id(
            acknowledgement
                .resume_state
                .provider_session_id(run.adapter_key())
                .map(str::to_string),
        );
        Ok(run.clone())
    }

    pub fn schedule_finished_structured_output_poll_retry(
        &mut self,
        finished: FinishedProviderOutputPollJob,
    ) {
        self.run_actor_mailbox
            .schedule_finished_output_poll_retry(finished);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_finished_abort_for_test(&self, finished: FinishedProviderPromptAbortJob) {
        self.run_actor_mailbox
            .inject_finished_abort_for_test(finished);
    }

    pub fn drain_finished_structured_prompt_abort_jobs(
        &mut self,
    ) -> Vec<FinishedProviderPromptAbortJob> {
        self.run_actor_mailbox.drain_finished_aborts()
    }

    pub fn enqueue_structured_output_poll(
        &mut self,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let _ = self.record_run_activity(provider_run_id);
        let run = self.get_run(provider_run_id)?;
        if !self.run_uses_structured_prompt_io(&run) {
            return Ok(false);
        }
        self.run_actor_mailbox
            .spawn_output_poll(provider_run_id.to_string(), run)
    }

    #[doc(hidden)]
    pub fn set_output_poll_delay_for_tests(
        &self,
        provider_run_id: &str,
        delay: std::time::Duration,
    ) {
        self.run_actor_mailbox
            .set_output_poll_delay_for_tests(provider_run_id, delay);
    }

    pub fn drain_finished_structured_output_poll_jobs(
        &mut self,
    ) -> Vec<FinishedProviderOutputPollJob> {
        self.run_actor_mailbox.drain_finished_output_polls()
    }

    pub fn output_publication_pending(&self, run_id: &str) -> bool {
        self.run_actor_mailbox.output_publication_pending(run_id)
    }

    pub fn close_prompt_abort_output_admission(&self, run_id: &str) {
        self.run_actor_mailbox
            .close_prompt_abort_output_admission(run_id);
    }

    pub fn queue_cancelled_claude_output(
        &self,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.run_actor_mailbox
            .queue_cancelled_claude_output(run_id, prompt_id)
    }

    pub fn drain_finished_structured_output_poll_jobs_for_run(
        &mut self,
        run_id: &str,
    ) -> Vec<FinishedProviderOutputPollJob> {
        self.run_actor_mailbox
            .drain_finished_output_polls_for_run(run_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_finished_structured_prompt_submit_for_test(
        &mut self,
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        result: Result<crate::provider::ProviderPromptSubmitAcknowledgement, DaemonError>,
    ) {
        self.run_actor_mailbox.push_finished_submit_for_test(
            crate::provider::FinishedProviderPromptSubmitJob {
                session_id,
                provider_run_id,
                agent_id,
                prompt_id,
                result,
                settlement_retry_attempt: 0,
                failure: crate::provider::DeliveryFailureReport::Unreported,
            },
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_opencode_runtime_for_test(&self, run_id: &str, endpoint: &str, session_id: &str) {
        let state = crate::provider::opencode_runtime::OpenCodeRuntimeState::new(
            endpoint.to_string(),
            session_id.to_string(),
            crate::provider::opencode_client::OpenCodeEventSubscription::for_tests(
                std::sync::mpsc::channel().1,
            ),
        );
        self.run_actor_mailbox
            .insert_opencode_runtime(run_id.to_string(), state);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_terminate_like_production_in_tests(&self) {
        self.run_actor_mailbox
            .wait_for_terminate_like_production_in_tests();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn use_manual_output_polls_for_tests(&self) {
        self.run_actor_mailbox.use_manual_output_polls_for_tests();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_probe_for_run(&self, run_id: &str) -> crate::provider::ProviderSubmitProbe {
        self.run_actor_mailbox.submit_probe_for_run(run_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_finished_structured_output_poll_for_test(
        &mut self,
        provider_run_id: String,
        result: Result<Option<ProviderPromptSignalBatch>, DaemonError>,
    ) {
        self.run_actor_mailbox
            .push_finished_output_poll_for_test(FinishedProviderOutputPollJob {
                prompt_identity: crate::provider::ProviderOutputPromptIdentity::InFlightPoll,
                publication: None,
                provider_run_id,
                result,
                settlement_retry_attempt: 0,
            });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn insert_run_for_test(&mut self, run: RuntimeProviderRun) {
        self.runs.insert(run.id().to_string(), run);
    }

    pub fn preview_structured_output_metadata(
        &self,
        provider_run_id: &str,
        batch: &ProviderPromptSignalBatch,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let mut run = self.get_run(provider_run_id)?;
        if let Some(model) = batch.resolved_model.as_deref() {
            let model = if run.adapter_key() == "claude" {
                resolved_claude_model(run.model(), model)
            } else {
                model.to_string()
            };
            run.set_model(model);
        }
        if let Some(variant) = batch.resolved_variant.as_deref() {
            run.set_variant(Some(variant.to_string()));
        }
        if let Some(resume_state) = batch.resolved_resume_state.as_ref() {
            run.set_resume_state(resume_state.clone());
            run.set_provider_session_id(
                resume_state
                    .provider_session_id(run.adapter_key())
                    .map(str::to_string),
            );
        }
        Ok(run)
    }

    pub fn apply_structured_output_metadata(
        &mut self,
        provider_run_id: &str,
        batch: &ProviderPromptSignalBatch,
    ) -> Result<(), DaemonError> {
        let has_terminal_diagnostic = batch
            .terminal_failure
            .as_deref()
            .is_some_and(|message| !message.trim().is_empty());
        if batch.resolved_model.is_none()
            && batch.resolved_variant.is_none()
            && batch.resolved_usage_tokens_total.is_none()
            && batch.resolved_usage.is_none()
            && batch.resolved_resume_state.is_none()
            && !has_terminal_diagnostic
        {
            return Ok(());
        }
        let run = self.get_run_mut(provider_run_id)?;
        let adapter_key = run.adapter_key().to_string();
        if let Some(message) = batch.terminal_failure.as_deref() {
            if !message.trim().is_empty() {
                run.set_terminal_diagnostic(message.to_string());
            }
        }
        if let Some(model) = batch.resolved_model.as_deref() {
            let model = if adapter_key == "claude" {
                resolved_claude_model(run.model(), model)
            } else {
                model.to_string()
            };
            crate::logging::debug_with_fields(
                "daemon.provider.opencode",
                "resolved provider run model from opencode metadata",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "previous_model": run.model(),
                    "resolved_model": model,
                    "source": batch.resolved_model_source,
                }),
            );
            if run.model() != model {
                run.set_model(model);
            }
        }
        if let Some(variant) = batch.resolved_variant.as_deref() {
            if run.variant() != Some(variant) {
                crate::logging::debug_with_fields(
                    "daemon.provider.opencode",
                    "resolved provider run variant from opencode metadata",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "previous_variant": run.variant(),
                        "resolved_variant": variant,
                    }),
                );
                run.set_variant(Some(variant.to_string()));
            }
        }
        if let Some(total_tokens) = batch.resolved_usage_tokens_total {
            if run.usage_tokens_total() != Some(total_tokens) {
                run.set_usage_tokens_total(Some(total_tokens));
            }
        }
        if let Some(usage) = batch.resolved_usage.or_else(|| {
            batch
                .resolved_usage_tokens_total
                .map(ProviderRunTokenUsage::from_total_tokens)
        }) {
            if run.usage() != usage {
                run.set_usage(usage);
            }
        }
        if let Some(resume_state) = batch.resolved_resume_state.as_ref() {
            run.set_resume_state(resume_state.clone());
            run.set_provider_session_id(
                resume_state
                    .provider_session_id(run.adapter_key())
                    .map(str::to_string),
            );
        }
        Ok(())
    }

    pub fn record_terminal_diagnostic(
        &mut self,
        provider_run_id: &str,
        diagnostic: impl Into<String>,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        run.set_terminal_diagnostic(diagnostic);
        Ok(run.clone())
    }

    pub fn record_observed_usage(
        &mut self,
        provider_run_id: &str,
        usage: ProviderRunTokenUsage,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        run.set_usage(usage);
        Ok(run.clone())
    }

    pub fn update_run_selection(
        &mut self,
        provider_run_id: &str,
        model: Option<String>,
        variant: Option<String>,
        clear_variant: bool,
    ) -> Result<RuntimeProviderRun, DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        if let Some(model) = model
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            if run.model() != model {
                run.set_model(model);
            }
        }
        if clear_variant {
            if run.variant().is_some() {
                run.set_variant(None);
            }
        } else if let Some(variant) = variant {
            if run.variant() != Some(variant.as_str()) {
                run.set_variant(Some(variant));
            }
        }
        Ok(run.clone())
    }

    fn apply_opencode_run_selection(
        &mut self,
        provider_run_id: &str,
        selection: OpenCodeRunSelection,
    ) -> Result<(), DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        if let Some(model) = selection.model {
            if run.model() != model {
                run.set_model(model);
            }
        }
        if let Some(variant) = selection.variant {
            if run.variant() != Some(variant.as_str()) {
                run.set_variant(Some(variant));
            }
        }
        Ok(())
    }

    fn apply_claude_run_selection(
        &mut self,
        provider_run_id: &str,
        selection: ClaudeRunSelection,
    ) -> Result<(), DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        if let Some(model) = selection.model {
            let model = normalize_claude_selection_model(&model);
            if run.model() != model {
                run.set_model(model);
            }
        }
        if let Some(variant) = selection.variant {
            if run.variant() != Some(variant.as_str()) {
                run.set_variant(Some(variant));
            }
        }
        Ok(())
    }

    fn apply_antigravity_run_selection(
        &mut self,
        provider_run_id: &str,
        selection: AntigravityRunSelection,
    ) -> Result<(), DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        if let Some(model) = selection.model {
            let model = model
                .strip_prefix("antigravity/")
                .unwrap_or(model.as_str())
                .to_string();
            if run.model() != model {
                run.set_model(model);
            }
        }
        if let Some(variant) = selection.variant {
            if run.variant() != Some(variant.as_str()) {
                run.set_variant(Some(variant));
            }
        }
        Ok(())
    }

    fn apply_codex_run_selection(
        &mut self,
        provider_run_id: &str,
        selection: CodexRunSelection,
    ) -> Result<(), DaemonError> {
        let run = self.get_run_mut(provider_run_id)?;
        if let Some(model) = selection.model {
            let model = model
                .strip_prefix("codex/")
                .unwrap_or(model.as_str())
                .to_string();
            if run.model() != model {
                run.set_model(model);
            }
        }
        if let Some(variant) = selection.variant {
            if run.variant() != Some(variant.as_str()) {
                run.set_variant(Some(variant));
            }
        }
        Ok(())
    }

    pub fn merge_opencode_run_selection(
        run: &RuntimeProviderRun,
        selection: OpenCodeRunSelection,
    ) -> OpenCodeRunSelection {
        OpenCodeRunSelection {
            model: selection.model.or_else(|| Some(run.model().to_string())),
            variant: selection
                .variant
                .or_else(|| run.variant().map(str::to_string)),
        }
    }
}

/// The model Claude reports for a turn, kept on the selection's 1M-token
/// context: Claude names the base model without the `[1m]` it runs.
fn resolved_claude_model(selected: &str, resolved: &str) -> String {
    let resolved = normalize_claude_selection_model(resolved);
    if selected.to_ascii_lowercase().ends_with("[1m]")
        && !resolved.to_ascii_lowercase().ends_with("[1m]")
    {
        format!("{resolved}[1m]")
    } else {
        resolved
    }
}

fn normalize_claude_selection_model(model: &str) -> String {
    model
        .trim()
        .split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn record_initialized_claude_session(run: &mut RuntimeProviderRun, session_id: String) {
    run.set_provider_session_id(Some(session_id));
}

#[cfg(test)]
mod tests {
    use crate::provider::{
        LaunchProviderRequest, ProviderProcessService, ProviderPromptSubmitAcknowledgement,
        ProviderResumeState, RuntimeProviderRun,
    };

    use super::{
        normalize_claude_selection_model, record_initialized_claude_session, CodexRunSelection,
    };

    #[test]
    fn initialized_claude_session_is_not_resumable_until_a_prompt_is_accepted() {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "run-claude",
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "claude".to_string(),
        );

        record_initialized_claude_session(&mut run, "new-session".to_string());

        assert_eq!(run.provider_session_id(), Some("new-session"));
        assert!(
            run.resume_state().claude_session_id().is_none(),
            "Claude does not create the resumable conversation until it accepts the first prompt"
        );
    }

    #[test]
    fn codex_run_selection_strips_provider_prefix_before_updating_run_model() {
        let mut providers = ProviderProcessService::new();
        let outcome = providers
            .start_run_provider_only(LaunchProviderRequest::new(
                "session-1",
                "codex",
                "codex",
                "default",
                "gpt-5.5",
            ))
            .expect("provider run should start");
        let run_id = outcome.run().id().to_string();

        providers
            .apply_codex_run_selection(
                &run_id,
                CodexRunSelection {
                    model: Some("codex/gpt-5.5".to_string()),
                    variant: None,
                },
            )
            .expect("selection should apply");

        let run = providers.get_run(&run_id).expect("run should exist");
        assert_eq!(run.model(), "gpt-5.5");
    }

    #[test]
    fn prompt_submit_acknowledgement_persists_provider_resume_identity() {
        let mut providers = ProviderProcessService::new();
        let run = RuntimeProviderRun::from_control_capability_inference(
            "run-1",
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "codex".to_string(),
        );
        providers.insert_run_for_test(run);
        let acknowledgement = ProviderPromptSubmitAcknowledgement {
            resume_state: ProviderResumeState::from_codex_thread_id("thread-1"),
        };

        let run = providers
            .apply_prompt_submit_acknowledgement("run-1", &acknowledgement)
            .expect("acknowledgement should update the run");

        assert_eq!(run.resume_state().codex_thread_id(), Some("thread-1"));
        assert_eq!(run.provider_session_id(), Some("thread-1"));
    }

    #[test]
    fn a_resolved_claude_model_keeps_the_one_million_token_selection() {
        crate::test_support::isolated_env_test!();
        #[cfg(unix)]
        let _claude = crate::test_support::TestClaudeExecutable::new();
        let mut providers = ProviderProcessService::new();
        let run_id = |providers: &mut ProviderProcessService, model: &str| {
            providers
                .start_run_provider_only(LaunchProviderRequest::new(
                    "session-1",
                    "claude",
                    "claude",
                    "default",
                    model,
                ))
                .expect("provider run should start")
                .run()
                .id()
                .to_string()
        };
        let batch = crate::provider::ProviderPromptSignalBatch {
            resolved_model: Some("claude/claude-sonnet-5-5".to_string()),
            ..Default::default()
        };

        for (selected, resolved) in [
            ("sonnet[1m]", "claude-sonnet-5-5[1m]"),
            ("sonnet", "claude-sonnet-5-5"),
        ] {
            let run_id = run_id(&mut providers, selected);
            let preview = providers
                .preview_structured_output_metadata(&run_id, &batch)
                .expect("preview");
            assert_eq!(preview.model(), resolved);
            providers
                .apply_structured_output_metadata(&run_id, &batch)
                .expect("apply");
            assert_eq!(providers.get_run(&run_id).unwrap().model(), resolved);
        }
    }

    #[test]
    fn claude_selection_models_stay_provider_native() {
        assert_eq!(
            normalize_claude_selection_model("claude/claude-sonnet-4-6"),
            "claude-sonnet-4-6"
        );
        assert_eq!(
            normalize_claude_selection_model("claude/claude/claude-sonnet-4-6"),
            "claude-sonnet-4-6"
        );
        assert_eq!(
            normalize_claude_selection_model("claude-sonnet-4-6"),
            "claude-sonnet-4-6"
        );
    }
}
