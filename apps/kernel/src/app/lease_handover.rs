//! A hot reload keeps the agents this worker runs for other kernels. Leases, leased agents and
//! their hidden backing Rooms live only in memory, so the stopping program writes them into the
//! handover and the next one takes them back before it serves anyone: the home's next request
//! finds the same lease, and the turn the swap handed over continues on the same backing agent.
use super::*;
use crate::agent::AgentInstance;
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::execution_lease::{
    ExecutionLease, LeasedAgent, LeasedCompletionReplay, LeasedWorkflowTurnBinding,
};
use crate::git_observer::{CompletedGitTurnActionProjection, CompletedTurnSettlementStatus};
use crate::history::PromptEnding;
use crate::session::{DurablePromptPrivateState, RuntimeSession};
use serde::{Deserialize, Serialize};

/// In the agent's pane when neither the end of a turn nor an answer is stored.
pub(crate) const ANSWER_MAY_BE_MISSING: &str =
    "Chariox was updated on the other machine as this turn ended. Its last answer may be missing.";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct LeaseHandover {
    lease: ExecutionLease,
    leased_agent: LeasedAgent,
    // The hidden backing Room with its prompts as they stand: the running turn is still active.
    session: RuntimeSession,
    prompt_private_states: Vec<DurablePromptPrivateState>,
    agent: AgentInstance,
    execution_caller: Option<LeaseCallerBinding>,
    agent_caller: Option<LeaseCallerBinding>,
    // The projection a drain answered and the home has not acknowledged: its output records
    // are consumed, so a home retry after a lost reply is answered from this alone.
    projection_delivery: Option<super::remote_lease::LeasedProjectionDelivery>,
    // The agent's active and queued remote workflow turns by worker prompt: a provider that goes
    // on across the swap keeps its run id, and its workflow tools reach the home through these.
    workflow_turns: BTreeMap<String, LeasedWorkflowTurnBinding>,
    // Its turn held for worker capacity, with the steers it took, at its place in the queue.
    held_turns: Vec<(usize, super::remote_lease::LeasedTurnWaitingForCapacity)>,
    // The agent's provider run, whatever its provider. A Codex or Claude process that goes on
    // across the swap brings its run itself; for any other the next program starts the agent's
    // provider with these settings under this run's id, the one the home names, and the turn it
    // was running (or held for capacity) goes on through restart recovery.
    run: Option<crate::hot_reload::RunIdentity>,
}

impl LeaseHandover {
    /// The leased agent's backing Room and agent.
    pub(crate) fn backing_agent(&self) -> (&str, &str) {
        (
            &self.leased_agent.backing_session_id,
            &self.leased_agent.backing_agent_id,
        )
    }
}

impl DaemonApp {
    /// The leased agents as the next program takes them over, before shutdown interrupts their
    /// turns and drops their attachments (those go over as every client's attachment does).
    pub(super) fn lease_handovers(&self) -> Vec<LeaseHandover> {
        self.leased_agents
            .values()
            .filter_map(|leased_agent| {
                let lease = self.execution_leases.get(&leased_agent.lease_id)?;
                let mut session = self
                    .sessions
                    .get_session(&leased_agent.backing_session_id)
                    .ok()?;
                self.prompt_state_owner.project_into_session(&mut session);
                let agent = self.agents.get_agent(&leased_agent.backing_agent_id).ok()?;
                Some(LeaseHandover {
                    lease: lease.clone(),
                    leased_agent: leased_agent.clone(),
                    prompt_private_states: session.durable_prompt_private_states(),
                    session,
                    agent,
                    execution_caller: self.execution_lease_callers.get(&lease.id).cloned(),
                    agent_caller: self.leased_agent_callers.get(&leased_agent.id).cloned(),
                    projection_delivery: self
                        .leased_projection_deliveries
                        .get(&leased_agent.id)
                        .cloned(),
                    workflow_turns: self
                        .leased_workflow_turns
                        .iter()
                        .filter(|(_, binding)| binding.leased_agent_id == leased_agent.id)
                        .map(|(key, binding)| (key.clone(), binding.clone()))
                        .collect(),
                    held_turns: self
                        .leased_turns_waiting_for_capacity
                        .iter()
                        .enumerate()
                        .filter(|(_, held)| held.leased_agent_id() == leased_agent.id)
                        .map(|(position, held)| (position, held.for_hot_reload()))
                        .collect(),
                    // The run the restored lease holds is the agent's until a provider takes it:
                    // this swap comes before recovery claimed its process or started one.
                    run: crate::hot_reload::reserved_leased_run_for_agent(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                    )
                    .or_else(|| {
                        self.providers.get_latest_run_for_agent(
                            &leased_agent.backing_session_id,
                            &leased_agent.backing_agent_id,
                        )
                    })
                    .map(|run| crate::hot_reload::RunIdentity::of(&run)),
                })
            })
            .collect()
    }

    /// Takes back the leased agents the previous program handed over. One that does not belong
    /// to this worker is left out with its reason: the home leases its agent again.
    pub(super) fn restore_handed_over_leases(&mut self) {
        let mut held_turns = Vec::new();
        for handover in crate::hot_reload::take_leases() {
            let leased_agent_id = handover.leased_agent.id.clone();
            match self.restore_handed_over_lease(handover) {
                Ok(held) => held_turns.extend(held),
                Err(error) => crate::logging::error_with_fields(
                    "hot_reload",
                    "a handed-over leased agent could not be restored; its home leases it again",
                    serde_json::json!({
                        "leased_agent_id": leased_agent_id,
                        "error": error.to_string(),
                    }),
                ),
            }
        }
        // Admission order across the leased agents, as the previous program held them.
        held_turns.sort_by_key(|(position, _)| *position);
        self.leased_turns_waiting_for_capacity
            .extend(held_turns.into_iter().map(|(_, held)| held));
    }

    fn restore_handed_over_lease(
        &mut self,
        handover: LeaseHandover,
    ) -> Result<Vec<(usize, super::remote_lease::LeasedTurnWaitingForCapacity)>, DaemonError> {
        let LeaseHandover {
            lease,
            mut leased_agent,
            mut session,
            prompt_private_states,
            agent,
            execution_caller,
            agent_caller,
            projection_delivery,
            workflow_turns,
            held_turns,
            run,
        } = handover;
        let run = run.map(crate::hot_reload::RunIdentity::into_run);
        if lease.worker_kernel_id != self.config.daemon_id
            || leased_agent.lease_id != lease.id
            || leased_agent.backing_session_id != session.id()
            || leased_agent.backing_agent_id != agent.id()
            || agent.session_id() != session.id()
            || session.owner_user_id() != lease.owner_user_id
            || agent.owner_user_id() != lease.owner_user_id
            || workflow_turns
                .values()
                .any(|binding| binding.leased_agent_id != leased_agent.id)
            || held_turns
                .iter()
                .any(|(_, held)| held.leased_agent_id() != leased_agent.id)
            || run.as_ref().is_some_and(|run| {
                run.session_id() != session.id() || run.agent_instance_id() != Some(agent.id())
            })
        {
            return Err(DaemonError::LocalTransport {
                operation: "restore handed-over leased agent",
                message:
                    "the handed-over lease does not match its leased agent, backing Room, agent and turns"
                        .into(),
            });
        }
        // As a restarted kernel finds any Room: no run is active until recovery claims the
        // handed-over one, and its clients attach again.
        session.reconcile_after_kernel_restart();
        session.restore_durable_prompt_private_states(&prompt_private_states);
        let session = self.sessions.restore_ephemeral_session(session)?;
        self.prompt_state_owner.restore_session_state(&session);
        self.agents.restore_agent(agent);
        if let Some(caller) = execution_caller {
            self.execution_lease_callers
                .insert(lease.id.clone(), caller);
        }
        if let Some(caller) = agent_caller {
            self.leased_agent_callers
                .insert(leased_agent.id.clone(), caller);
        }
        self.leased_workflow_turns.extend(workflow_turns);
        if let Some(delivery) = projection_delivery {
            self.leased_projection_deliveries
                .insert(leased_agent.id.clone(), delivery);
        }
        if let Some(turn) =
            self.ended_turn_the_home_waits_for(&leased_agent, &session, run.as_ref(), &held_turns)
        {
            // A Codex or OpenCode turn without answer text ends at the home only through this; an
            // end the previous program held back under the provider's own id stays.
            let held_back = leased_agent.replayable_completion.take().filter(|replay| {
                replay.provider_run_id == turn.provider_run_id
                    && replay.home_prompt_id == leased_agent.active_home_prompt_id
            });
            leased_agent.replayable_completion = held_back.or_else(|| {
                Some(LeasedCompletionReplay {
                    provider_run_id: turn.provider_run_id.clone(),
                    message_id: format!("prompt-complete:{}", turn.prompt_id),
                    completed_at_ms: turn.completed_at_ms,
                    home_prompt_id: leased_agent.active_home_prompt_id.clone(),
                    provider_termination: None,
                    failure: turn.outcome.clone().filter(|outcome| outcome.is_error()),
                })
            });
            self.completed_git_turn_snapshot_store()
                .restore_settled_turn(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                    turn,
                );
        }
        // The lease claims its run, and the process that went on for its agent, at once: its end
        // ends them, and the next swap hands them over with it.
        crate::hot_reload::restore_leased_run(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            run,
        );
        self.execution_leases.insert(lease.id.clone(), lease);
        self.leased_agents
            .insert(leased_agent.id.clone(), leased_agent);
        Ok(held_turns)
    }

    /// How the turn ended that the home still waits for although this worker no longer has it. The
    /// previous program was replaced before the home fetched the end, which it kept in memory;
    /// history has it. If history has none either, the program was replaced between removing the
    /// prompt and storing its end: the turn ends as completed, and the pane says so if no answer
    /// is stored. Without this the home would wait for the end for ever.
    fn ended_turn_the_home_waits_for(
        &mut self,
        leased_agent: &LeasedAgent,
        session: &RuntimeSession,
        run: Option<&crate::provider::RuntimeProviderRun>,
        held_turns: &[(usize, super::remote_lease::LeasedTurnWaitingForCapacity)],
    ) -> Option<CompletedGitTurnActionProjection> {
        let home_prompt_id = leased_agent.active_home_prompt_id.as_deref()?;
        let prompt_id = self
            .worker_prompt_receipts
            .get(&leased_agent.id, home_prompt_id)
            .filter(|record| record.receipt.phase == WorkerPromptReceiptPhase::Accepted)?
            .backing_prompt_id
            .clone()?;
        if session.has_prompt_work_for_agent(&leased_agent.backing_agent_id)
            || !held_turns.is_empty()
        {
            return None;
        }
        let provider_run_id = run?.id().to_string();
        let (room, agent) = (
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        );
        let history = self.operational_history_store();
        let ending = match history
            .prompt_ending(room, agent, &prompt_id)
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "hot_reload",
                    "the stored end of a leased turn could not be read",
                    serde_json::json!({ "prompt_id": prompt_id, "error": error.to_string() }),
                );
                None
            }) {
            Some(ending) => ending,
            None => {
                if !history
                    .prompt_output(room, agent, &prompt_id)
                    .is_ok_and(|answer| !answer.is_empty())
                {
                    self.record_notice_for_agent(
                        room,
                        Some(&provider_run_id),
                        Some(agent),
                        vec![leased_agent.backing_attachment_id.clone()],
                        ANSWER_MAY_BE_MISSING,
                    );
                }
                PromptEnding {
                    ended_at_ms: crate::session::unix_epoch_ms(),
                    status: CompletedTurnSettlementStatus::Completed,
                    outcome: crate::provider::TurnOutcome::completed(),
                }
            }
        };
        Some(CompletedGitTurnActionProjection {
            turn_id: prompt_id.clone(),
            prompt_id,
            provider_run_id,
            agent_id: agent.clone(),
            source_attachment_id: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            completed_at_ms: ending.ended_at_ms,
            settlement_status: ending.status,
            provider_termination: None,
            outcome: Some(ending.outcome),
            duration_ms: None,
            changed_paths: Vec::new(),
            undo_available: false,
            undo_unavailable_reason: Some(
                "workspace change observation is not available for this turn".to_string(),
            ),
        })
    }
}
