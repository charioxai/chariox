//! A leased message can wait in the backing agent's queue with no turn running: the worker's
//! program was replaced while its provider started. It starts with the next message, so a stop
//! has to take it out of the queue. One that waits for memory is not here at all, only its receipt.
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::session::{PromptCancellation, PromptStatus};
use crate::transport::relay_peer::LeasedPromptRejection;

use super::RemoteLeaseRuntime;

impl RemoteLeaseRuntime<'_> {
    /// Closes the exact home prompt that this worker answered with a wait for memory. The home
    /// holds it, but one more copy may be on its way: that one is refused from here on.
    pub fn refuse_prompt_waiting_for_memory(
        &mut self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        let waits = self
            .app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .is_some_and(|record| {
                record.receipt.execution_lease_id == leased_agent.lease_id
                    && record.receipt.phase == WorkerPromptReceiptPhase::WaitingForMemory
            });
        if waits {
            self.update_leased_prompt_receipt(
                &leased_agent.id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::NotReceived),
                None,
            )?;
        }
        Ok(waits)
    }

    /// Ends the exact home prompt while it waits in the queue; `None` when it does not wait there.
    /// Its provider never got it, so no completion follows: its receipt says that it is over.
    pub fn stop_queued_leased_prompt(
        &mut self,
        leased_agent: &LeasedAgent,
        home_prompt_id: &str,
    ) -> Result<Option<PromptCancellation>, DaemonError> {
        let session_id = &leased_agent.backing_session_id;
        let agent_id = &leased_agent.backing_agent_id;
        let Some(mut record) = self
            .app
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .filter(|record| {
                record.receipt.execution_lease_id == leased_agent.lease_id
                    && record.receipt.phase == WorkerPromptReceiptPhase::Accepted
            })
            .cloned()
        else {
            return Ok(None);
        };
        let Some(backing_prompt_id) = record.backing_prompt_id.clone() else {
            return Ok(None);
        };
        let session = self.app.sessions.get_session(session_id)?;
        let (_, queued) = self.app.prompt_state_owner.state_parts(&session, agent_id);
        let Some(position) = queued
            .iter()
            .position(|prompt| prompt.id() == backing_prompt_id)
        else {
            return Ok(None);
        };
        // Taken out first: from here on nothing starts it.
        let Some(mut prompt) = self.app.prompt_state_owner.remove_queued_prompt(
            &session,
            agent_id,
            &backing_prompt_id,
        ) else {
            return Ok(None);
        };
        record.receipt.phase =
            WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::NotReceived);
        if let Err(error) = self.app.worker_prompt_receipts.persist(record) {
            self.app
                .prompt_state_owner
                .restore_queued_prompt(&session, agent_id, position, prompt);
            return Err(error);
        }
        self.app
            .mirror_prompt_owner_agent_state(session_id, agent_id)?;
        self.app.leased_workflow_turns.remove(&backing_prompt_id);
        let _ = self.settle_queued_leased_prompt_steers(&backing_prompt_id, false);
        if let Some(agent) = self
            .app
            .leased_agents
            .get_mut(&leased_agent.id)
            .filter(|agent| agent.active_home_prompt_id.as_deref() == Some(home_prompt_id))
        {
            agent.active_home_prompt_id = None;
            agent.active_home_prompt_started_at_ms = None;
        }
        prompt.set_status(PromptStatus::Cancelled);
        Ok(Some(PromptCancellation {
            prompt,
            started_next: None,
        }))
    }

    /// The start this message waited for failed, and the home ends it with the run's failure. It
    /// leaves the queue here, or it would run in front of the person's next message.
    ///
    /// `relaunch_error` is why no replacement of `run` starts. The run keeps it as its failure, or
    /// the home would wait for the outcome of a turn that nothing runs any more.
    pub fn drop_prompt_queued_for_failed_start(
        &mut self,
        run: &crate::provider::RuntimeProviderRun,
        relaunch_error: Option<&DaemonError>,
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = run.agent_instance_id() else {
            return Ok(());
        };
        let Some(leased_agent_id) = self
            .app
            .leased_agents
            .values()
            .find(|leased| {
                leased.backing_session_id == run.session_id() && leased.backing_agent_id == agent_id
            })
            .map(|leased| leased.id.clone())
        else {
            return Ok(());
        };
        // Before the queue is read: a prompt that enters it only now looks for this failure itself.
        if let Some(error) = relaunch_error.filter(|_| run.terminal_diagnostic().is_none()) {
            let failed = self.app.providers.record_terminal_diagnostic(
                run.id(),
                crate::provider::provider_launch_failure_diagnostic(run.id(), error, None),
            )?;
            self.app.update_provider_run_projection(failed);
        }
        let session = self.app.sessions.get_session(run.session_id())?;
        let (_, queued) = self.app.prompt_state_owner.state_parts(&session, agent_id);
        // A receipt keeps the run the prompt was admitted for, also when a relaunch replaced that
        // run. With no live run left, nothing starts such a prompt any more either.
        let no_live_run = self
            .app
            .providers
            .get_run_for_agent(run.session_id(), agent_id)
            .is_none();
        for prompt in &queued {
            let waited_for_run = self
                .app
                .worker_prompt_receipts
                .accepted_run(&leased_agent_id, prompt.id())
                .is_some_and(|admitted| no_live_run || admitted == run.id());
            if waited_for_run {
                self.app
                    .prompt_state_owner
                    .remove_queued_prompt(&session, agent_id, prompt.id());
                self.app.leased_workflow_turns.remove(prompt.id());
                let _ = self.settle_queued_leased_prompt_steers(prompt.id(), false);
            }
        }
        self.app
            .mirror_prompt_owner_agent_state(run.session_id(), agent_id)?;
        Ok(())
    }
}
