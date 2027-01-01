//! What follows the durable ending of a leased turn at its home. The commit that removes the
//! exact prompt also records its settlement and, under the same locks, clears the turn's worker
//! run (its event records that) and puts a failed turn's agent in Error. Every effect below is a
//! step of the record's one finisher with its own check whether it already happened, so
//! finishing the record runs each once whether it follows the commit, a retry of the turn's
//! receipt, or a restart of the home. A finisher claims the record before it reads it.

use super::*;
use crate::durable_state::remote_prompt_settlements::{
    RemotePromptEndingKind, RemotePromptSettlement,
};

impl KernelRuntimeOwnedState {
    /// Right after the commit, before any successor starts: the ending's own steps, unless
    /// another finisher holds the record (it runs them) or already finished it.
    pub fn record_committed_remote_prompt_ending(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(_finisher) = SettlementFinisher::claim(
            &self.remote_prompt_settlement_finishers,
            session_id,
            prompt_id,
        ) else {
            return Ok(());
        };
        let Some(settlement) = self
            .durable_state_store
            .pending_remote_prompt_settlement(session_id, prompt_id)?
        else {
            return Ok(());
        };
        // This run writes the history even when none is captured.
        self.record_remote_prompt_ending_steps(&settlement, true)
    }

    /// The ending's steps at home, each with its own check: its history and its end shown in
    /// this kernel run. The end shows even if the history failed.
    fn record_remote_prompt_ending_steps(
        &self,
        settlement: &RemotePromptSettlement,
        write_history: bool,
    ) -> Result<(), DaemonError> {
        let history = match settlement.kind {
            _ if !write_history => Ok(()),
            RemotePromptEndingKind::TurnEnded => {
                self.record_remote_prompt_ending_history(settlement)
            }
            RemotePromptEndingKind::DispatchRejected { .. } => {
                self.record_remote_dispatch_rejection_history(settlement)
            }
        };
        if settlement.kind == RemotePromptEndingKind::TurnEnded && !settlement.ending_shown {
            self.show_remote_prompt_ending(settlement);
        }
        history
    }

    /// Once per kernel run: the turn's git turn and completion message show. Both in memory, so
    /// a restarted home shows them again.
    fn show_remote_prompt_ending(&self, settlement: &RemotePromptSettlement) {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            settled_at_ms,
            ..
        } = settlement;
        if !self
            .remote_prompt_endings_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((session_id.clone(), prompt.id().to_string()))
        {
            return;
        }
        let status = if prompt.status() == crate::session::PromptStatus::Cancelled {
            crate::git_observer::CompletedTurnSettlementStatus::Cancelled
        } else if settlement.failed() {
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        } else {
            crate::git_observer::CompletedTurnSettlementStatus::Completed
        };
        self.completed_git_turn_snapshots
            .record_prompt_settlement_with_termination(
                session_id,
                agent_id,
                provider_run_id,
                prompt,
                *settled_at_ms,
                Some(prompt.created_at_ms()),
                status,
                settlement.termination.clone(),
                settlement.failure.clone(),
            );
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        self.record_assistant_message_completion(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            &format!("prompt-complete:{}", prompt.id()),
            *settled_at_ms,
        );
    }

    /// The turn's terminal history event, unless the history already holds it.
    fn record_remote_prompt_ending_history(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            settled_at_ms,
            ..
        } = settlement;
        if self
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt.id())?
            .is_some()
        {
            return Ok(());
        }
        let archive_enabled = self
            .config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External;
        let status = if prompt.status() == crate::session::PromptStatus::Cancelled {
            crate::git_observer::CompletedTurnSettlementStatus::Cancelled
        } else if settlement.failed() {
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        } else {
            crate::git_observer::CompletedTurnSettlementStatus::Completed
        };
        self.operational_history_store.append_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            prompt.id(),
            Some(provider_run_id),
            *settled_at_ms,
            status.as_str(),
            settlement.failure.as_ref(),
        )?;
        Ok(())
    }

    /// A refused turn's error row and failed turn, each unless the history already holds it.
    /// Attached clients see the refusal live from the dispatch's own run.
    pub fn record_remote_dispatch_rejection_history(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            ..
        } = settlement;
        if self
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt.id())?
            .is_some()
        {
            return Ok(());
        }
        let failure = remote_dispatch_rejection_failure(settlement);
        let merge_key = format!("remote-dispatch-error:{}", prompt.id());
        let error_row_written = self
            .operational_history_store
            .latest_transcript_by_merge_key_prefix(session_id, agent_id, &merge_key)?
            .is_some_and(|row| {
                row.metadata
                    .get("merge_key")
                    .and_then(serde_json::Value::as_str)
                    == Some(merge_key.as_str())
            });
        if !error_row_written {
            self.append_remote_dispatch_rejection_error_row(
                settlement,
                merge_key,
                &failure.reason,
            )?;
        }
        // The failed turn is the durable sign that this step ran, so it is its last write.
        self.record_failed_prompt_settlement(
            session_id,
            agent_id,
            prompt,
            prompt.durable_delivery_provider_run_id(),
            failure,
            None,
        )?;
        Ok(())
    }

    fn append_remote_dispatch_rejection_error_row(
        &self,
        settlement: &RemotePromptSettlement,
        merge_key: String,
        reason: &str,
    ) -> Result<(), DaemonError> {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            ..
        } = settlement;
        let workflow_id = prompt.workflow_run_id().and_then(|run_id| {
            self.session_store
                .get_session(session_id)
                .ok()
                .and_then(|session| {
                    session
                        .workflow_run(run_id)
                        .map(|run| run.workflow_id().to_string())
                })
        });
        self.write_operational_history_entry_with_context(
            &SessionHistoryEntry::provider_output(
                session_id,
                provider_run_id,
                Some(agent_id),
                crate::terminal::TerminalOutputKind::ProviderError,
                Some(merge_key),
                reason.to_string(),
            )
            .with_prompt_origin(prompt.prompt_origin())
            .with_source_attachment_id(Some(prompt.source_attachment_id().to_string())),
            crate::history::HistoryEventTurnContext {
                workflow_id,
                session_id: Some(session_id.clone()),
                agent_id: Some(agent_id.clone()),
                provider_run_id: Some(provider_run_id.clone()),
                prompt_id: Some(prompt.id().to_string()),
                turn_id: Some(prompt.id().to_string()),
                workflow_run_id: prompt.workflow_run_id().map(str::to_string),
                workflow_node_id: prompt.workflow_node_run_id().map(str::to_string),
                ..Default::default()
            },
        )
    }

    /// The person's task of a refused turn waits for them (a workflow's turn has none), and its
    /// workflow node fails with the refusal, unless the node already ended. Returns whether the
    /// task was blocked and the workflow's next turns.
    fn settle_remote_dispatch_rejection(
        &self,
        settlement: &RemotePromptSettlement,
        error: &str,
    ) -> Result<(bool, WorkflowPromptDispatches), DaemonError> {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            ..
        } = settlement;
        let failure = remote_dispatch_rejection_failure(settlement);
        self.write_metaagent_event_prompt_delivery_for_prompt(
            prompt.id(),
            crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Failed,
            Some(failure.reason.clone()),
        )?;
        let task_blocked = prompt.workflow_run_id().is_none();
        if task_blocked {
            // The ledger blocks a Working task once.
            self.block_failed_prompt_task(session_id, agent_id, prompt, None, &failure.reason)?;
        }
        let mut dispatches = WorkflowPromptDispatches::default();
        if let (Some(run_id), Some(node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        {
            self.release_workflow_node_workspace_claim(session_id, run_id, node_run_id);
            if !self.remote_prompt_workflow_node_ended(session_id, run_id, node_run_id)? {
                // A failed write leaves the node as it was, so the retry fails it again.
                dispatches = self.workflow_fail_refused_prompt(session_id, prompt, error)?;
            }
        }
        let _ = self.session_snapshot(session_id);
        Ok((task_blocked, dispatches))
    }

    /// A run that is no longer in the Room has ended with all its nodes.
    fn remote_prompt_workflow_node_ended(
        &self,
        session_id: &str,
        run_id: &str,
        node_run_id: &str,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .session_store
            .get_session(session_id)?
            .workflow_run(run_id)
            .is_none_or(|run| {
                run.node_runs().iter().any(|node| {
                    node.id() == node_run_id
                        && matches!(
                            node.status(),
                            crate::session::WorkflowNodeRunStatus::Completed
                                | crate::session::WorkflowNodeRunStatus::Failed
                                | crate::session::WorkflowNodeRunStatus::Stopped
                        )
                })
            }))
    }

    /// The turn's workflow node ends with it, unless the node already ended.
    fn settle_remote_prompt_ending_workflow(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let prompt = &settlement.prompt;
        let (Some(run_id), Some(node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(WorkflowPromptDispatches::default());
        };
        if self.remote_prompt_workflow_node_ended(&settlement.session_id, run_id, node_run_id)? {
            return Ok(WorkflowPromptDispatches::default());
        }
        let provider_run_id = Some(settlement.provider_run_id.as_str());
        match settlement
            .termination
            .as_ref()
            .map(|termination| termination.reason.as_str())
            .or(settlement.diagnostic.as_deref())
        {
            Some(diagnostic) => self.workflow_fail_provider_prompt(
                &settlement.session_id,
                prompt,
                provider_run_id,
                diagnostic,
            ),
            None => self.workflow_complete_prompt(&settlement.session_id, prompt, provider_run_id),
        }
    }
}

impl KernelRuntimeState {
    /// Finishes the committed ending of `prompt_id`, if the home still holds its record. One
    /// finisher at a time per record, and it reads the record only once it holds it: another
    /// finisher may have finished it since the caller saw it.
    pub async fn resume_remote_prompt_settlement(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        finisher_pause::before_claim(prompt_id).await;
        let Some(_finisher) = SettlementFinisher::claim(
            &self.owned.remote_prompt_settlement_finishers,
            session_id,
            prompt_id,
        ) else {
            return Err(DaemonError::LocalTransport {
                operation: "finish leased turn ending",
                message: "another finisher is writing this ending".into(),
            });
        };
        let Some(settlement) = self
            .owned
            .durable_state_store
            .pending_remote_prompt_settlement(session_id, prompt_id)?
        else {
            return Ok(());
        };
        self.finish_remote_prompt_settlement_once(&settlement).await
    }

    /// A home that stopped after committing a leased turn's ending finishes it now. Its queued
    /// successor starts like any idle agent's queue after a restart, unless the ending leaves a
    /// task blocked on the owner.
    pub async fn resume_remote_prompt_settlements_after_restart(
        &self,
        idle_queue_agents: &BTreeSet<(String, String)>,
    ) {
        let pending = match self
            .owned
            .durable_state_store
            .pending_remote_prompt_settlements()
        {
            Ok(pending) => pending,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not read the leased turn endings left to finish; they finish when their receipts are retried or at the next restart",
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        };
        for settlement in pending {
            if let Err(error) = self
                .resume_remote_prompt_settlement(&settlement.session_id, settlement.prompt.id())
                .await
            {
                let resume_agent = idle_queue_agents
                    .contains(&(settlement.session_id.clone(), settlement.agent_id.clone()))
                    .then(|| settlement.agent_id.clone());
                self.retry_remote_prompt_settlement_inner(
                    &settlement.session_id,
                    settlement.prompt.id(),
                    resume_agent,
                );
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not finish a leased turn's committed ending; it stays recorded and is retried",
                    serde_json::json!({
                        "session_id": settlement.session_id,
                        "agent_id": settlement.agent_id,
                        "prompt_id": settlement.prompt.id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    /// Finishes the committed ending of `prompt_id` until it is written: a write that failed
    /// leaves the record, and this retries it with the receipt retry's backoff. It ends when
    /// the record is gone, whoever finished it.
    pub fn retry_remote_prompt_settlement(&self, session_id: &str, prompt_id: &str) {
        self.retry_remote_prompt_settlement_inner(session_id, prompt_id, None);
    }

    /// The stop and its receipt commit together. If another delivery already discharged
    /// the stop, its durable sequence still proves this delivery may be acknowledged.
    pub(super) fn save_projection_receipt(
        &self,
        session_id: &str,
        agent_id: &str,
        receipt: &ProjectionReceipt,
    ) -> Result<(), DaemonError> {
        let noted = self.note_completions_of_stopped_runs(session_id, agent_id, receipt)?;
        if let Some(sequence) = receipt.sequence {
            if receipt.accepted
                || noted
                || self.remote_projection_acknowledgement(&receipt.binding)? >= sequence
            {
                self.acknowledge_remote_projection(&receipt.binding, sequence)?;
            }
        }
        Ok(())
    }

    pub(super) fn retry_stopped_projection(
        &self,
        session_id: &str,
        agent_id: &str,
        receipt: ProjectionReceipt,
    ) {
        self.retry_remote_prompt_settlement_after_projection_ack_failure(
            session_id,
            None,
            DeferredProjectionRetry {
                agent_id: agent_id.to_owned(),
                receipt,
                remote_dispatches: Vec::new(),
                workflow_remote_dispatches: Vec::new(),
            },
        );
    }

    /// Keep a stopped receipt in the same finisher as a committed ending. Only a
    /// committed ending can own a promoted successor.
    pub(super) fn retry_remote_prompt_settlement_after_projection_ack_failure(
        &self,
        session_id: &str,
        prompt_id: Option<&str>,
        deferred: DeferredProjectionRetry,
    ) {
        let state = self.clone();
        let (session_id, prompt_id) = (session_id.to_string(), prompt_id.map(str::to_owned));
        let claim = if prompt_id.is_none() {
            let receipt = &deferred.receipt;
            let key = FinisherKey::Receipt(
                receipt.binding.execution_lease_id.clone(),
                receipt.worker_run.clone(),
                receipt.sequence,
            );
            let Some(claim) =
                SettlementFinisher::claim_key(&self.owned.remote_prompt_settlement_finishers, key)
            else {
                return;
            };
            Some(claim)
        } else {
            None
        };
        #[cfg(any(test, feature = "test-support"))]
        let observed = self.owned.projection_retry_probe.observe(&deferred);
        tokio::spawn(async move {
            #[cfg(any(test, feature = "test-support"))]
            let _observed = observed;
            let _claim = claim;
            let mut attempt = 0_u32;
            loop {
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(
                    super::remote_prompt_claim_runtime::remote_prompt_recovery_delay(attempt),
                )
                .await;
                if state
                    .owned
                    .kernel_stopping
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                let result = match state.save_projection_receipt(
                    &session_id,
                    &deferred.agent_id,
                    &deferred.receipt,
                ) {
                    Ok(()) => {
                        let Some(id) = prompt_id.as_deref() else {
                            return;
                        };
                        state.resume_remote_prompt_settlement(&session_id, id).await
                    }
                    Err(error) => Err(error),
                };
                match result {
                    Ok(()) => {
                        if deferred.workflow_remote_dispatches.is_empty()
                            && deferred.remote_dispatches.is_empty()
                        {
                            if let Err(error) = state
                                .resume_idle_agent_trigger_queue(&session_id, &deferred.agent_id)
                            {
                                crate::logging::warn_with_fields(
                                    "durable_state.recovery",
                                    "failed to resume idle agent queue after retried projection settlement",
                                    serde_json::json!({
                                        "session_id": session_id,
                                        "agent_id": deferred.agent_id,
                                        "prompt_id": prompt_id,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                        } else {
                            state.spawn_deferred_workflow_remote_prompt_dispatches(
                                deferred.workflow_remote_dispatches,
                            );
                            for dispatch in deferred.remote_dispatches {
                                state.spawn_remote_prompt_dispatch(dispatch);
                            }
                        }
                        return;
                    }
                    Err(error) if attempt == 1 || attempt.is_multiple_of(12) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "a leased turn's committed ending could not acknowledge or finish yet; retrying",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": deferred.agent_id,
                                "prompt_id": prompt_id,
                                "attempt": attempt,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    Err(_) => {}
                }
            }
        });
    }

    fn retry_remote_prompt_settlement_inner(
        &self,
        session_id: &str,
        prompt_id: &str,
        resume_idle_agent: Option<String>,
    ) {
        let state = self.clone();
        let (session_id, prompt_id) = (session_id.to_string(), prompt_id.to_string());
        tokio::spawn(async move {
            let mut attempt = 0_u32;
            loop {
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(
                    super::remote_prompt_claim_runtime::remote_prompt_recovery_delay(attempt),
                )
                .await;
                match state
                    .resume_remote_prompt_settlement(&session_id, &prompt_id)
                    .await
                {
                    Ok(()) => {
                        if let Some(agent_id) = resume_idle_agent.as_deref() {
                            if let Err(error) =
                                state.resume_idle_agent_trigger_queue(&session_id, agent_id)
                            {
                                crate::logging::warn_with_fields(
                                    "durable_state.recovery",
                                    "failed to resume idle agent queue after retried remote settlement",
                                    serde_json::json!({
                                        "session_id": session_id,
                                        "agent_id": agent_id,
                                        "prompt_id": prompt_id,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                        }
                        return;
                    }
                    Err(error) if attempt == 1 || attempt.is_multiple_of(12) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "a leased turn's committed ending could not finish yet; retrying",
                            serde_json::json!({
                                "session_id": session_id,
                                "prompt_id": prompt_id,
                                "attempt": attempt,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// Every step of the ended turn under its claim (history, shown end, task, workflow node),
    /// then the record goes.
    async fn finish_remote_prompt_settlement_once(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        // If a crash or transient write error fell between committing this settlement in
        // `durable_state_store` and saving the projection acknowledgement in
        // `operational_history_store`, restore the monotonic acknowledgement before finishing
        // settlement or starting any successor/repeat.
        if let (Some(sequence), Some(leased_agent_id)) = (
            settlement.projection_sequence,
            settlement.leased_agent_id.as_deref(),
        ) {
            if let Ok(agent) = owned.agent_store.get_agent(&settlement.agent_id) {
                if let Some(binding) = agent
                    .remote_execution()
                    .filter(|binding| binding.leased_agent_id == leased_agent_id)
                {
                    self.acknowledge_remote_projection(binding, sequence)?;
                }
            }
        }
        // Without operational history nothing durable tells whether the commit's own run
        // recorded the history; that run always does, so only a recorded history is resumed.
        owned.record_remote_prompt_ending_steps(
            settlement,
            owned.operational_history_store.capture_enabled(),
        )?;
        if let RemotePromptEndingKind::DispatchRejected { error } = &settlement.kind {
            // The proven refusal returns the leased wake to pending, as its answer.
            if let Some(leased_agent_id) = settlement.leased_agent_id.as_deref() {
                self.record_leased_prompt_event_receipt(
                    &settlement.session_id,
                    &settlement.agent_id,
                    settlement.prompt.id(),
                    leased_agent_id,
                    None,
                    "rejected",
                )?;
            }
            let (task_blocked, dispatches) =
                owned.settle_remote_dispatch_rejection(settlement, error)?;
            if task_blocked {
                self.schedule_agent_lifecycle_sweep();
            }
            self.spawn_workflow_prompt_dispatches(dispatches);
            return owned.finish_remote_prompt_record(settlement);
        }
        // A10: home alone commits the leased task outcome; the ledger ends a task once.
        if let Some(leased_agent_id) = settlement.leased_agent_id.as_deref() {
            let task_failure = settlement.failure.clone().or_else(|| {
                settlement.termination.as_ref().map(|termination| {
                    crate::provider::TurnOutcome::new(
                        crate::provider::TurnOutcomeKind::ProviderCrashed,
                        true,
                        &termination.reason,
                    )
                })
            });
            self.settle_leased_agent_task(
                &settlement.session_id,
                &settlement.agent_id,
                &settlement.prompt,
                leased_agent_id,
                &settlement.provider_run_id,
                task_failure.as_ref(),
            )
            .await?;
        }
        let dispatches = owned.settle_remote_prompt_ending_workflow(settlement)?;
        self.spawn_workflow_prompt_dispatches(dispatches);
        #[cfg(any(test, feature = "test-support"))]
        finisher_pause::before_finish(settlement.prompt.id()).await;
        owned.finish_remote_prompt_record(settlement)
    }
}

impl KernelRuntimeOwnedState {
    /// The last step: the record goes, and with it this run's mark that its end was shown.
    fn finish_remote_prompt_record(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        self.durable_state_store
            .finish_remote_prompt_settlement(settlement)?;
        self.remote_prompt_endings_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(
                settlement.session_id.clone(),
                settlement.prompt.id().to_string(),
            ));
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct ProjectionReceipt {
    pub binding: crate::agent::RemoteAgentBinding,
    pub sequence: Option<u64>,
    pub worker_run: String,
    pub stopped_prompt_ids: Vec<String>,
    pub accepted: bool,
}

/// Post-commit projection work held back while discharging a stopped-run note or storing the
/// projection acknowledgement is retried.
pub(super) struct DeferredProjectionRetry {
    pub agent_id: String,
    pub receipt: ProjectionReceipt,
    pub remote_dispatches: Vec<crate::app::KernelRemotePromptDispatch>,
    pub workflow_remote_dispatches: Vec<crate::app::KernelRemotePromptDispatch>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum FinisherKey {
    Ending(String, String),
    Receipt(String, String, Option<u64>),
}

pub type Finishers = Arc<std::sync::Mutex<BTreeSet<FinisherKey>>>;

/// The one finisher of a record, released when it returns or is dropped.
struct SettlementFinisher {
    finishers: Finishers,
    key: FinisherKey,
}

impl SettlementFinisher {
    fn claim(finishers: &Finishers, session_id: &str, prompt_id: &str) -> Option<Self> {
        Self::claim_key(
            finishers,
            FinisherKey::Ending(session_id.to_owned(), prompt_id.to_owned()),
        )
    }

    fn claim_key(finishers: &Finishers, key: FinisherKey) -> Option<Self> {
        finishers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone())
            .then(|| Self {
                finishers: Arc::clone(finishers),
                key,
            })
    }
}

impl Drop for SettlementFinisher {
    fn drop(&mut self) {
        self.finishers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// Why the worker refused the turn, in words for the person: the record carries it.
fn remote_dispatch_rejection_failure(
    settlement: &RemotePromptSettlement,
) -> crate::provider::TurnOutcome {
    settlement.failure.clone().unwrap_or_else(|| {
        let reason = match &settlement.kind {
            RemotePromptEndingKind::DispatchRejected { error } => error.as_str(),
            RemotePromptEndingKind::TurnEnded => "The worker kernel could not start this turn.",
        };
        crate::provider::TurnOutcome::new(crate::provider::TurnOutcomeKind::Other, false, reason)
    })
}

#[cfg(any(test, feature = "test-support"))]
pub mod finisher_pause {
    //! A test holds the next finisher of one ending right before it claims the record.
    use std::sync::{Arc, Mutex};
    use tokio::sync::Notify;

    type Pause = (String, Arc<Notify>, Arc<Notify>);
    type AdmitPause = (String, Arc<std::sync::Condvar>, Arc<Mutex<(bool, bool)>>);
    static PAUSE: Mutex<Option<Pause>> = Mutex::new(None);
    static FINISH_PAUSE: Mutex<Option<Pause>> = Mutex::new(None);
    static ADMIT_PAUSE: Mutex<Option<AdmitPause>> = Mutex::new(None);

    /// The next finisher of `prompt_id` notifies the first and waits for the second.
    pub fn pause_next(prompt_id: &str) -> (Arc<Notify>, Arc<Notify>) {
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
            prompt_id.to_string(),
            Arc::clone(&reached),
            Arc::clone(&release),
        ));
        (reached, release)
    }

    pub async fn before_claim(prompt_id: &str) {
        let paused = PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|(paused, _, _)| paused == prompt_id);
        if let Some((_, reached, release)) = paused {
            reached.notify_one();
            release.notified().await;
        }
    }

    /// Pauses the finisher of `prompt_id` right before `finish_remote_prompt_record` deletes the
    /// settlement record (after repeat queuing and failed-turn task settlement).
    pub fn pause_before_finish(prompt_id: &str) -> (Arc<Notify>, Arc<Notify>) {
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *FINISH_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
            prompt_id.to_string(),
            Arc::clone(&reached),
            Arc::clone(&release),
        ));
        (reached, release)
    }

    pub async fn before_finish(prompt_id: &str) {
        let paused = FINISH_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|(paused, _, _)| paused == prompt_id);
        if let Some((_, reached, release)) = paused {
            reached.notify_one();
            release.notified().await;
        }
    }

    /// Pauses `repeats_unanswered_leased_turn` right after `admit_agent_task(&repeat)` and before
    /// `submit_remote_prepared_prompt(&repeat)` stores the repeat in SQLite.
    pub fn pause_after_admit(
        prompt_id: &str,
    ) -> (Arc<std::sync::Condvar>, Arc<Mutex<(bool, bool)>>) {
        let cv = Arc::new(std::sync::Condvar::new());
        let state = Arc::new(Mutex::new((false, false)));
        *ADMIT_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((prompt_id.to_string(), Arc::clone(&cv), Arc::clone(&state)));
        (cv, state)
    }

    pub fn after_admit_before_store(prompt_id: &str) {
        let paused = ADMIT_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|(paused, _, _)| paused == prompt_id);
        if let Some((_, cv, state)) = paused {
            let mut guard = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.0 = true;
            cv.notify_all();
            let _ = cv.wait_timeout_while(guard, std::time::Duration::from_secs(10), |s| !s.1);
        }
    }
}

/// Count live retry tasks, including duplicates. This never schedules or gates a retry.
#[cfg(any(test, feature = "test-support"))]
type ProjectionRetryKey = (String, Option<u64>);

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Default)]
pub struct ProjectionRetryProbe(Arc<std::sync::Mutex<Vec<ProjectionRetryKey>>>);

#[cfg(any(test, feature = "test-support"))]
impl ProjectionRetryProbe {
    fn observe(&self, retry: &DeferredProjectionRetry) -> impl Drop {
        struct Live(ProjectionRetryProbe, ProjectionRetryKey);
        impl Drop for Live {
            fn drop(&mut self) {
                let mut live = self.0 .0.lock().unwrap();
                let index = live.iter().position(|key| key == &self.1).unwrap();
                live.swap_remove(index);
            }
        }
        let key = (retry.agent_id.clone(), retry.receipt.sequence);
        self.0.lock().unwrap().push(key.clone());
        Live(self.clone(), key)
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains_sequenced(&self, agent: &str, sequence: u64) -> bool {
        self.0
            .lock()
            .unwrap()
            .iter()
            .any(|(id, seq)| id == agent && *seq == Some(sequence))
    }
}
