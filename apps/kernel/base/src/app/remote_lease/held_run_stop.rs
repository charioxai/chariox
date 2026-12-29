//! A leased child's provider run can keep working after its home turn ended: a background
//! command still runs, or the provider's own follow-up turn executes. The home that gave up on
//! that run owes the worker a stop for it, and no home prompt names it any more.
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::provider::ProviderRunState;
use crate::session::{PromptCancellation, PromptQueueItem, PromptStatus};
use crate::transport::relay_peer::LeasedPromptRejection;

use super::RemoteLeaseRuntime;

impl RemoteLeaseRuntime<'_> {
    /// Stops the exact run of the exact home prompt when the agent has no active home prompt and
    /// the run is still doing work; `None` leaves every other cancellation to the prompt-bound path.
    pub fn stop_run_working_without_a_prompt(
        &mut self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<Option<PromptCancellation>, DaemonError> {
        if leased_agent.active_home_prompt_id.is_some() {
            return Ok(None);
        }
        let Some(run) = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        ) else {
            return Ok(None);
        };
        if run.id() != worker_provider_run_id || run.state() == ProviderRunState::Ended {
            return Ok(None);
        }
        // The run is reused by later prompts: the stop belongs to the prompt whose turn the run
        // outlived, and a stop for an earlier one finds its turn long settled.
        let Some(completion) = leased_agent
            .replayable_completion
            .as_ref()
            .filter(|completion| completion.provider_run_id == worker_provider_run_id)
        else {
            return Ok(None);
        };
        if completion.home_prompt_id.as_deref() != Some(home_prompt_id) {
            // A prompt this worker accepted and that is not the one the run outlived has
            // finished; a stop naming a prompt the worker never saw stays an error.
            return if self.leased_prompt_receipt_recorded(&leased_agent.id, home_prompt_id) {
                Err(DaemonError::NoActivePrompt {
                    session_id: leased_agent.backing_session_id.clone(),
                })
            } else {
                Ok(None)
            };
        }
        if !self.run_works_after_its_turn(leased_agent, &run, completion.completed_at_ms)? {
            return Ok(None);
        }
        self.terminate_backing_provider_runtime(leased_agent);
        Ok(Some(PromptCancellation {
            prompt: PromptQueueItem::new(
                home_prompt_id,
                "",
                leased_agent.backing_agent_id.as_str(),
                "",
                PromptStatus::Cancelled,
            ),
            started_next: None,
        }))
    }

    /// The run a stop for a home prompt has to reach when it names `named_run`. After more than one
    /// relaunch the home can name a run in between, which no receipt knows: the kept ending of
    /// this very prompt says on which run its turn ended.
    pub fn run_a_stop_means(
        &self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
        named_run: &str,
    ) -> String {
        let successor = self.successor_provider_run_id(leased_agent, named_run);
        if successor != named_run || leased_agent.active_home_prompt_id.is_some() {
            return successor;
        }
        leased_agent
            .replayable_completion
            .as_ref()
            .filter(|completion| {
                completion.home_prompt_id.as_deref() == Some(home_prompt_id)
                    && self.app.providers.get_run(named_run).is_ok_and(|run| {
                        run.session_id() == leased_agent.backing_session_id
                            && run.agent_instance_id()
                                == Some(leased_agent.backing_agent_id.as_str())
                            && run.state() == ProviderRunState::Ended
                    })
            })
            .map_or(successor, |completion| completion.provider_run_id.clone())
    }

    /// Whether `run` still does work of a turn that ended at `completed_at_ms`.
    fn run_works_after_its_turn(
        &self,
        leased_agent: &LeasedAgent,
        run: &crate::provider::RuntimeProviderRun,
        completed_at_ms: u64,
    ) -> Result<bool, DaemonError> {
        let background_command_runs = !crate::app::live_running_background_calls(
            self.app
                .operational_history_store()
                .load_provider_tool_entries_for_run(&leased_agent.backing_session_id, run.id())?,
            &self.app.providers,
            run.id(),
        )
        .is_empty();
        Ok(background_command_runs || run.last_output_at_ms() > completed_at_ms)
    }

    /// The leased agent's turn whose provider was asked to stop and which is not over yet.
    pub fn leased_turn_being_stopped(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<Option<crate::app::KernelPromptAbortDispatch>, DaemonError> {
        let Some(leased_agent) = self.app.leased_agents.get(leased_agent_id) else {
            return Ok(None);
        };
        let session_id = leased_agent.backing_session_id.clone();
        let agent_id = leased_agent.backing_agent_id.clone();
        let prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)?
            .filter(|prompt| prompt.status() == PromptStatus::Cancelling);
        let run = self.app.providers.get_run_for_agent(&session_id, &agent_id);
        Ok(prompt
            .zip(run)
            .map(|(prompt, run)| crate::app::KernelPromptAbortDispatch {
                session_id,
                provider_run_id: run.id().to_string(),
                prompt_id: prompt.id().to_string(),
                source_attachment_id: prompt.source_attachment_id().to_string(),
                pty_input: b"\x03",
            }))
    }

    /// Whether the turn of a home prompt that is not the agent's active one is over here for
    /// certain. The worker's own prompt of it decides, not the run the home names: a relaunch can
    /// have changed that run, and the home may never have known it. The home sends its next
    /// message on this answer, so whatever may still start, run or write is not certain. A prompt
    /// recorded as never received is: its provider never got it, and its receipt keeps a late copy
    /// out.
    pub fn leased_turn_is_certainly_over(
        &self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        if leased_agent.active_home_prompt_id.as_deref() == Some(home_prompt_id) {
            return Ok(false);
        }
        let Some(record) = self
            .app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .filter(|record| record.receipt.execution_lease_id == leased_agent.lease_id)
        else {
            return Ok(false);
        };
        let never_received = match record.receipt.phase {
            WorkerPromptReceiptPhase::Accepted => false,
            WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::NotReceived) => true,
            _ => return Ok(false),
        };
        let Some(backing_prompt_id) = record.backing_prompt_id.clone() else {
            return Ok(never_received);
        };
        let session_id = &leased_agent.backing_session_id;
        let agent_id = &leased_agent.backing_agent_id;
        if self
            .held_turn_recovery(session_id, agent_id, &backing_prompt_id)
            .is_some()
        {
            return Ok(false);
        }
        let session = self.app.sessions.get_session(session_id)?;
        let prompts = &self.app.prompt_state_owner;
        let (active, queued) = {
            // A turn whose removal is being written may come back, and one whose end is not
            // published yet may still have output to store.
            let _writes = prompts.lock_prompt_state_writes();
            if prompts.holds_ended_turn(session_id, agent_id) {
                return Ok(false);
            }
            prompts.state_parts(&session, agent_id)
        };
        if active
            .iter()
            .chain(&queued)
            .any(|prompt| prompt.id() == backing_prompt_id)
        {
            return Ok(false);
        }
        let Some(completion) = leased_agent
            .replayable_completion
            .as_ref()
            .filter(|completion| completion.home_prompt_id.as_deref() == Some(home_prompt_id))
        else {
            return Ok(true);
        };
        let Some(run) = self.app.providers.get_run_for_agent(session_id, agent_id) else {
            return Ok(true);
        };
        Ok(run.id() != completion.provider_run_id
            || run.state() == ProviderRunState::Ended
            || !self.run_works_after_its_turn(leased_agent, &run, completion.completed_at_ms)?)
    }
}
