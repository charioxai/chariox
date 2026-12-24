use std::collections::BTreeMap;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc as tokio_mpsc, OwnedSemaphorePermit, Semaphore};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::{ProviderUtilityExecutionPolicy, RuntimeProviderRun};

use super::command_execution::{
    execute_abort_command, execute_output_poll_command, execute_selection_sync_command,
    execute_submit_command, execute_terminate_command, execute_utility_command,
};
use super::finished_jobs::{
    push_finished_abort, push_finished_output_poll, push_finished_selection_sync,
    push_finished_submit, FinishedProviderOutputPollJob, FinishedProviderPromptAbortJob,
    FinishedProviderPromptSubmitJob, FinishedProviderRunSelectionSyncJob,
};
use super::in_flight::ProviderRunInFlightState;
use super::native_interaction::ProviderNativeInteractionBridgeStore;
use super::runtime_slots::ProviderRunRuntimeRegistry;
use super::{ProviderPromptSubmitReceipt, ProviderRunActorCompletionSignal};

const PROVIDER_RUN_COMMAND_QUEUE_LIMIT: usize = 64;

pub(super) fn provider_actor_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("chariox-provider-actor")
            .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .enable_all()
            .build()
            .expect("provider actor runtime should start")
    })
}

pub(super) enum ProviderRunActorCommand {
    Submit {
        session_id: String,
        provider_run_id: String,
        agent_id: String,
        prompt_id: String,
        run: RuntimeProviderRun,
        envelope: PromptEnvelope,
        acceptance: tokio::sync::oneshot::Sender<ProviderPromptSubmitReceipt>,
    },
    Utility {
        provider_run_id: String,
        run: RuntimeProviderRun,
        envelope: PromptEnvelope,
        timeout: Duration,
        policy: ProviderUtilityExecutionPolicy,
        admission: Option<crate::provider::ProviderUtilityAdmission>,
        cancellation: Option<super::utility_cancellation::MetadataUtilityCancellation>,
        response: mpsc::Sender<Result<String, DaemonError>>,
    },
    Abort {
        session_id: String,
        provider_run_id: String,
        prompt_id: String,
        run: RuntimeProviderRun,
    },
    Terminate {
        provider_run_id: String,
        run: RuntimeProviderRun,
        ending: super::RunEnding,
        completion: mpsc::Sender<()>,
        publication: super::OutputPublicationClaim,
        /// Dropped once the stop is over.
        stopping: super::command_enqueue::StoppingRun,
    },
    SyncSelection {
        provider_run_id: String,
        run: RuntimeProviderRun,
    },
    PollOutput {
        provider_run_id: String,
        run: RuntimeProviderRun,
        output_poll_delay: Duration,
        publication: super::OutputPublicationClaim,
    },
    PublishClaudePlan {
        run: RuntimeProviderRun,
        prompt_id: String,
        tool_use_id: Option<String>,
        plan: String,
        response: tokio::sync::oneshot::Sender<Result<(), String>>,
        publication: super::OutputPublicationClaim,
    },
    Stop,
}

#[derive(Clone)]
pub(super) struct ProviderRunWorkerDeps {
    pub(super) native_interaction_bridge: ProviderNativeInteractionBridgeStore,
    pub(super) runtime_registry: ProviderRunRuntimeRegistry,
    pub(super) in_flight: ProviderRunInFlightState,
    pub(super) finished_submits: Arc<Mutex<Vec<FinishedProviderPromptSubmitJob>>>,
    pub(super) finished_aborts: Arc<Mutex<Vec<FinishedProviderPromptAbortJob>>>,
    pub(super) finished_selection_syncs: Arc<Mutex<Vec<FinishedProviderRunSelectionSyncJob>>>,
    pub(super) finished_output_polls: Arc<Mutex<Vec<FinishedProviderOutputPollJob>>>,
    pub(super) output_publications: super::finished_jobs::OutputPublications,
    pub(super) completion_signal: ProviderRunActorCompletionSignal,
    pub(super) output_poll_delays: Arc<Mutex<BTreeMap<String, Duration>>>,
    pub(super) blocking_executor_permits: Arc<Semaphore>,
}

impl ProviderRunWorkerDeps {
    pub(super) fn spawn(
        self,
        provider_run_id: String,
    ) -> tokio_mpsc::Sender<ProviderRunActorCommand> {
        let (tx, mut rx) = tokio_mpsc::channel(PROVIDER_RUN_COMMAND_QUEUE_LIMIT);
        provider_actor_runtime().spawn(async move {
            while let Some(command) = rx.recv().await {
                let Ok(permit) = Arc::clone(&self.blocking_executor_permits)
                    .acquire_owned()
                    .await
                else {
                    break;
                };
                let worker = self.clone();
                match tokio::task::spawn_blocking(move || worker.execute(command, permit)).await {
                    Ok(true) | Err(_) => break,
                    Ok(false) => {}
                }
            }
            crate::logging::info_with_fields(
                "daemon.provider_run_actor",
                "provider run actor worker stopped",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                }),
            );
        });
        tx
    }

    fn execute(&self, command: ProviderRunActorCommand, _permit: OwnedSemaphorePermit) -> bool {
        let _cpu = crate::runtime::cpu_attribution::CpuScope::enter(
            crate::runtime::cpu_attribution::CpuSubsystem::ProviderRuns,
        );
        match command {
            ProviderRunActorCommand::Submit {
                session_id,
                provider_run_id,
                agent_id,
                prompt_id,
                run,
                envelope,
                acceptance,
            } => {
                let result =
                    execute_submit_command(&self.runtime_registry, run, envelope, &prompt_id);
                let receipt = ProviderPromptSubmitReceipt::from_result(&result);
                self.in_flight.clear_prompt_io_in_flight(&provider_run_id);
                let finished = FinishedProviderPromptSubmitJob {
                    session_id,
                    provider_run_id: provider_run_id.clone(),
                    agent_id,
                    prompt_id,
                    result,
                    settlement_retry_attempt: 0,
                    failure: crate::provider::DeliveryFailureReport::Unreported,
                };
                push_finished_submit(&self.finished_submits, finished);
                self.completion_signal.record_completion(&provider_run_id);
                let _ = acceptance.send(receipt);
            }
            ProviderRunActorCommand::Abort {
                session_id,
                provider_run_id,
                prompt_id,
                run,
            } => {
                let result = execute_abort_command(&self.runtime_registry, run);
                self.in_flight.clear_prompt_io_in_flight(&provider_run_id);
                let finished = FinishedProviderPromptAbortJob {
                    session_id,
                    provider_run_id: provider_run_id.clone(),
                    prompt_id,
                    result,
                };
                push_finished_abort(&self.finished_aborts, finished);
                self.completion_signal.record_completion(&provider_run_id);
            }
            ProviderRunActorCommand::Utility {
                provider_run_id,
                run,
                envelope,
                timeout,
                policy,
                cancellation,
                admission,
                response,
            } => {
                let result = execute_utility_command(
                    &self.runtime_registry,
                    run,
                    envelope,
                    timeout,
                    policy,
                    cancellation,
                    admission,
                );
                let _ = response.send(result);
                self.in_flight.clear_prompt_io_in_flight(&provider_run_id);
            }
            ProviderRunActorCommand::Terminate {
                provider_run_id,
                run,
                ending,
                completion,
                publication,
                stopping,
            } => {
                if let Err(error) = execute_terminate_command(&self.runtime_registry, run, ending) {
                    crate::logging::error_with_fields(
                        "daemon.provider_run_actor",
                        "structured provider termination abort failed",
                        serde_json::json!({
                            "provider_run_id": provider_run_id,
                            "error": error.to_string(),
                        }),
                    );
                }
                // Terminate marks nothing: the run is gone, so what was queued for it is too.
                self.in_flight.reset_prompt_io_in_flight(&provider_run_id);
                self.output_poll_delays
                    .lock()
                    .expect("provider output poll delay map poisoned")
                    .remove(&provider_run_id);
                // Nothing polls this run again: what it still owes the history goes out now.
                let closing_chunks = self
                    .runtime_registry
                    .take_claude_closing_chunks(&provider_run_id);
                if !closing_chunks.is_empty() {
                    push_finished_output_poll(
                        &self.finished_output_polls,
                        &self.output_publications,
                        FinishedProviderOutputPollJob {
                            prompt_identity: super::ProviderOutputPromptIdentity::InFlightPoll,
                            publication: Some(publication),
                            provider_run_id: provider_run_id.clone(),
                            result: Ok(Some(crate::provider::ProviderPromptSignalBatch {
                                chunks: closing_chunks,
                                ..Default::default()
                            })),
                            settlement_retry_attempt: 0,
                        },
                    );
                }
                self.runtime_registry
                    .clear_runtime_state(&provider_run_id, true);
                drop(stopping);
                let _ = completion.send(());
                return true;
            }
            ProviderRunActorCommand::SyncSelection {
                provider_run_id,
                run,
            } => {
                let result =
                    execute_selection_sync_command(&self.runtime_registry, &provider_run_id, &run);
                let finished = FinishedProviderRunSelectionSyncJob {
                    provider_run_id: provider_run_id.clone(),
                    result,
                };
                push_finished_selection_sync(&self.finished_selection_syncs, finished);
                self.completion_signal.record_completion(&provider_run_id);
            }
            ProviderRunActorCommand::PollOutput {
                provider_run_id,
                run,
                output_poll_delay,
                publication,
            } => {
                let result = execute_output_poll_command(
                    &self.native_interaction_bridge,
                    &self.runtime_registry,
                    &run,
                    output_poll_delay,
                );
                let finished = FinishedProviderOutputPollJob {
                    prompt_identity: super::ProviderOutputPromptIdentity::InFlightPoll,
                    publication: Some(publication),
                    provider_run_id: provider_run_id.clone(),
                    result,
                    settlement_retry_attempt: 0,
                };
                // The result is there to apply before the poll stops counting
                // as in flight: a kernel stopping waits for the latter.
                push_finished_output_poll(
                    &self.finished_output_polls,
                    &self.output_publications,
                    finished,
                );
                self.in_flight.clear_output_poll_in_flight(&provider_run_id);
                self.completion_signal.record_completion(&provider_run_id);
            }
            ProviderRunActorCommand::PublishClaudePlan {
                run,
                prompt_id,
                tool_use_id,
                plan,
                response,
                publication,
            } => {
                let run_id = run.id().to_string();
                let (batch, result) = super::command_execution::execute_claude_plan_proposal(
                    &self.runtime_registry,
                    &run,
                    tool_use_id.as_deref(),
                    &plan,
                );
                push_finished_output_poll(
                    &self.finished_output_polls,
                    &self.output_publications,
                    FinishedProviderOutputPollJob {
                        prompt_identity: super::ProviderOutputPromptIdentity::Captured(prompt_id),
                        publication: Some(publication),
                        provider_run_id: run_id.clone(),
                        result: Ok(Some(batch)),
                        settlement_retry_attempt: 0,
                    },
                );
                self.in_flight.clear_plan_publication_in_flight(&run_id);
                self.completion_signal.record_completion(&run_id);
                let receipt = result.map_err(|error| error.to_string());
                let _ = response.send(receipt);
            }
            ProviderRunActorCommand::Stop => return true,
        }
        false
    }
}

#[cfg(test)]
mod tests {
    /// A steer into a Codex turn overflowed the actor's default 2 MiB stack and aborted the
    /// kernel.
    #[cfg(target_os = "linux")]
    #[test]
    fn provider_actor_workers_run_on_the_kernel_runtime_stack() {
        use super::provider_actor_runtime;
        use crate::test_support::{current_thread_stack_size, rerun_without_min_stack};

        let test = "provider::run_actor::worker::tests::provider_actor_workers_run_on_the_kernel_runtime_stack";
        if !rerun_without_min_stack(test) {
            return;
        }
        let size = provider_actor_runtime().block_on(async {
            tokio::spawn(async { current_thread_stack_size() })
                .await
                .unwrap()
        });
        assert!(
            size >= crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "provider actor worker stack is {size} bytes"
        );
    }
}
