//! MP-08 / MP-10 / MP-11 A10-S04: losing a worker's connection does not stop its
//! run. The home ends the turn and wakes its waiters, then keeps the worker's
//! run as a stored obligation until the worker has been told to stop it. Nothing
//! the home can see proves a worker stopped on its own: only a worker enforces
//! its own lease ceiling, and an ordinary kernel enforces none, so neither
//! elapsed time nor the removal of the agent or its Room ends the obligation.
//! It belongs to the exact lease and run, not to the Room, and is swept without it.
use super::remote_prompt_lifecycle_runtime::remote_prompt_cancellation_should_treat_as_settled;
use super::remote_prompt_stop_runtime::{AskedWorker, WorkerStopAnswer};
use super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_retry_transport;
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, UnstoppedWorkerRun, WorkerStopMutation};
use crate::transport::relay_peer::LeasedPromptReceiptPhase;

/// No worker names a run like this: a stop with it only finds out whether the worker still holds
/// the leased agent.
const NO_RUN: &str = "no-run";

/// Longest wait between two attempts to reach a worker that does not answer.
const MAX_RETRY_DELAY_MS: u64 = 10 * 60 * 1_000;

impl KernelRuntimeState {
    /// Stores the obligation. It must be stored before the home settles the
    /// turn: once the turn is settled nothing else knows the worker's run.
    pub fn open_worker_stop_obligation(
        &self,
        room_id: &str,
        agent_id: &str,
        binding: &crate::agent::RemoteAgentBinding,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::WorkerStop(WorkerStopMutation::Open(
                UnstoppedWorkerRun {
                    binding: binding.clone(),
                    room_id: room_id.to_string(),
                    agent_id: agent_id.to_string(),
                    home_prompt_id: home_prompt_id.to_string(),
                    worker_provider_run_id: worker_provider_run_id.to_string(),
                    attempts: 0,
                    next_attempt_ms: 0,
                    taken: false,
                },
            )))
            .map(|_| ())
    }

    /// Asks each worker to cancel the run the home gave up on, until it answers: it
    /// no longer holds the run or its leased agent, which ends the obligation, or it
    /// took the stop. A taken one stays stored, across a home restart, until the
    /// agent's next message has seen the run's end. Any other answer, including
    /// none, is asked again, spaced further apart after each failure.
    pub async fn discharge_worker_stop_obligations(&self, now: u64) -> Result<(), DaemonError> {
        let due: Vec<_> = self
            .owned
            .durable_state_store
            .unstopped_worker_runs()?
            .into_iter()
            .filter(|run| run.next_attempt_ms <= now && self.home_turn_is_settled(run))
            .collect();
        let (taken, due): (Vec<_>, Vec<_>) = due.into_iter().partition(|run| run.taken);
        for run in taken {
            // The next message of an agent that is gone never comes.
            if self.owned.agent_store.get_agent(&run.agent_id).is_err() {
                self.discharge_worker_stop(run)?;
            }
        }
        let attempts = futures_util::future::join_all(due.into_iter().map(|run| async move {
            let asked = self.ask_worker_to_stop(&run).await;
            let answer = self
                .take_rest_of_stopped_run(&run, asked, None)
                .await
                .unwrap_or(WorkerStopAnswer::Unknown);
            (run, answer)
        }))
        .await;
        for (run, answer) in attempts {
            // An unknown turn is asked for once more: a worker that has just come back may still
            // restore it.
            let sweep = crate::durable_state::agent_lifecycle::SWEEP_MS;
            let mutation = match answer {
                WorkerStopAnswer::Stopped => WorkerStopMutation::Discharge(run),
                WorkerStopAnswer::Stopping => WorkerStopMutation::Take(run),
                WorkerStopAnswer::Absent if run.attempts > 0 => WorkerStopMutation::Discharge(run),
                WorkerStopAnswer::Absent => WorkerStopMutation::Retry {
                    run,
                    next_attempt_ms: now.saturating_add(sweep),
                },
                WorkerStopAnswer::Silent | WorkerStopAnswer::Unknown => {
                    let delay = sweep
                        .saturating_mul(1 << run.attempts.min(10))
                        .min(MAX_RETRY_DELAY_MS);
                    WorkerStopMutation::Retry {
                        run,
                        next_attempt_ms: now.saturating_add(delay),
                    }
                }
            };
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::WorkerStop(mutation))?;
        }
        Ok(())
    }

    /// Tells the worker to stop one run.
    pub async fn ask_worker_to_stop(&self, run: &UnstoppedWorkerRun) -> AskedWorker {
        let mut worker_provider_run_id =
            Some(run.worker_provider_run_id.clone()).filter(|run| !run.is_empty());
        let named = worker_provider_run_id.is_some();
        let answer = self
            .stop_answer(run, named, &mut worker_provider_run_id)
            .await;
        AskedWorker {
            answer,
            worker_provider_run_id,
        }
    }

    async fn stop_answer(
        &self,
        run: &UnstoppedWorkerRun,
        named: bool,
        worker_provider_run_id: &mut Option<String>,
    ) -> WorkerStopAnswer {
        // Row 1925: a turn that is over can have left a command running, and only a stop that names
        // its run reaches that. The home knew no run until this receipt named it.
        let mut turn_is_over = false;
        if !named {
            match self
                .stopped_prompt_receipt(run, worker_provider_run_id)
                .await
            {
                // A worker that lost the agent with everything it stored refuses the question.
                WorkerStopAnswer::Stopping | WorkerStopAnswer::Unknown => {}
                WorkerStopAnswer::Stopped if worker_provider_run_id.is_some() => {
                    turn_is_over = true;
                }
                settled => return settled,
            }
        }
        let cancelled_run = worker_provider_run_id
            .clone()
            .unwrap_or_else(|| NO_RUN.to_string());
        match self
            .peer_request_to_worker(
                run.binding.clone(),
                RelayPeerRequest::CancelLeasedPrompt {
                    leased_agent_id: run.binding.leased_agent_id.clone(),
                    home_prompt_id: run.home_prompt_id.clone(),
                    worker_provider_run_id: cancelled_run,
                },
            )
            .await
        {
            Ok(Ok(RelayPeerResponse::LeasedPromptCancelled { .. })) => WorkerStopAnswer::Stopping,
            Ok(Err(error))
                if remote_prompt_cancellation_should_treat_as_settled(&error)
                    && !error.is_no_active_prompt() =>
            {
                WorkerStopAnswer::Stopped
            }
            // A worker that does not run this prompt refuses the stop; its receipt says whether
            // the prompt is over there or never reached it (a lease renewed since).
            Ok(Err(error)) if !remote_prompt_error_should_retry_transport(&error) => {
                let receipt = if named {
                    self.stopped_prompt_receipt(run, worker_provider_run_id)
                        .await
                } else if turn_is_over {
                    WorkerStopAnswer::Stopped
                } else {
                    // Read just now.
                    WorkerStopAnswer::Stopping
                };
                match receipt {
                    WorkerStopAnswer::Stopped | WorkerStopAnswer::Silent => receipt,
                    _ if error.is_no_active_prompt() => WorkerStopAnswer::Absent,
                    _ => WorkerStopAnswer::Unknown,
                }
            }
            other => worker_did_not_settle(&other),
        }
    }

    /// What the worker's receipt says about a stopped prompt, and the run it names. `Stopping`:
    /// accepted and not over. Asking also keeps a prompt the worker never got from being admitted
    /// there later.
    async fn stopped_prompt_receipt(
        &self,
        run: &UnstoppedWorkerRun,
        worker_provider_run_id: &mut Option<String>,
    ) -> WorkerStopAnswer {
        let receipt = match self
            .peer_request_to_worker(
                run.binding.clone(),
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id: run.binding.leased_agent_id.clone(),
                    home_prompt_id: run.home_prompt_id.clone(),
                    execution_lease_id: run.binding.execution_lease_id.clone(),
                },
            )
            .await
        {
            Ok(Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(receipt),
            })) if receipt.home_prompt_id == run.home_prompt_id => receipt,
            Ok(Err(error)) if remote_prompt_cancellation_should_treat_as_settled(&error) => {
                return WorkerStopAnswer::Stopped;
            }
            other => return worker_did_not_settle(&other),
        };
        if !receipt.worker_provider_run_id.is_empty() {
            *worker_provider_run_id = Some(receipt.worker_provider_run_id);
        }
        match receipt.phase {
            LeasedPromptReceiptPhase::Completed
            | LeasedPromptReceiptPhase::AdmissionRejected(_) => WorkerStopAnswer::Stopped,
            // A prompt that waits for memory there is not over: a copy of it may still be on its
            // way. The stop closes its receipt.
            _ if worker_provider_run_id.is_none() => WorkerStopAnswer::Unknown,
            _ => WorkerStopAnswer::Stopping,
        }
    }

    pub fn discharge_worker_stop(&self, run: UnstoppedWorkerRun) -> Result<(), DaemonError> {
        self.discharge_worker_stop_with_projection_ack(run, None)
    }

    pub(super) fn discharge_worker_stop_with_projection_ack(
        &self,
        run: UnstoppedWorkerRun,
        projection_sequence: Option<u64>,
    ) -> Result<(), DaemonError> {
        let mutation = match projection_sequence {
            Some(sequence) => WorkerStopMutation::DischargeWithProjectionAck { run, sequence },
            None => WorkerStopMutation::Discharge(run),
        };
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::WorkerStop(mutation))
            .map(|_| ())
    }

    /// The home turn the worker run belonged to is no longer active: the
    /// obligation is stored before the home settles it, and a crash in between
    /// leaves a turn that is still being recovered.
    pub(crate) fn home_turn_is_settled(&self, run: &UnstoppedWorkerRun) -> bool {
        let Ok(session) = self.owned.session_store.get_session(&run.room_id) else {
            return true;
        };
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &run.agent_id)
            .is_none_or(|prompt| prompt.id() != run.home_prompt_id)
    }
}

pub fn same_stop(left: &UnstoppedWorkerRun, right: &UnstoppedWorkerRun) -> bool {
    left.binding.execution_lease_id == right.binding.execution_lease_id
        && left.home_prompt_id == right.home_prompt_id
        && left.worker_provider_run_id == right.worker_provider_run_id
}

/// Whether a worker that did not settle the stop was out of reach or said something else.
pub fn worker_did_not_settle(
    answer: &Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed>,
) -> WorkerStopAnswer {
    match answer {
        Err(_) => WorkerStopAnswer::Silent,
        Ok(Err(error))
            if error.is_peer_answer_lost() || remote_prompt_error_should_retry_transport(error) =>
        {
            WorkerStopAnswer::Silent
        }
        Ok(_) => WorkerStopAnswer::Unknown,
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    /// The runs whose worker still has to be told to stop them.
    pub fn unstopped_worker_runs_for_test(&self) -> usize {
        self.owned
            .durable_state_store
            .unstopped_worker_runs()
            .unwrap()
            .iter()
            .filter(|run| !run.taken)
            .count()
    }

    /// The state of the task that `prompt_id` of a leased agent works on.
    pub fn turn_task_state_for_test(
        &self,
        room_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<crate::durable_state::agent_lifecycle::ExecutionState> {
        self.owned
            .durable_state_store
            .agent_turn_task(room_id, agent_id, prompt_id)
            .unwrap()
            .map(|task| task.state)
    }

    pub fn projected_run_state_for_test(
        &self,
        projected_run_id: &str,
    ) -> Option<crate::provider::ProviderRunState> {
        self.owned
            .provider_run_projection
            .get(projected_run_id)
            .map(|run| run.state())
    }

    pub fn next_unstopped_worker_attempt_ms_for_test(&self) -> Option<u64> {
        self.owned
            .durable_state_store
            .unstopped_worker_runs()
            .unwrap()
            .into_iter()
            .map(|run| run.next_attempt_ms)
            .min()
    }
}
