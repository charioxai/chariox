//! A hot reload keeps the agents this worker runs for other kernels. Leases, leased agents and
//! their hidden backing Rooms live only in memory, so the stopping program writes them into the
//! handover and the next one takes them back before it serves anyone: the home's next request
//! finds the same lease, and the turn the swap handed over continues on the same backing agent.
use super::*;
use crate::agent::AgentInstance;
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::execution_lease::{
    ExecutionLease, LeasedAgent, LeasedCompletionReplay, LeasedWorkflowTurnBinding,
    QueuedLeasedPromptSteer,
};
use crate::git_observer::{CompletedGitTurnActionProjection, CompletedTurnSettlementStatus};
use crate::history::PromptEnding;
use crate::session::{DurablePromptPrivateState, RuntimeSession};
use serde::{Deserialize, Serialize};

/// In the agent's pane when neither the end of a turn nor an answer is stored.
pub const ANSWER_MAY_BE_MISSING: &str =
    "Chariox was updated on the other machine as this turn ended. Its last answer may be missing.";

#[derive(Debug, Serialize, Deserialize)]
pub struct LeaseHandover {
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
    // Waiting notices for this leased agent's backing attachment that the home has not drained
    // yet: handed over so an in-place update on the lending machine never drops Room notices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_notices: Vec<(Option<u64>, crate::terminal::RuntimeNoticeRecord)>,
    // The agent's active and queued remote workflow turns by worker prompt: a provider that goes
    // on across the swap keeps its run id, and its workflow tools reach the home through these.
    workflow_turns: BTreeMap<String, LeasedWorkflowTurnBinding>,
    // Steers attached to a queued backing prompt while its worker provider run was still Starting:
    // handed over so their Dispatching receipts settle once the replacement worker dispatches or
    // drops that queued prompt.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    queued_steers: BTreeMap<String, Vec<QueuedLeasedPromptSteer>>,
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
    pub fn backing_agent(&self) -> (&str, &str) {
        (
            &self.leased_agent.backing_session_id,
            &self.leased_agent.backing_agent_id,
        )
    }
}

impl DaemonApp {
    /// The leased agents as the next program takes them over, before shutdown interrupts their
    /// turns and drops their attachments (those go over as every client's attachment does).
    pub fn lease_handovers(&self) -> Vec<LeaseHandover> {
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
                    pending_notices: self.terminal.pending_notice_records(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_attachment_id,
                    ),
                    workflow_turns: self
                        .leased_workflow_turns
                        .iter()
                        .filter(|(_, binding)| binding.leased_agent_id == leased_agent.id)
                        .map(|(key, binding)| (key.clone(), binding.clone()))
                        .collect(),
                    queued_steers: self
                        .leased_queued_steers
                        .iter()
                        .filter_map(|(backing_prompt_id, steers)| {
                            let matching: Vec<_> = steers
                                .iter()
                                .filter(|steer| steer.leased_agent_id == leased_agent.id)
                                .cloned()
                                .collect();
                            (!matching.is_empty()).then(|| (backing_prompt_id.clone(), matching))
                        })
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
    pub fn restore_handed_over_leases(&mut self) {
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

    #[cfg(test)]
    pub(crate) fn restore_handed_over_lease_for_test(
        &mut self,
        handover: LeaseHandover,
    ) -> Result<(), DaemonError> {
        let held = self.restore_handed_over_lease(handover)?;
        self.leased_turns_waiting_for_capacity
            .extend(held.into_iter().map(|(_, held)| held));
        Ok(())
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
            pending_notices,
            workflow_turns,
            queued_steers,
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
            || queued_steers
                .values()
                .flat_map(|steers| steers.iter())
                .any(|steer| steer.leased_agent_id != leased_agent.id)
            || held_turns
                .iter()
                .any(|(_, held)| held.leased_agent_id() != leased_agent.id)
            || pending_notices
                .iter()
                .any(|(_, notice)| notice.session_id != session.id())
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
        self.leased_queued_steers.extend(queued_steers);
        if let Some(delivery) = projection_delivery {
            self.leased_projection_deliveries
                .insert(leased_agent.id.clone(), delivery);
        }
        // Keep the durable identity so history replay and terminal delivery coalesce.
        for (history_sequence, notice) in pending_notices {
            self.terminal.record_notice_with_kind_and_sequence(
                &leased_agent.backing_session_id,
                notice.provider_run_id.as_deref(),
                notice.agent_id.as_deref(),
                vec![leased_agent.backing_attachment_id.clone()],
                notice.notice_kind,
                history_sequence,
                notice.message,
            );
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
                let already_pending = self
                    .terminal
                    .pending_notice_records(room, &leased_agent.backing_attachment_id)
                    .into_iter()
                    .any(|(_, notice)| {
                        notice.provider_run_id.as_deref() == Some(provider_run_id.as_str())
                            && notice.message == ANSWER_MAY_BE_MISSING
                    });
                if !already_pending
                    && !history
                        .prompt_output(room, agent, &prompt_id)
                        .is_ok_and(|answer| !answer.is_empty())
                {
                    self.record_error_notice_for_agent(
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

#[cfg(test)]
struct ReleaseLeasedRunsOnDrop(Vec<(String, String)>);

#[cfg(test)]
impl ReleaseLeasedRunsOnDrop {
    fn for_agent(session_id: &str, agent_id: &str) -> Self {
        Self(vec![(session_id.to_string(), agent_id.to_string())])
    }

    fn for_handovers(handovers: &[LeaseHandover]) -> Self {
        Self(
            handovers
                .iter()
                .map(|handover| {
                    let (session_id, agent_id) = handover.backing_agent();
                    (session_id.to_string(), agent_id.to_string())
                })
                .collect(),
        )
    }
}

#[cfg(test)]
impl Drop for ReleaseLeasedRunsOnDrop {
    fn drop(&mut self) {
        for (session_id, agent_id) in &self.0 {
            let _ = crate::hot_reload::release_leased_run(session_id, agent_id);
        }
    }
}

#[cfg(test)]
mod handover_notice_tests {
    use super::*;
    use crate::app::remote_lease::RemoteLeaseRuntime;
    use crate::config::DaemonConfig;
    use crate::history::RuntimeNoticeKind;
    use crate::transport::relay_peer::RelayPeerEvent;

    #[test]
    fn row_2722_lease_handover_preserves_undrained_notices_in_order_and_delivers_each_once() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let daemon_id = config.daemon_id.clone();
        let mut worker = DaemonApp::bootstrap(config).expect("worker daemon should bootstrap");
        let lease = RemoteLeaseRuntime::new(&mut worker)
            .create_execution_lease("home-kernel", "session-1", "agent-home-1", false, "user")
            .expect("execution lease should be created");
        let leased = RemoteLeaseRuntime::new(&mut worker)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (run, _) = RemoteLeaseRuntime::new(&mut worker)
            .submit_leased_prompt(&leased.id, "work on remote machine\n", Vec::new())
            .expect("leased prompt should submit");

        // Drain one notice first so it lives in projection_delivery.unacknowledged (already drained).
        worker.terminal_mut().record_notice_with_kind(
            &leased.backing_session_id,
            Some(&run),
            Some(&leased.backing_agent_id),
            vec![leased.backing_attachment_id.clone()],
            RuntimeNoticeKind::Status,
            "Already drained before cut",
        );
        let first_drain = RemoteLeaseRuntime::new(&mut worker)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run, false, true, 0)
            .expect("first drain should succeed")
            .expect("first drain should return notice");
        let seq1 = first_drain.sequence;
        let RelayPeerEvent::LeasedRuntimeProjection {
            notices: drained_before_swap,
            ..
        } = first_drain.event;
        assert_eq!(drained_before_swap.len(), 1);
        assert_eq!(drained_before_swap[0].message, "Already drained before cut");

        // Now record two undrained notices while the home is away / before the binary swaps,
        // plus one unrelated notice on another session that must not cross into this lease.
        worker.terminal_mut().record_notice_with_kind(
            &leased.backing_session_id,
            Some(&run),
            Some(&leased.backing_agent_id),
            vec![leased.backing_attachment_id.clone()],
            RuntimeNoticeKind::Status,
            "Some long tool output from Claude was shortened to fit.",
        );
        worker.terminal_mut().record_notice_with_kind(
            &leased.backing_session_id,
            Some(&run),
            Some(&leased.backing_agent_id),
            vec![leased.backing_attachment_id.clone()],
            RuntimeNoticeKind::Error,
            "Second notice before in-place update.",
        );
        worker.terminal_mut().record_notice_with_kind(
            "unrelated-session",
            None,
            None,
            vec!["unrelated-attachment".to_string()],
            RuntimeNoticeKind::Status,
            "Unrelated session notice",
        );

        // Round-trip LeaseHandover through JSON as the hot-reload pipe does.
        let encoded =
            serde_json::to_string(&worker.lease_handovers()).expect("handover should encode");
        let handovers: Vec<LeaseHandover> =
            serde_json::from_str(&encoded).expect("handover should decode");
        assert_eq!(handovers.len(), 1);

        let mut next_config = DaemonConfig::for_tests();
        next_config.accept_remote_leases = true;
        next_config.daemon_id = daemon_id;
        let mut next_worker =
            DaemonApp::bootstrap(next_config).expect("replacement worker should bootstrap");
        let _release_leased = ReleaseLeasedRunsOnDrop::for_agent(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        );
        next_worker
            .restore_handed_over_lease(handovers.into_iter().next().unwrap())
            .expect("handed-over lease should restore");

        assert_eq!(
            next_worker
                .terminal()
                .health_snapshot()
                .pending_notice_records,
            2,
            "both undrained notices must be restored into the replacement worker's terminal stream"
        );

        // First drain acknowledging seq1 releases projection_delivery.unacknowledged and drains the two waiting notices.
        let after_swap = RemoteLeaseRuntime::new(&mut next_worker)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run, false, true, seq1)
            .expect("drain after swap should succeed")
            .expect("undrained notices must be returned after swap");
        let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = after_swap.event;
        let got: Vec<(RuntimeNoticeKind, String)> = notices
            .into_iter()
            .map(|n| (n.notice_kind, n.message))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    RuntimeNoticeKind::Status,
                    "Some long tool output from Claude was shortened to fit.".to_string()
                ),
                (
                    RuntimeNoticeKind::Error,
                    "Second notice before in-place update.".to_string()
                ),
            ]
        );

        // Acknowledging the post-swap batch leaves no duplicate notices behind.
        let follow_up = RemoteLeaseRuntime::new(&mut next_worker)
            .drain_acknowledged_leased_runtime_projection(
                &leased.id,
                &run,
                false,
                true,
                after_swap.sequence,
            )
            .expect("follow-up drain should succeed");
        if let Some(extra) = follow_up {
            let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = extra.event;
            assert!(notices.is_empty(), "handed-over notices must arrive once");
        }
    }

    #[test]
    fn row_2722_two_handovers_without_drain_keep_single_answer_may_be_missing_notice() {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        // The worker receipt is on disk, outside the handover payload. Both upgrades
        // must reopen that same state directory to recognize the accepted turn.
        let mut worker =
            DaemonApp::bootstrap(config.clone()).expect("worker daemon should bootstrap");
        let lease = RemoteLeaseRuntime::new(&mut worker)
            .create_execution_lease("home-kernel", "session-1", "agent-home-1", false, "user")
            .expect("execution lease should be created");
        let leased = RemoteLeaseRuntime::new(&mut worker)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        RemoteLeaseRuntime::new(&mut worker)
            .begin_leased_prompt_receipt(&leased.id, "home-prompt-1")
            .expect("the turn is admitted");
        let (run, _) = RemoteLeaseRuntime::new(&mut worker)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                "work on remote machine\n",
                Vec::new(),
                None,
                Some(crate::transport::relay_peer::RemoteGitTurnContext {
                    home_session_id: "session-1".into(),
                    home_agent_id: "agent-home-1".into(),
                    home_prompt_id: "home-prompt-1".into(),
                    home_turn_id: "turn-home-prompt-1".into(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    for_a_guest: None,
                    prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "work on remote machine".into(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .expect("leased prompt should submit");
        RemoteLeaseRuntime::new(&mut worker)
            .update_leased_prompt_receipt(
                &leased.id,
                "home-prompt-1",
                WorkerPromptReceiptPhase::Accepted,
                Some(&run),
            )
            .expect("the turn is accepted");
        // Clear the active prompt without storing an end or answer in operational history so
        // `ended_turn_the_home_waits_for` records `ANSWER_MAY_BE_MISSING` on restore.
        worker
            .prompt_owner_complete_active_prompt_only(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .expect("active prompt should clear");

        // First in-place update while the home is away.
        let encoded1 =
            serde_json::to_string(&worker.lease_handovers()).expect("handover 1 should encode");
        let handovers1: Vec<LeaseHandover> =
            serde_json::from_str(&encoded1).expect("handover 1 should decode");
        drop(worker);
        let mut worker2 =
            DaemonApp::bootstrap(config.clone()).expect("worker 2 daemon should bootstrap");
        let restored = worker2
            .worker_prompt_receipts
            .get(&leased.id, "home-prompt-1")
            .expect("the accepted receipt must survive the first update");
        assert_eq!(restored.receipt.phase, WorkerPromptReceiptPhase::Accepted);
        assert!(restored.backing_prompt_id.is_some());
        let _release_leased = ReleaseLeasedRunsOnDrop::for_agent(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        );
        worker2
            .restore_handed_over_lease(handovers1.into_iter().next().unwrap())
            .expect("handover 1 should restore");

        // Second in-place update before the home drains the notice.
        let encoded2 =
            serde_json::to_string(&worker2.lease_handovers()).expect("handover 2 should encode");
        let handovers2: Vec<LeaseHandover> =
            serde_json::from_str(&encoded2).expect("handover 2 should decode");
        assert_eq!(
            handovers2[0]
                .pending_notices
                .iter()
                .filter(|(_, notice)| notice.message == ANSWER_MAY_BE_MISSING)
                .count(),
            1
        );
        drop(worker2);
        let mut worker3 = DaemonApp::bootstrap(config).expect("worker 3 daemon should bootstrap");
        worker3
            .restore_handed_over_lease(handovers2.into_iter().next().unwrap())
            .expect("handover 2 should restore");

        let drained = RemoteLeaseRuntime::new(&mut worker3)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run, false, true, 0)
            .expect("drain after second handover should succeed")
            .expect("drain should carry ANSWER_MAY_BE_MISSING");
        let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = drained.event;
        let missing_count = notices
            .iter()
            .filter(|notice| notice.message == ANSWER_MAY_BE_MISSING)
            .count();
        assert_eq!(
            missing_count, 1,
            "two handovers without a drain must record ANSWER_MAY_BE_MISSING exactly once, got: {notices:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::remote_lease::RemoteLeaseRuntime;
    use crate::config::DaemonConfig;
    use crate::history::RuntimeNoticeKind;
    use crate::transport::relay_peer::{RelayPeerEvent, RelayProjectedNotice};

    fn worker_config() -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config
    }

    fn in_place_update(
        app: DaemonApp,
        config: &DaemonConfig,
    ) -> (DaemonApp, ReleaseLeasedRunsOnDrop) {
        let handovers = app.lease_handovers();
        let release_leased = ReleaseLeasedRunsOnDrop::for_handovers(&handovers);
        drop(app);
        let mut upgraded = DaemonApp::bootstrap(config.clone()).expect("upgraded worker bootstrap");
        for handover in handovers {
            upgraded
                .restore_handed_over_lease(handover)
                .expect("lease handover should restore");
        }
        (upgraded, release_leased)
    }

    #[test]
    fn waiting_progress_and_room_notices_survive_in_place_update_exactly_once() {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home-kernel", "home-session", "home-agent", false, "user-1")
            .expect("execution lease");
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");
        let (run_id, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "run turn\n", Vec::new())
            .expect("leased prompt");
        let recipients = vec![leased.backing_attachment_id.clone()];

        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            RuntimeNoticeKind::Status,
            "Progress 1",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            RuntimeNoticeKind::Status,
            "Progress 2",
        );
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, false, 0)
            .expect("first drain")
            .expect("first notices");
        assert_eq!(first.sequence, 1);
        let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = first.event;
        assert_eq!(
            notices,
            vec![
                RelayProjectedNotice::status("Progress 1"),
                RelayProjectedNotice::status("Progress 2"),
            ]
        );
        // Home acknowledges sequence 1, then disconnects while more notices arrive.
        RemoteLeaseRuntime::new(&mut app).acknowledge_leased_runtime_projection(&leased.id, 1);

        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            RuntimeNoticeKind::Status,
            "Progress 3",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            RuntimeNoticeKind::Error,
            "Progress 4",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients.clone(),
            RuntimeNoticeKind::Internal,
            "Internal worker note",
        );
        app.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            None,
            None,
            recipients.clone(),
            RuntimeNoticeKind::Status,
            "Pending room notice",
        );

        let (mut upgraded, _release_leased) = in_place_update(app, &config);
        upgraded.record_notice_for_agent_with_kind(
            &leased.backing_session_id,
            Some(&run_id),
            Some(&leased.backing_agent_id),
            recipients,
            RuntimeNoticeKind::Status,
            "Progress 5",
        );

        let second = RemoteLeaseRuntime::new(&mut upgraded)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, false, 1)
            .expect("post-update drain")
            .expect("waiting notices must survive in-place update");
        assert_eq!(second.sequence, 2);
        let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = second.event;
        assert_eq!(
            notices,
            vec![
                RelayProjectedNotice::status("Progress 3"),
                RelayProjectedNotice::new("Progress 4", RuntimeNoticeKind::Error),
                RelayProjectedNotice::status("Pending room notice"),
                RelayProjectedNotice::status("Progress 5"),
            ]
        );

        // Lost reply retry replays sequence 2 with the exact same notices.
        let retry = RemoteLeaseRuntime::new(&mut upgraded)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, false, 1)
            .expect("retry drain")
            .expect("unacknowledged sequence 2 replayed");
        assert_eq!(retry.sequence, 2);
        let RelayPeerEvent::LeasedRuntimeProjection {
            notices: retried, ..
        } = retry.event;
        assert_eq!(retried.len(), 4);

        // Once acknowledged, no notice is emitted a second time.
        let after_ack = RemoteLeaseRuntime::new(&mut upgraded)
            .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, false, 2)
            .expect("after-ack drain");
        assert!(after_ack.is_none(), "acknowledged notices must not repeat");
    }

    #[test]
    fn room_notice_reaches_both_leased_agents_across_handover_without_leaking_agent_notices_or_predating_later_agent(
    ) {
        let config = worker_config();
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        let [first, second] = ["home-agent-1", "home-agent-2"].map(|home_agent| {
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease("home-kernel", "home-session", home_agent, false, "user-1")
                .expect("execution lease");
            RemoteLeaseRuntime::new(&mut app)
                .create_leased_agent(
                    &lease.id,
                    "managed-dev-stub",
                    "default",
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("leased agent")
        });
        assert_eq!(first.backing_session_id, second.backing_session_id);
        let session = first.backing_session_id.clone();
        let everyone = app.attachments.list_session_attachment_ids(&session);
        app.record_notice_for_agent(
            &session,
            None,
            Some(&first.backing_agent_id),
            everyone.clone(),
            "First only",
        );
        app.record_notice_for_agent(&session, None, None, everyone, "Shared room notice");

        let third_lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent-3",
                false,
                "user-1",
            )
            .expect("third execution lease");
        let third = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &third_lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("third leased agent");
        let everyone = app.attachments.list_session_attachment_ids(&session);
        app.record_notice_for_agent(&session, None, None, everyone, "After third joined");

        let (mut upgraded, _release_leased) = in_place_update(app, &config);
        let drain_messages = |app: &mut DaemonApp, leased: &LeasedAgent| -> Vec<String> {
            let drained = RemoteLeaseRuntime::new(app)
                .drain_acknowledged_leased_runtime_projection(&leased.id, "no-run", false, false, 0)
                .expect("drain succeeds")
                .expect("waiting notices should project after handover");
            let sequence = drained.sequence;
            let RelayPeerEvent::LeasedRuntimeProjection { notices, .. } = drained.event;
            let after = RemoteLeaseRuntime::new(app)
                .drain_acknowledged_leased_runtime_projection(
                    &leased.id, "no-run", false, false, sequence,
                )
                .expect("after-ack drain succeeds");
            assert!(after.is_none(), "notices must arrive exactly once");
            notices.into_iter().map(|n| n.message).collect()
        };

        assert_eq!(
            drain_messages(&mut upgraded, &first),
            vec!["First only", "Shared room notice", "After third joined"]
        );
        assert_eq!(
            drain_messages(&mut upgraded, &second),
            vec!["Shared room notice", "After third joined"]
        );
        assert_eq!(
            drain_messages(&mut upgraded, &third),
            vec!["After third joined"]
        );
    }
}
