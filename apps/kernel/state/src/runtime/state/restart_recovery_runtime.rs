// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Startup reconciliation for durable prompt work left active by a previous kernel process.

use super::prompt_cancellation_owned_state::PromptEnding;
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, Outcome};

pub use chariox_kernel_base::boundary_helpers::{
    is_internal_recovery_prompt_attachment, KERNEL_RECOVERY_ATTACHMENT_PREFIX,
};

pub fn restart_recovery_dispatch(
    session_id: &str,
    agent_id: &str,
    provider_run_id: String,
    prompt: &crate::session::PromptQueueItem,
) -> crate::app::KernelPromptDispatch {
    crate::app::KernelPromptDispatch {
        session_id: session_id.to_string(),
        provider_run_id,
        agent_id: agent_id.to_string(),
        prompt_id: prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: prompt.source_attachment_id().to_string(),
        prompt: prompt.prompt().to_string(),
        hidden_system_context: prompt.hidden_system_context().to_string(),
        attachments: prompt.attachments().to_vec(),
        prompt_origin: prompt.prompt_origin(),
        external_provider: prompt.external_provider().map(str::to_string),
        external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
        external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
        steering: false,
    }
}

/// Row 1091: builds a restart-recovery continuation dispatch when a deferred provider
/// resume failed (e.g. Codex `no rollout found for thread id`) and the turn is rebuilt
/// from Chariox history on a fresh provider thread without repeating completed side effects.
pub fn recovery_continuation_dispatch_for_history_rebuild(
    session: &crate::session::RuntimeSession,
    prompt: &crate::session::PromptQueueItem,
    provider_run_id: String,
    operation_id: &str,
) -> crate::app::KernelPromptDispatch {
    let workflow_rendered_prompt = workflow_turn_rendered_prompt(session, prompt);
    let workflow_dispatch_prompt = workflow_rendered_prompt.as_ref().and_then(|rendered| {
        Some(
            crate::scheduler::prompt_injection::refresh_recovered_workflow_prompt(
                session,
                prompt.workflow_run_id()?,
                prompt.workflow_node_run_id()?,
                rendered,
            ),
        )
    });
    let recovery_material = restart_recovery_prompt_material(
        prompt,
        workflow_rendered_prompt.as_deref(),
        workflow_dispatch_prompt.as_deref(),
    );
    crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id,
        agent_id: prompt.target_agent_id().to_string(),
        prompt_id: prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}"),
        prompt: accepted_recovery_continuation_prompt(operation_id, Some(prompt.prompt())),
        hidden_system_context: recovery_material.hidden_system_context,
        attachments: recovery_material.attachments,
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DurableRestartRecoverySummary {
    pub cancelled_local_prompts_finalized: usize,
    pub accepted_local_redispatched: usize,
    pub uncertain_original_redispatched: usize,
    pub provider_continuations_dispatched: usize,
    pub provider_continuations_in_flight: usize,
    pub remote_reconciliations_started: usize,
    pub uncertain_local_prompts_preserved: usize,
    pub transcript_recovery_pending: usize,
    pub waiting_for_storage: BTreeSet<DurableRestartRecoveryTarget>,
    pub queued_local_prompts_started: usize,
    pub orphaned_workflow_prompts_finalized: usize,
    pub failed_reconciliations: usize,
    pub unrecoverable_local_prompts_cancelled: usize,
    pub handed_off_local_prompts_ended: usize,
    /// Turns that had ended before the restart; nothing was asked again.
    pub finished_local_prompts_ended: usize,
    pub failed_local_prompts: Vec<DurableRestartRecoveryTarget>,
    pub unidentified_local_prompts: Vec<DurableRestartRecoveryTarget>,
    /// Turns that waited on a question when the kernel stopped; nothing can answer them now.
    pub unanswerable_local_prompts: Vec<DurableRestartRecoveryTarget>,
    pub agents_awaiting_vault: BTreeSet<(String, String)>,
}

impl DurableRestartRecoverySummary {
    /// Counts one target's recovery into the pass's summary.
    pub fn add(&mut self, target: Self) {
        let Self {
            cancelled_local_prompts_finalized,
            accepted_local_redispatched,
            uncertain_original_redispatched,
            provider_continuations_dispatched,
            provider_continuations_in_flight,
            remote_reconciliations_started,
            uncertain_local_prompts_preserved,
            transcript_recovery_pending,
            waiting_for_storage,
            queued_local_prompts_started,
            orphaned_workflow_prompts_finalized,
            failed_reconciliations,
            unrecoverable_local_prompts_cancelled,
            handed_off_local_prompts_ended,
            finished_local_prompts_ended,
            failed_local_prompts,
            unidentified_local_prompts,
            unanswerable_local_prompts,
            agents_awaiting_vault,
        } = target;
        self.cancelled_local_prompts_finalized += cancelled_local_prompts_finalized;
        self.accepted_local_redispatched += accepted_local_redispatched;
        self.uncertain_original_redispatched += uncertain_original_redispatched;
        self.provider_continuations_dispatched += provider_continuations_dispatched;
        self.provider_continuations_in_flight += provider_continuations_in_flight;
        self.remote_reconciliations_started += remote_reconciliations_started;
        self.uncertain_local_prompts_preserved += uncertain_local_prompts_preserved;
        self.transcript_recovery_pending += transcript_recovery_pending;
        self.waiting_for_storage.extend(waiting_for_storage);
        self.queued_local_prompts_started += queued_local_prompts_started;
        self.orphaned_workflow_prompts_finalized += orphaned_workflow_prompts_finalized;
        self.failed_reconciliations += failed_reconciliations;
        self.unrecoverable_local_prompts_cancelled += unrecoverable_local_prompts_cancelled;
        self.handed_off_local_prompts_ended += handed_off_local_prompts_ended;
        self.finished_local_prompts_ended += finished_local_prompts_ended;
        self.failed_local_prompts.extend(failed_local_prompts);
        self.unidentified_local_prompts
            .extend(unidentified_local_prompts);
        self.unanswerable_local_prompts
            .extend(unanswerable_local_prompts);
        self.agents_awaiting_vault.extend(agents_awaiting_vault);
    }

    pub fn note_vault_locked(&mut self, session_id: &str, agent_id: &str, error: &DaemonError) {
        if crate::secret::is_chariox_vault_locked_error(error) {
            self.agents_awaiting_vault
                .insert((session_id.to_string(), agent_id.to_string()));
        }
    }
}

pub enum UncertainLocalRecoveryOutcome {
    OriginalRedispatched,
    ContinuationDispatched,
    ContinuationInFlight,
    Preserved,
    TranscriptPending,
    /// The provider had finished the turn before the restart and its answer is in the history.
    AlreadyFinished,
}

pub enum CancelledLocalPromptRestartOutcome {
    Finalized,
    Recovered(UncertainLocalRecoveryOutcome),
}

pub type DurableRestartRecoveryTarget = (String, String, String);
// Wall clock, not attempts: one attempt can take seconds (a launch that waits on a locked Vault).
pub const RESTART_RECOVERY_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);
pub const UNRECOVERABLE_PROMPT_REASON: &str = "The prompt could not be restored after the restart";
// Named only when the kernel saw the locked Vault refuse the launch.
pub const UNRECOVERABLE_PROMPT_VAULT_REASON: &str =
    "The prompt could not be restored after the restart because the Chariox Vault stayed locked";
pub const UNIDENTIFIED_PROMPT_REASON: &str = "The prompt could not be resumed after the restart: no provider session or transcript identified the interrupted turn";
pub const UNTRACKED_PROVIDER_TURN_REASON: &str =
    "The kernel restarted during a provider-started turn whose process was not handed over. Send the request again to continue the conversation";
pub const NO_LIVE_RUN_REASON: &str = "The kernel restarted and no provider run took this turn over, so it was ended. Send the request again to continue";
pub const UNANSWERABLE_PROMPT_REASON: &str = "The kernel restarted while this turn waited for an answer to a question, and that answer can no longer reach it. Send the request again to continue the conversation";
pub const RESTART_RECOVERY_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

pub struct DurableRestartRecoveryTask(pub tokio::task::JoinHandle<()>);

#[cfg(any(test, feature = "test-support"))]
impl DurableRestartRecoveryTask {
    pub async fn wait(&mut self) {
        tokio::time::timeout(std::time::Duration::from_secs(30), &mut self.0)
            .await
            .expect("durable restart recovery task should finish within 30s")
            .expect("durable restart recovery task should not panic");
    }
}

impl Drop for DurableRestartRecoveryTask {
    fn drop(&mut self) {
        // In particular, a publication which never activates must not retain
        // its runtime and exclusive state lease after the listener stops.
        self.0.abort();
    }
}

impl KernelRuntimeOwnedState {
    /// The agent runs here and its last turn's settlement, which starts the queue when it is
    /// done, is not published yet.
    pub fn local_queue_waits_for_ended_turn(&self, session_id: &str, agent_id: &str) -> bool {
        self.prompt_state_owner
            .held_ended_turn(session_id, agent_id)
            .is_some()
            && self
                .agent_store
                .get_agent(agent_id)
                .is_ok_and(|agent| agent.remote_execution().is_none())
    }

    /// The target is still its agent's active turn, runs locally, and its agent
    /// has no running provider run.
    pub fn recovered_prompt_has_no_live_run(
        &self,
        (session_id, agent_id, prompt_id): &DurableRestartRecoveryTarget,
    ) -> bool {
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        let active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.id() == prompt_id
                    && prompt.status() != crate::session::PromptStatus::Cancelling
            });
        let local = self
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| agent.remote_execution().is_none());
        active
            && local
            && !self
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Running)
    }
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn run_durable_restart_recovery_for_test(&self) -> DurableRestartRecoverySummary {
        let targets = self.durable_restart_recovery_targets();
        self.drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await
    }

    pub fn spawn_durable_restart_recovery(&self) -> DurableRestartRecoveryTask {
        // A steer that was being handed to the provider when the kernel stopped
        // may already be in its turn: drop it before recovery can promote it.
        self.owned.reconcile_inactive_local_steers();
        self.drop_cancelled_catalog_continuations();
        // Recovery belongs only to work that survived this kernel restart.
        // Keep that identity set fixed across the retry window so prompts
        // accepted after startup can never be mistaken for orphaned work.
        let recovery_targets = self.durable_restart_recovery_targets();
        let queued_recovery_targets = self.durable_restart_queued_recovery_targets();
        // Read after the hold cleanup: a previous run may have stopped between
        // removing a hold and promoting the work behind it.
        let idle_queue_agents = self.durable_restart_idle_queue_agents(&queued_recovery_targets);
        let uncertain_steer_targets = self.durable_restart_uncertain_remote_steer_targets();
        let unconfirmed_inbox_steers = self
            .owned
            .durable_state_store
            .agent_unconfirmed_leased_steers()
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not list unconfirmed leased inbox steers; their workers are not asked again until the next restart",
                    serde_json::json!({"error": error.to_string()}),
                );
                Vec::new()
            });
        crate::logging::info_with_fields(
            "durable_state.recovery",
            "captured durable restart recovery targets",
            serde_json::json!({
                "active_prompt_targets": recovery_targets.len(),
                "queued_publication_targets": queued_recovery_targets.len(),
                "uncertain_remote_steer_targets": uncertain_steer_targets.len(),
                "unconfirmed_inbox_steers": unconfirmed_inbox_steers.len(),
            }),
        );
        let state = self.clone();
        DurableRestartRecoveryTask(tokio::spawn(async move {
            state.owned.publication_activation.wait().await;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            for agent in state.owned.agent_store.list_agents() {
                if agent.pending_profile().is_none() {
                    continue;
                }
                let applied = state
                    .owned
                    .session_store
                    .get_session(agent.session_id())
                    .and_then(|session| {
                        state
                            .owned
                            .apply_agent_profile_after_turn(&session, agent.id())
                    });
                if let Err(error) = applied {
                    tracing::warn!(agent_id = agent.id(), %error, "restoring pending agent profile failed");
                }
            }
            state.resolve_stored_agent_models().await;
            state.owned.settle_ended_turns_after_restart();
            // A leased turn's committed ending finishes before its successor starts.
            state
                .resume_remote_prompt_settlements_after_restart(&idle_queue_agents)
                .await;
            // Where the turn before the queue is still held, its settlement starts the queue once
            // that turn's end is published. Starting it here would launch the next turn's provider
            // first, perhaps on the thread the settlement is about to retire.
            let idle_queue_agents = idle_queue_agents
                .into_iter()
                .filter(|(session_id, agent_id)| {
                    !state
                        .owned
                        .local_queue_waits_for_ended_turn(session_id, agent_id)
                })
                .collect::<BTreeSet<_>>();
            state.resume_idle_agent_trigger_queues(idle_queue_agents);
            for (session_id, agent_id, prompt_id) in uncertain_steer_targets {
                state.spawn_remote_queued_steer_receipt_reconciliation(
                    session_id, agent_id, prompt_id,
                );
            }
            for (room, agent, steer_id) in unconfirmed_inbox_steers {
                state.spawn_leased_inbox_steer_reconciliation(room, agent, steer_id);
            }
            let summary = state
                .drive_durable_restart_recovery(
                    &recovery_targets,
                    &queued_recovery_targets,
                    RESTART_RECOVERY_WINDOW,
                    RESTART_RECOVERY_RETRY_DELAY,
                )
                .await;
            crate::logging::info_with_fields(
                "durable_state.recovery",
                "reconciled durable runtime work after kernel restart",
                serde_json::json!({
                    "cancelled_local_prompts_finalized": summary.cancelled_local_prompts_finalized,
                    "accepted_local_redispatched": summary.accepted_local_redispatched,
                    "uncertain_original_redispatched": summary.uncertain_original_redispatched,
                    "provider_continuations_dispatched": summary.provider_continuations_dispatched,
                    "provider_continuations_in_flight": summary.provider_continuations_in_flight,
                    "remote_reconciliations_started": summary.remote_reconciliations_started,
                    "uncertain_local_prompts_preserved": summary.uncertain_local_prompts_preserved,
                    "transcript_recovery_pending": summary.transcript_recovery_pending,
                    "queued_local_prompts_started": summary.queued_local_prompts_started,
                    "orphaned_workflow_prompts_finalized": summary.orphaned_workflow_prompts_finalized,
                    "failed_reconciliations": summary.failed_reconciliations,
                    "unrecoverable_local_prompts_cancelled": summary.unrecoverable_local_prompts_cancelled,
                    "handed_off_local_prompts_ended": summary.handed_off_local_prompts_ended,
                    "finished_local_prompts_ended": summary.finished_local_prompts_ended,
                }),
            );
        }))
    }

    pub async fn drive_durable_restart_recovery(
        &self,
        recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
        queued_recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
        window: std::time::Duration,
        retry_delay: std::time::Duration,
    ) -> DurableRestartRecoverySummary {
        let summary = self
            .drive_durable_restart_recovery_passes(
                recovery_targets,
                queued_recovery_targets,
                window,
                retry_delay,
            )
            .await;
        // Recovered prompts claimed their handed-over turns by now.
        #[cfg(unix)]
        crate::hot_reload::end_unclaimed_providers();
        self.end_background_provider_tools_left_by_restart();
        self.end_agent_covers_left_by_restart();
        // Recovery gave every turn it could continue a running provider. A turn
        // still active without one would show as running while nothing works
        // on it, and hold the prompts queued behind it.
        let mut summary = summary;
        let stranded = recovery_targets
            .iter()
            .filter(|target| self.owned.recovered_prompt_has_no_live_run(target))
            .cloned()
            .collect::<Vec<_>>();
        self.end_prompts_interrupted_by_restart(
            &mut summary,
            stranded
                .into_iter()
                .map(|target| (target, NO_LIVE_RUN_REASON)),
        )
        .await;
        summary
    }

    /// The covers a hot reload handed over end with the runs no recovered prompt claimed: those
    /// runs ended with their turns, and nothing else drops what they covered (row 776).
    pub fn end_agent_covers_left_by_restart(&self) {
        let owned = &self.owned;
        let covering_runs = owned
            .provider_process_tracking
            .read()
            .agent_covered
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let ended = covering_runs
            .into_iter()
            .filter(|run_id| {
                !owned
                    .provider_store
                    .get_run(run_id)
                    .is_ok_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
            })
            .collect::<Vec<_>>();
        let mut tracking = owned.provider_process_tracking.write();
        for run_id in ended {
            tracking.agent_covered.remove(&run_id);
        }
    }

    /// A provider process this kernel did not take over from its predecessor
    /// is gone, and the background commands it ran with it.
    pub fn end_background_provider_tools_left_by_restart(&self) {
        let owned = &self.owned;
        for session in owned.session_store.list_all_sessions() {
            let runs = match owned
                .operational_history_store
                .provider_runs_with_background_tools(session.id())
            {
                Ok(runs) => runs,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.history",
                        "failed to find background provider tools after restart",
                        serde_json::json!({
                            "session_id": session.id(),
                            "error": error.to_string(),
                        }),
                    );
                    continue;
                }
            };
            for (provider_run_id, agent_id) in runs {
                let live = owned
                    .provider_store
                    .get_run(&provider_run_id)
                    .is_ok_and(|run| run.state() != crate::provider::ProviderRunState::Ended);
                if live {
                    continue;
                }
                if let Err(error) =
                    owned.end_background_provider_tools(session.id(), &provider_run_id, &agent_id)
                {
                    crate::logging::warn_with_fields(
                        "daemon.history",
                        "failed to end background provider tools after restart",
                        serde_json::json!({
                            "session_id": session.id(),
                            "provider_run_id": provider_run_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
    }

    pub async fn drive_durable_restart_recovery_passes(
        &self,
        recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
        queued_recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
        window: std::time::Duration,
        retry_delay: std::time::Duration,
    ) -> DurableRestartRecoverySummary {
        // The interrupted turns' commands may still be running: end them before any provider
        // resumes, or the resumed turn runs the same command beside them.
        match tokio::task::spawn_blocking(crate::app::stop_processes_left_by_dead_kernels).await {
            Ok(stopped) if stopped > 0 => crate::logging::warn_with_fields(
                "durable_state.recovery",
                "ended processes a dead kernel left behind",
                serde_json::json!({ "processes": stopped }),
            ),
            Ok(_) => {}
            Err(error) => crate::logging::error_with_fields(
                "durable_state.recovery",
                "failed to end processes a dead kernel left behind",
                serde_json::json!({ "error": error.to_string() }),
            ),
        }
        if let Err(error) = self.recover_child_completions().await {
            tracing::warn!(%error, "could not recover pending worker answers");
        }
        Box::pin(self.continue_catalog_tasks_after_restart()).await;
        let started = std::time::Instant::now();
        // The unlock is held across the next attempt so the redelivery never needs to prompt.
        let mut vault_unlocks = Vec::new();
        // An owner who dismissed the unlock is not asked again by this recovery: the
        // prompt settles Cancelled at the end of the window and the owner resends it.
        let mut vault_declined = BTreeSet::new();
        loop {
            let mut summary = self
                .recover_durable_runtime_after_restart_targets(
                    recovery_targets,
                    queued_recovery_targets,
                )
                .await;
            // Nothing can answer a question the old process asked, so those turns end now.
            let unanswerable = std::mem::take(&mut summary.unanswerable_local_prompts)
                .into_iter()
                .map(|target| (target, UNANSWERABLE_PROMPT_REASON));
            self.end_prompts_interrupted_by_restart(&mut summary, unanswerable)
                .await;
            let expired = started.elapsed() >= window;
            if expired
                || (summary.transcript_recovery_pending == 0 && summary.failed_reconciliations == 0)
            {
                if expired {
                    self.cancel_unrecoverable_local_prompts_after_restart(&mut summary)
                        .await;
                }
                // A delivered answer is local. It needs neither a live provider
                // nor the reconciliation window. Retry only its own target.
                while !summary.waiting_for_storage.is_empty() {
                    tokio::time::sleep(retry_delay).await;
                    if self.owned.restart_storage_blocked() {
                        continue;
                    }
                    for (room, agent, id) in std::mem::take(&mut summary.waiting_for_storage) {
                        let Ok(session) = self.owned.session_store.get_session(&room) else {
                            continue;
                        };
                        if let Some(active) = self
                            .owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, &agent)
                            .filter(|active| active.id() == id)
                        {
                            summary
                                .add(self.recover_restart_target(&session, &agent, active).await);
                        }
                    }
                }
                return summary;
            }
            vault_unlocks.clear();
            vault_unlocks.extend(
                self.unlock_vault_for_failed_recoveries(&summary, &mut vault_declined)
                    .await,
            );
            tokio::time::sleep(retry_delay).await;
        }
    }

    /// MP-08/MP-09/MP-10 G13: no provider turn is owed for this prompt, because its turn yielded
    /// or its task settled before the kernel stopped, or because the task went on under a
    /// continuation prompt (the ledger names that one now). The ledger refuses to redispatch the
    /// prompt, and retrying that for the whole recovery window held the task's fired wakes for
    /// minutes and then ended it with a failure card for a turn that had gone on.
    pub fn local_prompt_task_handed_off(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> bool {
        let prompt_id = prompt.id();
        // A continuation prompt names its task in its durable `task:<task>:<revision>` fingerprint,
        // so it is found after the task went on under a later continuation as well.
        let continued_task = prompt
            .durable_operation_fingerprint()
            .and_then(|fingerprint| fingerprint.strip_prefix("task:"))
            .and_then(|value| value.rsplit_once(':'))
            .map(|(task, _)| task);
        self.owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))
            .is_ok_and(|tasks| {
                tasks.iter().any(|task| {
                    let settled = task.prompt_id == prompt_id
                        && task.pending_prompt_id.is_none()
                        && task.state
                            != crate::durable_state::agent_lifecycle::ExecutionState::Working;
                    let continued = (task.task_id == prompt_id
                        || continued_task == Some(task.task_id.as_str()))
                        && task.prompt_id != prompt_id
                        && task.pending_prompt_id.as_deref() != Some(prompt_id);
                    settled || continued
                })
            })
    }

    /// Ends the prompt without touching its task, which keeps its wait or outcome, and delivers
    /// what the task's inbox already holds.
    pub async fn end_handed_off_local_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, agent_id, Some(prompt.id()))
        else {
            return Ok(());
        };
        self.owned
            .mirror_prompt_owner_agent_state(session_id, agent_id)?;
        let provider_run_id = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .map(|run| run.id().to_string());
        // Not a cancellation of the node: its task keeps the wait, and the workflow keeps the
        // node live for the wake.
        let queue_head_deferred = self
            .release_cancelled_local_prompt_after_restart(
                session_id,
                agent_id,
                &prompt,
                provider_run_id.as_deref(),
                PromptEnding::HandedOff,
            )
            .await?;
        if queue_head_deferred {
            Box::pin(self.advance_project_queued_prompt_after_settlement(session_id, agent_id))
                .await;
        }
        // A retired loader prompt's continuation goes on behind it.
        Box::pin(self.continue_catalog_task_of_retired_loader(session_id, agent_id, prompt.id()))
            .await;
        Box::pin(self.deliver_agent_inbox(session_id, agent_id)).await
    }

    /// The synchronous redelivery cannot open the Vault unlock, so a launch that needs a locked
    /// Vault would fail silently until the window ends. Ask the owner here, once per agent.
    pub async fn unlock_vault_for_failed_recoveries(
        &self,
        summary: &DurableRestartRecoverySummary,
        declined: &mut BTreeSet<(String, String)>,
    ) -> Vec<super::runtime_vault_unlock_state::VaultUnlockGuard> {
        let mut unlocks = Vec::new();
        for (session_id, agent_id) in &summary.agents_awaiting_vault {
            if declined.contains(&(session_id.clone(), agent_id.clone())) {
                continue;
            }
            match self
                .ensure_vault_unlocked_for_agent(session_id, agent_id, "restore interrupted prompt")
                .await
            {
                Ok(guard) => unlocks.push(guard),
                Err(error) => {
                    declined.insert((session_id.clone(), agent_id.clone()));
                    log_restart_recovery_failure(session_id, agent_id, "vault-unlock", &error)
                }
            }
        }
        unlocks
    }

    /// A prompt restart recovery still cannot redeliver after its whole retry window (a locked
    /// Vault nobody unlocked, a provider that will not launch, a turn no provider session or
    /// transcript identifies) must not hold its agent's queue forever, nor leave the agent
    /// `working` with no provider run: settle it Cancelled with the reason, so the person can
    /// resend.
    pub async fn cancel_unrecoverable_local_prompts_after_restart(
        &self,
        summary: &mut DurableRestartRecoverySummary,
    ) {
        let awaiting_vault = summary.agents_awaiting_vault.clone();
        let unrecoverable = std::mem::take(&mut summary.failed_local_prompts)
            .into_iter()
            .map(|target| {
                let reason = unrecoverable_reason(&awaiting_vault, &target);
                (target, reason)
            });
        let unidentified = std::mem::take(&mut summary.unidentified_local_prompts)
            .into_iter()
            .map(|target| (target, UNIDENTIFIED_PROMPT_REASON));
        self.end_prompts_interrupted_by_restart(summary, unrecoverable.chain(unidentified))
            .await;
    }

    /// Settles each prompt as interrupted by the restart, with the reason it was given.
    pub async fn end_prompts_interrupted_by_restart(
        &self,
        summary: &mut DurableRestartRecoverySummary,
        prompts: impl Iterator<Item = (DurableRestartRecoveryTarget, &'static str)>,
    ) {
        for ((session_id, agent_id, prompt_id), reason) in prompts {
            let cancelled = async {
                let session = self.owned.session_store.get_session(&session_id)?;
                let before = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id);
                let Some(prompt) = self
                    .owned
                    .prompt_state_owner
                    .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(&prompt_id))
                else {
                    return Ok(None);
                };
                if let Err(error) = self
                    .owned
                    .mirror_prompt_owner_agent_state(&session_id, &agent_id)
                {
                    if let Some(before) = before.as_ref().filter(|p| p.id() == prompt.id()) {
                        self.owned
                            .prompt_state_owner
                            .take_back_cancellation(&session, &agent_id, before);
                    }
                    return Err(error);
                }
                self.finalize_cancelled_local_prompt_after_restart(
                    &session_id,
                    &agent_id,
                    &prompt,
                    PromptEnding::InterruptedByRestart(reason),
                )
                .await?;
                Ok::<_, DaemonError>(Some(prompt))
            }
            .await;
            match cancelled {
                Ok(Some(prompt)) => {
                    summary.unrecoverable_local_prompts_cancelled += 1;
                    if let Err(error) = self.owned.block_failed_prompt_task(
                        &session_id,
                        &agent_id,
                        &prompt,
                        None,
                        reason,
                    ) {
                        log_restart_recovery_failure(&session_id, &agent_id, &prompt_id, &error);
                    }
                    if let Err(error) = self
                        .settle_interrupted_inbox_delivery_after_restart(
                            &session_id,
                            &agent_id,
                            &prompt_id,
                        )
                        .await
                    {
                        log_restart_recovery_failure(&session_id, &agent_id, &prompt_id, &error);
                    }
                    if let Err(error) = self
                        .announce_child_interrupted(&session_id, &agent_id, &prompt_id, reason)
                        .await
                    {
                        log_restart_recovery_failure(&session_id, &agent_id, &prompt_id, &error);
                    }
                    let recipients = self
                        .owned
                        .attachment_store
                        .list_session_attachment_ids(&session_id);
                    self.owned.record_error_notice_for_agent(
                        &session_id,
                        None,
                        Some(&agent_id),
                        recipients,
                        PromptEnding::InterruptedByRestart(reason)
                            .outcome()
                            .notice(),
                    );
                }
                Ok(None) => {}
                Err(DaemonError::StorageFull { .. }) => {
                    summary
                        .waiting_for_storage
                        .insert((session_id, agent_id, prompt_id));
                }
                Err(error) => {
                    log_restart_recovery_failure(&session_id, &agent_id, &prompt_id, &error)
                }
            }
        }
    }

    /// When restart recovery ends an interrupted prompt whose inbox delivery was never confirmed
    /// accepted by its provider, fail `"message"` deliveries (waking local senders) and recover
    /// non-message wakes to `"pending"` so resumed tasks' obligations stay settleable after Resume.
    pub async fn settle_interrupted_inbox_delivery_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        self.settle_interrupted_inbox_delivery_after_restart_with_reason(
            session_id, agent_id, prompt_id, None,
        )
        .await
    }

    pub async fn settle_interrupted_inbox_delivery_after_restart_with_reason(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        detail: Option<&str>,
    ) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        let rows = store.agent_events_for_prompt(session_id, agent_id, prompt_id)?;
        let Some(lead) = rows
            .iter()
            .find(|row| matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked"))
        else {
            return Ok(());
        };
        let senders: BTreeSet<(String, String)> = rows
            .iter()
            .filter(|row| {
                row.kind == "message"
                    && matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked")
            })
            .map(|row| {
                let sender_room = row.payload["sender_room_id"]
                    .as_str()
                    .unwrap_or(session_id)
                    .to_string();
                (sender_room, row.source_id.clone())
            })
            .collect();
        store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::SettleInterruptedDelivery {
                room: session_id.to_string(),
                agent: agent_id.to_string(),
                sequence: lead.sequence,
                detail: detail.map(str::to_owned),
                now: crate::session::unix_epoch_ms(),
            },
        )?;
        for (sender_room, sender_agent) in senders {
            let local_sender = self
                .owned
                .agent_store
                .get_agent(&sender_agent)
                .is_ok_and(|agent| agent.session_id() == sender_room);
            if !local_sender {
                continue;
            }
            if let Err(error) =
                Box::pin(self.deliver_agent_inbox(&sender_room, &sender_agent)).await
            {
                log_restart_recovery_failure(&sender_room, &sender_agent, prompt_id, &error);
            }
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn recover_durable_runtime_after_restart(&self) -> DurableRestartRecoverySummary {
        self.drop_cancelled_catalog_continuations();
        self.recover_child_completions()
            .await
            .expect("worker answer recovery");
        Box::pin(self.continue_catalog_tasks_after_restart()).await;
        let recovery_targets = self.durable_restart_recovery_targets();
        let queued_recovery_targets = self.durable_restart_queued_recovery_targets();
        self.recover_durable_runtime_after_restart_targets(
            &recovery_targets,
            &queued_recovery_targets,
        )
        .await
    }

    /// An owner's cancellation of a queued catalog continuation that the kernel stopped inside
    /// is finished before any queue head is read, so no promotion meets the entry.
    pub fn drop_cancelled_catalog_continuations(&self) {
        if let Err(error) = self.owned.drop_cancelled_catalog_continuations() {
            crate::logging::error_with_fields(
                "durable_state.recovery",
                "could not drop cancelled queued catalog continuations",
                serde_json::json!({"error": error.to_string()}),
            );
        }
    }

    pub fn durable_restart_recovery_targets(&self) -> BTreeSet<DurableRestartRecoveryTarget> {
        let mut targets = BTreeSet::new();
        for session in self.owned.session_store.list_all_sessions() {
            for (agent_id, prompt_state) in session.prompt_states() {
                let Some(prompt) = prompt_state.active_prompt() else {
                    continue;
                };
                let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
                    continue;
                };
                let local_workspace_available = agent.remote_execution().is_some()
                    || std::path::Path::new(
                        agent.worktree_id().unwrap_or_else(|| session.worktree_id()),
                    )
                    .exists();
                if !local_workspace_available {
                    continue;
                }
                targets.insert((
                    session.id().to_string(),
                    agent_id.to_string(),
                    prompt.id().to_string(),
                ));
            }
        }
        targets
    }

    pub fn durable_restart_queued_recovery_targets(
        &self,
    ) -> BTreeSet<DurableRestartRecoveryTarget> {
        self.owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .flat_map(|session| {
                session
                    .prompt_states()
                    .iter()
                    .filter(|(_, prompt_state)| prompt_state.active_prompt().is_none())
                    .filter_map(|(agent_id, prompt_state)| {
                        let prompt = prompt_state.queued_prompts().front()?;
                        recoverable_queued_workflow_prompt(&session, prompt).then(|| {
                            (
                                session.id().to_string(),
                                agent_id.to_string(),
                                prompt.id().to_string(),
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Agents that stopped idle with ordinary accepted work still queued.
    /// Publication prompts have their own recovery path and are left to it.
    pub fn durable_restart_idle_queue_agents(
        &self,
        queued_recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
    ) -> BTreeSet<(String, String)> {
        self.owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .flat_map(|session| {
                session
                    .prompt_states()
                    .iter()
                    .filter(|(_, prompt_state)| prompt_state.active_prompt().is_none())
                    .filter_map(|(agent_id, prompt_state)| {
                        let prompt = prompt_state.queued_prompts().front()?;
                        let held = prompt.local_steer_submitted()
                            || prompt.remote_steer_outcome_uncertainty().is_some();
                        let publication = queued_recovery_targets.iter().any(
                            |(session_id, queued_agent_id, _)| {
                                session_id == session.id() && queued_agent_id == agent_id
                            },
                        );
                        let blocked = self
                            .owned
                            .agent_has_open_blocked_task(session.id(), agent_id)
                            .unwrap_or(true);
                        (!held && !publication && !blocked && prompt.launch_wait().is_none())
                            .then(|| (session.id().to_string(), agent_id.to_string()))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub fn durable_restart_uncertain_remote_steer_targets(
        &self,
    ) -> BTreeSet<DurableRestartRecoveryTarget> {
        self.owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .flat_map(|session| {
                session
                    .prompt_states()
                    .iter()
                    .flat_map(|(agent_id, prompt_state)| {
                        prompt_state
                            .queued_prompts()
                            .iter()
                            .filter(|prompt| prompt.remote_steer_outcome_uncertainty().is_some())
                            .map(|prompt| {
                                (
                                    session.id().to_string(),
                                    agent_id.to_string(),
                                    prompt.id().to_string(),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub async fn recover_durable_runtime_after_restart_targets(
        &self,
        recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
        queued_recovery_targets: &BTreeSet<DurableRestartRecoveryTarget>,
    ) -> DurableRestartRecoverySummary {
        let mut summary = DurableRestartRecoverySummary::default();
        if !self.owned.publication_activation.is_active() {
            return summary;
        }
        match self
            .with_app_side_effect_blocking(|app| {
                app.operational_history_store()
                    .pending_leased_accounting_agents()
            })
            .await
        {
            Ok(targets) => {
                for (session, agent) in targets {
                    self.spawn_remote_prompt_projection_drain(session, agent);
                }
            }
            Err(error) => {
                summary.failed_reconciliations += 1;
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not resume settled accounting retries",
                    serde_json::json!({"error":error.to_string()}),
                );
            }
        }
        self.withdraw_interrupted_machine_approvals();
        summary.failed_reconciliations += self.recover_agent_moves_after_restart().await;
        let sessions = self.owned.session_store.list_all_sessions();
        // Queued workflow work (published, or started by a user) was durably admitted but never
        // delivered to a provider, so it can start without repeating any effects. Resume it
        // before transcript reconciliation for unrelated interactive sessions, which may require
        // slow provider scans or retries.
        for (session_id, agent_id, prompt_id) in queued_recovery_targets {
            match self
                .recover_queued_local_prompt_after_restart(session_id, agent_id, prompt_id, true)
            {
                Ok(Some(dispatches)) => {
                    summary.queued_local_prompts_started += 1;
                    self.spawn_workflow_prompt_dispatches(dispatches);
                }
                Ok(None) => {}
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.note_vault_locked(session_id, agent_id, &error);
                    log_restart_recovery_failure(session_id, agent_id, prompt_id, &error);
                }
            }
        }
        let mut targets = Vec::new();
        for session in &sessions {
            for (agent_id, prompt_state) in session.prompt_states() {
                let Some(prompt) = prompt_state.active_prompt().cloned() else {
                    continue;
                };
                if recovery_targets.contains(&(
                    session.id().to_string(),
                    agent_id.to_string(),
                    prompt.id().to_string(),
                )) {
                    targets.push((session, agent_id, prompt));
                }
            }
        }
        // Each agent's turn recovers on its own: one agent's transcript scan, provider launch or
        // handoff must not hold back the turns of every agent after it.
        let recovered = futures_util::future::join_all(targets.into_iter().map(
            |(session, agent_id, prompt)| self.recover_restart_target(session, agent_id, prompt),
        ))
        .await;
        for target in recovered {
            summary.add(target);
        }
        for session in sessions {
            self.spawn_workflow_prompt_dispatches(
                self.owned
                    .workflow_maybe_start_next_queued_prompt(session.id()),
            );
        }
        // Active workflow nodes re-acquired their process-local workspace claims during
        // `restore_durable_state()` before recovery began. Retrying blocked nodes here unblocks
        // runs whose former holder finished or ended during recovery, while runs waiting behind
        // a still-running holder stay in `BlockedOnWorkspaceClaim` and mark that holder contended
        // so they wake as soon as it ends.
        self.spawn_workflow_prompt_dispatches(self.owned.workflow_retry_blocked_claims());
        summary
    }

    /// Recovers one agent's turn that was active when the kernel stopped.
    pub async fn recover_restart_target(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        prompt: crate::session::PromptQueueItem,
    ) -> DurableRestartRecoverySummary {
        let mut summary = DurableRestartRecoverySummary::default();
        let delivery_phase = prompt.durable_delivery_phase();
        let agent = match self.owned.agent_store.get_agent(agent_id) {
            Ok(agent) => agent,
            Err(error) => {
                summary.failed_reconciliations += 1;
                log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                return summary;
            }
        };
        let uncertain_remote_delivery = agent.remote_execution().is_some()
            && (prompt.durable_delivery_reconciliation_pending()
                || delivery_phase == Some(crate::session::DurablePromptDeliveryPhase::Dispatching));
        if !uncertain_remote_delivery
            && prompt.workflow_run_id().is_some()
            && self
                .owned
                .session_store
                .read()
                .resolve_workflow_run_ref(
                    session.id(),
                    prompt.workflow_run_id().expect("checked above"),
                )
                .is_err()
        {
            match self
                .finalize_orphaned_workflow_prompt_after_restart(session.id(), agent_id, &prompt)
                .await
            {
                Ok(()) => summary.orphaned_workflow_prompts_finalized += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            return summary;
        }
        if agent.remote_execution().is_some() {
            match self
                .recover_remote_prompt_after_kernel_restart(
                    session.id(),
                    agent_id,
                    delivery_phase,
                    prompt.durable_delivery_provider_run_id(),
                )
                .await
            {
                Ok(true) => summary.remote_reconciliations_started += 1,
                Ok(false) => summary.failed_reconciliations += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            return summary;
        }
        let storage = &self.owned.provider_storage_waits;
        let key = super::provider_storage_recovery::turn_key(session.id(), agent_id, prompt.id());
        if let Some(record) = storage.records.get(&key) {
            let target = (
                session.id().to_owned(),
                agent_id.to_owned(),
                prompt.id().to_owned(),
            );
            let saved = record.settled();
            let stopped =
                record.stopped() || prompt.status() == crate::session::PromptStatus::Cancelling;
            let restored = if self.owned.restart_storage_blocked() {
                Err(DaemonError::StorageFull { volume: None })
            } else if stopped {
                self.finish_saved_stop(session.id(), agent_id, &prompt)
                    .await
                    .map(|()| true)
            } else {
                self.restore_answer(session.id(), agent_id, &prompt, record)
                    .await
            };
            match restored {
                Ok(true) => {
                    if stopped {
                        summary.cancelled_local_prompts_finalized += 1;
                    } else {
                        summary.finished_local_prompts_ended += 1;
                    }
                    storage.records.write(key, None);
                }
                Ok(false) => {
                    let reason = "The disk was full when Chariox restarted. The end of this answer was not saved.";
                    self.end_prompts_interrupted_by_restart(
                        &mut summary,
                        std::iter::once((target, reason)),
                    )
                    .await;
                    if summary.unrecoverable_local_prompts_cancelled == 1 {
                        storage.records.write(key, None);
                    }
                }
                Err(DaemonError::StorageFull { .. }) => {
                    summary.waiting_for_storage.insert(target);
                }
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.failed_local_prompts.push(target);
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            let changed = {
                let mut pending = storage
                    .recovering
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if summary.waiting_for_storage.is_empty() {
                    pending.remove(&key).is_some()
                } else if let std::collections::btree_map::Entry::Vacant(slot) = pending.entry(key)
                {
                    slot.insert((crate::session::unix_epoch_ms(), saved));
                    true
                } else {
                    false
                }
            };
            if changed {
                self.owned.publish_storage_wait_change(session.id());
            }
            return summary;
        }
        // A question the turn blocked on died with the old process. Resuming the
        // provider would hand the model a refusal nobody gave; end the turn as
        // interrupted by the restart instead. A graceful stop withdrew the card
        // and left the mark on the prompt; a crash left the card. A card handed
        // over across a planned hot reload already has a live responder here.
        if prompt.question_wait_stopped()
            || session
                .active_interaction_for_agent(agent_id)
                .is_some_and(|interaction| {
                    interaction.kind() == crate::session::RuntimeInteractionKind::Choice
                        && interaction.native_origin().is_some()
                        && !self
                            .owned
                            .has_adopted_waiting_tool_call(session.id(), interaction.id())
                })
        {
            summary.unanswerable_local_prompts.push((
                session.id().to_string(),
                agent_id.to_string(),
                prompt.id().to_string(),
            ));
            return summary;
        }
        // Checked before an owner's cancellation: the retirement itself writes the
        // prompt `Cancelling`, and a stop right after that must still finish it.
        if let Some(task) = self.catalog_task_retiring_its_loader(session.id(), agent_id, &prompt) {
            match self
                .retire_catalog_loader_after_restart(session.id(), agent_id, &prompt, &task)
                .await
            {
                Ok(()) => summary.handed_off_local_prompts_ended += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            return summary;
        }
        if prompt.status() == crate::session::PromptStatus::Cancelling {
            // Row 637: retire and end any handed-over provider for this cancelling turn before
            // releasing the prompt and promoting any queued follow-up turn.
            #[cfg(unix)]
            crate::hot_reload::end_cancelled_provider_run(session.id(), agent_id);
            if let Err(error) = self.withdraw_catalog_continuation_of_cancelled_loader(
                session.id(),
                agent_id,
                &prompt,
            ) {
                summary.failed_reconciliations += 1;
                log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                return summary;
            }
            let stopped_task = match self.cancel_stopped_turn_task_after_restart(
                session.id(),
                agent_id,
                &prompt,
            ) {
                Ok(stopped_task) => stopped_task,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                    return summary;
                }
            };
            match self
                .finalize_cancelled_local_prompt_after_restart(
                    session.id(),
                    agent_id,
                    &prompt,
                    PromptEnding::Cancelled,
                )
                .await
            {
                Ok(CancelledLocalPromptRestartOutcome::Finalized) => {
                    summary.cancelled_local_prompts_finalized += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::OriginalRedispatched,
                )) => {
                    summary.uncertain_original_redispatched += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::ContinuationDispatched,
                )) => {
                    summary.provider_continuations_dispatched += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::ContinuationInFlight,
                )) => {
                    summary.provider_continuations_in_flight += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::AlreadyFinished,
                )) => {
                    summary.finished_local_prompts_ended += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::Preserved,
                )) => {
                    summary.uncertain_local_prompts_preserved += 1;
                }
                Ok(CancelledLocalPromptRestartOutcome::Recovered(
                    UncertainLocalRecoveryOutcome::TranscriptPending,
                )) => {
                    summary.transcript_recovery_pending += 1;
                    summary.unidentified_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                }
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.failed_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                    summary.note_vault_locked(session.id(), agent_id, &error);
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            if let Some(stopped_task) = stopped_task {
                self.spawn_workflow_prompt_dispatches(WorkflowPromptDispatches {
                    stopped_task_settlements: vec![(stopped_task, prompt.clone())],
                    ..Default::default()
                });
            }
            return summary;
        }
        #[cfg(unix)]
        if let Some(result) = self
            .resume_handed_over_goal_approval(session.id(), agent_id, &prompt)
            .await
        {
            match result {
                Ok(()) => summary.uncertain_original_redispatched += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.failed_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                    summary.note_vault_locked(session.id(), agent_id, &error);
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            return summary;
        }
        if self.local_prompt_task_handed_off(session.id(), agent_id, &prompt) {
            match self
                .end_handed_off_local_prompt_after_restart(session.id(), agent_id, &prompt)
                .await
            {
                Ok(()) => summary.handed_off_local_prompts_ended += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            }
            return summary;
        }
        match delivery_phase {
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
                if prompt.durable_recovery_operation_id().is_some() =>
            {
                match self
                    .continue_accepted_recovery_local_prompt(session, &agent, &prompt)
                    .await
                {
                    Ok(()) => summary.provider_continuations_dispatched += 1,
                    Err(error) => {
                        summary.failed_reconciliations += 1;
                        summary.failed_local_prompts.push((
                            session.id().to_string(),
                            agent_id.to_string(),
                            prompt.id().to_string(),
                        ));
                        summary.note_vault_locked(session.id(), agent_id, &error);
                        log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                    }
                }
            }
            Some(crate::session::DurablePromptDeliveryPhase::Accepted) => match self
                .redispatch_local_prompt(session.id(), agent_id, &prompt)
                .await
            {
                Ok(()) => summary.accepted_local_redispatched += 1,
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.failed_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                    summary.note_vault_locked(session.id(), agent_id, &error);
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            },
            Some(
                crate::session::DurablePromptDeliveryPhase::Dispatching
                | crate::session::DurablePromptDeliveryPhase::Delivered,
            ) => match self
                .reconcile_uncertain_local_prompt(
                    session.id(),
                    &agent,
                    &prompt,
                    delivery_phase.expect("matched delivery phase"),
                )
                .await
            {
                Ok(UncertainLocalRecoveryOutcome::OriginalRedispatched) => {
                    summary.uncertain_original_redispatched += 1;
                }
                Ok(UncertainLocalRecoveryOutcome::ContinuationDispatched) => {
                    summary.provider_continuations_dispatched += 1;
                }
                Ok(UncertainLocalRecoveryOutcome::ContinuationInFlight) => {
                    summary.provider_continuations_in_flight += 1;
                }
                Ok(UncertainLocalRecoveryOutcome::AlreadyFinished) => {
                    summary.finished_local_prompts_ended += 1;
                }
                Ok(UncertainLocalRecoveryOutcome::Preserved) => {
                    summary.uncertain_local_prompts_preserved += 1;
                }
                Ok(UncertainLocalRecoveryOutcome::TranscriptPending) => {
                    summary.transcript_recovery_pending += 1;
                    summary.unidentified_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                }
                Err(error) => {
                    summary.failed_reconciliations += 1;
                    summary.failed_local_prompts.push((
                        session.id().to_string(),
                        agent_id.to_string(),
                        prompt.id().to_string(),
                    ));
                    summary.note_vault_locked(session.id(), agent_id, &error);
                    log_restart_recovery_failure(session.id(), agent_id, prompt.id(), &error);
                }
            },
            None => {
                #[cfg(unix)]
                let handed_over = crate::hot_reload::provider_handed_over(session.id(), agent_id);
                #[cfg(not(unix))]
                let handed_over = false;
                if handed_over {
                    match self
                        .redispatch_local_prompt(session.id(), agent_id, &prompt)
                        .await
                    {
                        Ok(()) => summary.uncertain_original_redispatched += 1,
                        Err(error) => {
                            summary.failed_reconciliations += 1;
                            summary.failed_local_prompts.push((
                                session.id().to_string(),
                                agent_id.to_string(),
                                prompt.id().to_string(),
                            ));
                            summary.note_vault_locked(session.id(), agent_id, &error);
                            log_restart_recovery_failure(
                                session.id(),
                                agent_id,
                                prompt.id(),
                                &error,
                            );
                        }
                    }
                } else {
                    // An adopted notification has no kernel dispatch to recover. Its
                    // old process cannot finish it after a cold restart.
                    self.end_prompts_interrupted_by_restart(
                        &mut summary,
                        std::iter::once((
                            (
                                session.id().to_string(),
                                agent_id.to_string(),
                                prompt.id().to_string(),
                            ),
                            UNTRACKED_PROVIDER_TURN_REASON,
                        )),
                    )
                    .await;
                }
            }
        }
        summary
    }

    pub async fn finalize_orphaned_workflow_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let session_id_owned = session_id.to_string();
        let agent_id_owned = agent_id.to_string();
        let prompt_id = prompt.id().to_string();
        self.with_app_side_effect(move |app| {
            let cancelled =
                app.prompt_owner_cancel_active_prompt_only(&session_id_owned, &agent_id_owned)?;
            crate::logging::warn_with_fields(
                "durable_state.recovery",
                "finalized workflow prompt whose run was not durable",
                serde_json::json!({
                    "session_id": session_id_owned,
                    "agent_id": agent_id_owned,
                    "prompt_id": prompt_id,
                    "cancelled_prompt_id": cancelled.id(),
                }),
            );
            Ok(())
        })
        .await?;

        let released_claim = match (prompt.workflow_run_id(), prompt.workflow_node_run_id()) {
            (Some(workflow_run_id), Some(workflow_node_run_id)) => {
                self.owned.release_workflow_node_workspace_claim(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                )
            }
            _ => false,
        };
        if released_claim {
            self.spawn_workflow_prompt_dispatches(self.owned.workflow_retry_blocked_claims());
        }

        // The workflow run already exists; only its provider prompt was orphaned.
        // Recover the next provider prompt directly instead of asking the workflow
        // queue to create another run.  The latter leaves a Ready node stranded
        // because the invocation was already claimed before the restart.
        self.recover_queue_head_after_restart(session_id, agent_id)
    }

    /// Starts the prompt now at the head of an agent's queue once nothing is active for it.
    pub fn recover_queue_head_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let queued_prompt_id = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .state_parts(&session, agent_id)
                    .1
                    .front()
                    .map(|prompt| prompt.id().to_string())
            });
        if let Some(queued_prompt_id) = queued_prompt_id {
            if let Some(dispatches) = self.recover_queued_local_prompt_after_restart(
                session_id,
                agent_id,
                &queued_prompt_id,
                false,
            )? {
                self.spawn_workflow_prompt_dispatches(dispatches);
            }
        }
        Ok(())
    }

    #[allow(clippy::result_large_err)]
    pub fn recover_queued_local_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
        require_workflow_run: bool,
    ) -> Result<Option<WorkflowPromptDispatches>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some()
        {
            return Ok(None);
        }
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, agent_id)
            .1
            .front()
            .cloned()
        else {
            return Ok(None);
        };
        if prompt.id() != expected_prompt_id {
            return Ok(None);
        }
        if require_workflow_run && !recoverable_queued_workflow_prompt(&session, &prompt) {
            return Ok(None);
        }
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.remote_execution().is_some() {
            return Ok(None);
        }
        // The held turn's settlement starts the queue; this path starts a provider before it
        // claims the promotion.
        if self
            .owned
            .local_queue_waits_for_ended_turn(session_id, agent_id)
        {
            return Ok(None);
        }
        if self
            .owned
            .hold_queued_provider_turn(&session, agent_id, &prompt)?
        {
            return Ok(None);
        }

        let fresh_context = self
            .owned
            .workflow_prompt_requires_fresh_provider_context(session_id, agent_id, &prompt)?;
        let (provider_run_id, retired_provider_run_id) = self.owned.workflow_ensure_provider_run(
            session_id,
            agent_id,
            fresh_context,
            prompt.workflow_node_run_id(),
        )?;
        let provider_run = self
            .owned
            .ensure_provider_run_in_session(session_id, &provider_run_id)?;
        let mut dispatches = WorkflowPromptDispatches::default();
        if let Some(retired_provider_run_id) = retired_provider_run_id {
            dispatches
                .retire_provider_before_launch(provider_run_id.clone(), retired_provider_run_id);
        }
        match provider_run.state() {
            crate::provider::ProviderRunState::Starting => {
                dispatches.starting_provider_runs.push(provider_run_id);
            }
            crate::provider::ProviderRunState::Running => {
                if let Some(dispatch) = self.owned.advance_next_queued_prompt_dispatch(
                    session_id,
                    agent_id,
                    &provider_run_id,
                )? {
                    dispatches.local.push(dispatch);
                } else {
                    return Ok(None);
                }
            }
            crate::provider::ProviderRunState::Parked
            | crate::provider::ProviderRunState::Ended => {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id,
                    state: provider_run.state(),
                    operation: "recover queued prompt after restart",
                });
            }
        }
        Ok(Some(dispatches))
    }

    async fn finish_saved_stop(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let task = self.cancel_stopped_turn_task_after_restart(room, agent, prompt)?;
        self.finalize_cancelled_local_prompt_after_restart(
            room,
            agent,
            prompt,
            PromptEnding::Cancelled,
        )
        .await?;
        if let Some(task) = task {
            self.spawn_workflow_prompt_dispatches(WorkflowPromptDispatches {
                stopped_task_settlements: vec![(task, prompt.clone())],
                ..Default::default()
            });
        }
        Ok(())
    }

    /// A Stop the restart caught before the provider acknowledged it ends the turn's task as that
    /// Stop does, by its owner or by an agent, before the turn itself ends: left Working, the task
    /// would be ended minutes later by the supervision sweep as interrupted, and the owner's Stop
    /// lost (row 862). The kernel's own failed-delivery mark is no Stop; that turn ends with its
    /// failure.
    pub fn cancel_stopped_turn_task_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        if prompt.cancelling_for_delivery_failure() {
            return Ok(None);
        }
        let store = &self.owned.durable_state_store;
        let Some(task) = store
            .agent_turn_task(session_id, agent_id, prompt.id())?
            .filter(|task| !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled))
        else {
            return Ok(None);
        };
        let owner = self.owned.session_store.get_session(session_id)?;
        let Outcome::Task(task) =
            store.agent_lifecycle(task.recorded_cancel_initiator().cancel_task(
                task.task_id.clone(),
                owner.owner_user_id().into(),
                task.revision,
            ))?
        else {
            unreachable!()
        };
        Ok(Some((task, false)))
    }

    pub async fn finalize_cancelled_local_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        ending: PromptEnding,
    ) -> Result<CancelledLocalPromptRestartOutcome, DaemonError> {
        let failed_delivery = prompt
            .durable_delivery_provider_run_id()
            .zip(prompt.durable_delivery_provider_session_id())
            .filter(|_| prompt.durable_delivery_failure_pending())
            .map(|(run_id, session_id)| (run_id.to_string(), session_id.to_string()));
        if let Some((failed_provider_run_id, failed_provider_session_id)) = failed_delivery.as_ref()
        {
            let agent = self.owned.agent_store.get_agent(agent_id)?;
            let adapter_key = crate::provider::adapter_key_for_provider(agent.provider());
            match self.owned.clear_provider_resume_state_for_identity(
                session_id,
                agent_id,
                adapter_key,
                failed_provider_session_id,
                failed_provider_run_id,
                "unresponsive_provider_resume_state_cleared_after_restart",
            )? {
                crate::agent::ProviderResumeClearOutcome::Required => {
                    return Err(
                        crate::provider::NativeCheckpointFailure::ResumeFailed.into_daemon_error()
                    );
                }
                crate::agent::ProviderResumeClearOutcome::Cleared
                | crate::agent::ProviderResumeClearOutcome::AlreadyAbsent => {}
                crate::agent::ProviderResumeClearOutcome::Superseded {
                    current_provider_session_id,
                } => {
                    let restored = self
                        .owned
                        .restore_active_prompt_after_resume_superseded(
                            session_id,
                            agent_id,
                            prompt.id(),
                            failed_provider_run_id,
                            failed_provider_session_id,
                            &current_provider_session_id,
                        )?
                        .ok_or_else(|| DaemonError::LocalTransport {
                            operation: "recover failed prompt delivery",
                            message: format!(
                                "prompt `{}` changed before superseding provider resume `{current_provider_session_id}` could be reconciled",
                                prompt.id()
                            ),
                        })?;
                    let outcome = self
                        .reconcile_uncertain_local_prompt(
                            session_id,
                            &agent,
                            &restored,
                            crate::session::DurablePromptDeliveryPhase::Dispatching,
                        )
                        .await?;
                    return Ok(CancelledLocalPromptRestartOutcome::Recovered(outcome));
                }
            }
            self.retire_owned_provider_run_after_terminal_failure(
                session_id,
                failed_provider_run_id,
            )
            .await;
        }
        // A new program has no run for the turn: it ends on the run it was delivered to, which
        // is the run a leased turn's home reads its end from.
        let provider_run_id = if failed_delivery.is_some() {
            None
        } else {
            self.owned
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
                .or_else(|| {
                    prompt
                        .durable_delivery_provider_run_id()
                        .map(str::to_string)
                })
        };
        let queue_head_deferred = self
            .release_cancelled_local_prompt_after_restart(
                session_id,
                agent_id,
                prompt,
                provider_run_id.as_deref(),
                ending,
            )
            .await?;
        if (failed_delivery.is_some() || queue_head_deferred)
            && self
                .owned
                .prompt_state_owner
                .peek_next_queued_prompt(
                    &self.owned.session_store.get_session(session_id)?,
                    agent_id,
                )
                .is_some()
        {
            Box::pin(self.advance_project_queued_prompt_after_settlement(session_id, agent_id))
                .await;
        }
        Ok(CancelledLocalPromptRestartOutcome::Finalized)
    }

    /// Removes the cancelling prompt from its agent and starts what was queued behind it. The
    /// workflow node, if any, is the caller's to settle. Returns whether a queued head is
    /// still waiting for the caller to promote it.
    pub async fn release_cancelled_local_prompt_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        ending: PromptEnding,
    ) -> Result<bool, DaemonError> {
        let cancellation = self.owned.finalize_local_prompt_ending(
            session_id,
            agent_id,
            prompt.id(),
            provider_run_id,
            ending,
        )?;
        if cancellation.released_claim {
            self.spawn_workflow_prompt_dispatches(self.owned.workflow_retry_blocked_claims());
        }
        if let Some(dispatch) = cancellation.dispatch {
            if let Err(error) = self
                .enqueue_prompt_dispatch_after_liveness(&dispatch, &self.owned)
                .await
            {
                let _ = self.fail_prompt_dispatch(dispatch, error).await;
            }
        }
        Ok(cancellation.queue_head_deferred)
    }

    pub async fn recover_local_prompt_provider(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<String, DaemonError> {
        let Some(workflow_run_id) = prompt.workflow_run_id() else {
            if let Some(provider_run_id) = self
                .reusable_leased_turn_provider(session_id, agent_id, prompt)
                .await?
            {
                return Ok(provider_run_id);
            }
            if let Some(provider_run_id) = self
                .relaunch_leased_turn_provider(session_id, agent_id)
                .await?
            {
                return Ok(provider_run_id);
            }
            return self
                .launch_provider_without_app(
                    |app| {
                        let run = app.with_delivered_turn_substitute(agent_id, prompt, |app| {
                            app.start_prompt_provider_run_for_agent(session_id, agent_id)
                        })?;
                        Ok((run, ()))
                    },
                    |_, provider_run_id, ()| Ok(provider_run_id),
                )
                .await;
        };
        let node_run_id =
            prompt
                .workflow_node_run_id()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "recover workflow provider",
                    message: "workflow prompt has no node binding".into(),
                })?;
        self.launch_provider_without_app(
            |app| {
                let run = app.with_delivered_turn_substitute(agent_id, prompt, |app| {
                    crate::app::workflow_runtime::start_workflow_provider_run_for_node_from_runtime(
                        app,
                        session_id,
                        agent_id,
                        workflow_run_id,
                        node_run_id,
                    )
                })?;
                Ok((run, ()))
            },
            |_, provider_run_id, ()| Ok(provider_run_id),
        )
        .await
    }

    /// Every agent's recovery and dispatch shares the app: a new process's provider handshake
    /// (a Codex app-server can take long to answer) runs without it, so one agent's slow launch
    /// holds back only its own turn. `bind` follows under the app once the run takes turns, with
    /// what `start` noted for it.
    pub async fn launch_provider_without_app<S>(
        &self,
        mut start: impl FnMut(&mut DaemonApp) -> Result<(crate::app::PromptProviderRun, S), DaemonError>,
        mut bind: impl FnMut(&mut DaemonApp, String, S) -> Result<String, DaemonError>,
    ) -> Result<String, DaemonError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let (started, noted) = loop {
            match self
                .with_app_side_effect(|app| match start(app)? {
                    (crate::app::PromptProviderRun::Ready(provider_run_id), noted) => {
                        bind(app, provider_run_id, noted).map(std::ops::ControlFlow::Break)
                    }
                    started => Ok(std::ops::ControlFlow::Continue(started)),
                })
                .await
            {
                Ok(std::ops::ControlFlow::Break(provider_run_id)) => return Ok(provider_run_id),
                Ok(std::ops::ControlFlow::Continue(started)) => break started,
                Err(error)
                    if crate::pty::cleanup_retained_for_retry(&error)
                        && std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(error) => return Err(error),
            }
        };
        let _starting_guard = started.starting_target().map(|(session_id, agent_id)| {
            self.owned
                .session_projection
                .begin_starting_prompt_run(session_id, agent_id)
        });
        let _initialization_permit = self
            .provider_runtime_lanes
            .acquire(started.provider_run_id())
            .await;
        let run_id = started.provider_run_id().to_string();
        let start_cancel = self.owned.provider_store.start_cancellation(&run_id);
        let binding = tokio::task::spawn_blocking(
            started.handshake(self.owned.provider_store.spawn_gate(), start_cancel),
        )
        .await
        .unwrap_or_else(|error| {
            Err(DaemonError::LocalTransport {
                operation: "initialize recovered provider runtime",
                message: error.to_string(),
            })
        });
        let result = self
            .with_app_side_effect(|app| {
                let provider_run_id = app.finish_prompt_provider_run(started, binding)?;
                bind(app, provider_run_id, noted)
            })
            .await;
        self.owned.provider_store.clear_start_cancellation(&run_id);
        result
    }

    /// Reuses an already-live leased provider run for an active continuation when it is not
    /// eligible to be replaced mid-turn (either fresh on the current settings, or marked stale
    /// only by an `AtTurnEnd` change such as an unheld Claude credential or cross-provider swap).
    pub async fn reusable_leased_turn_provider(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<Option<String>, DaemonError> {
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        else {
            return Ok(None);
        };
        if !self
            .owned
            .provider_run_projection
            .is_leased_provider_run(run.id())
            || !run.client_interface().is_chariox()
            || !matches!(
                run.state(),
                crate::provider::ProviderRunState::Starting
                    | crate::provider::ProviderRunState::Running
            )
        {
            return Ok(None);
        }
        if run.settings_stale() {
            let active_continuation = prompt.status() == crate::session::PromptStatus::Running
                && prompt.durable_recovery_operation_id().is_some();
            if !active_continuation {
                return Ok(None);
            }
            let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
                return Ok(None);
            };
            if self
                .owned
                .run_eligible_for_mid_turn_settings_swap(&run, &agent)
            {
                return Ok(None);
            }
        }
        if run.state() == crate::provider::ProviderRunState::Starting {
            self.wait_until_provider_run_is_running(run.id()).await?;
        }
        Ok(Some(run.id().to_string()))
    }

    /// A leased agent's turn goes on in a new process launched from the worker's own tracked
    /// copy of the account (row 577), with no help from the home. `None` for an agent that is
    /// not a leased agent's backing agent.
    pub async fn relaunch_leased_turn_provider(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let backing_session_id = session_id.to_string();
        let backing_agent_id = agent_id.to_string();
        let Some(request) = self
            .with_app_side_effect(move |app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .prepare_leased_turn_relaunch(&backing_session_id, &backing_agent_id)
            })
            .await?
        else {
            return Ok(None);
        };
        let run = self
            .launch_provider_for_remote_lease_detached(request)
            .await?;
        self.wait_until_provider_run_is_running(run.id()).await?;
        Ok(Some(run.id().to_string()))
    }

    /// The continuation prompt goes to a process that is up, not to one that is still starting.
    pub async fn wait_until_provider_run_is_running(
        &self,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let deadline = tokio::time::Instant::now()
            + super::provider_mcp_continuation_runtime::PROVIDER_RELAUNCH_WAIT;
        loop {
            match self.owned.provider_store.get_run(provider_run_id) {
                Ok(run) if run.state() == crate::provider::ProviderRunState::Running => {
                    return Ok(());
                }
                Ok(run) if run.state() != crate::provider::ProviderRunState::Ended => {}
                _ => {
                    return Err(DaemonError::LocalTransport {
                        operation: "relaunch leased provider",
                        message: format!(
                            "provider run `{provider_run_id}` ended before it was ready; change the settings and send the request again"
                        ),
                    });
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(DaemonError::LocalTransport {
                    operation: "relaunch leased provider",
                    message: format!("timed out waiting for provider run `{provider_run_id}`"),
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Continues an active `Accepted` turn whose durable recovery operation already began (such
    /// as a mid-turn settings swap held across a committed hot reload): the turn already ran
    /// steps on its previous provider process, so restart recovery sends a continuation prompt
    /// rather than replaying the raw user message.
    pub async fn continue_accepted_recovery_local_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let workflow_rendered_prompt = workflow_turn_rendered_prompt(session, prompt);
        let workflow_dispatch_prompt = workflow_rendered_prompt.as_ref().and_then(|rendered| {
            Some(
                crate::scheduler::prompt_injection::refresh_recovered_workflow_prompt(
                    session,
                    prompt.workflow_run_id()?,
                    prompt.workflow_node_run_id()?,
                    rendered,
                ),
            )
        });
        let recovery_material = restart_recovery_prompt_material(
            prompt,
            workflow_rendered_prompt.as_deref(),
            workflow_dispatch_prompt.as_deref(),
        );
        let keeps_native_session = self.owned.resumes_latest_native_session(agent);
        let request_text = (!keeps_native_session).then(|| prompt.prompt().to_string());
        self.dispatch_prompt_continuation(
            session.id(),
            agent.id(),
            prompt,
            recovery_material.hidden_system_context,
            recovery_material.attachments,
            |operation_id| {
                accepted_recovery_continuation_prompt(operation_id, request_text.as_deref())
            },
        )
        .await
        .map_err(|failure| failure.error)
    }

    pub async fn redispatch_local_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        // A leased turn held for worker capacity waits in its place, with the steers it took,
        // instead of starting now: a turn the previous program handed over gets its provider run
        // once, and a later pass leaves it waiting.
        let (session, agent, prompt_id) = (
            session_id.to_string(),
            agent_id.to_string(),
            prompt.id().to_string(),
        );
        let held = self
            .with_app_side_effect(move |app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .held_turn_recovery(&session, &agent, &prompt_id)
            })
            .await;
        match held {
            Some(crate::app::HeldTurnRecovery::Waiting) => return Ok(()),
            Some(crate::app::HeldTurnRecovery::AwaitsItsRun) => {
                let run = self
                    .recover_local_prompt_provider(session_id, agent_id, prompt)
                    .await?;
                let (session, agent, prompt_id) = (
                    session_id.to_string(),
                    agent_id.to_string(),
                    prompt.id().to_string(),
                );
                self.with_app_side_effect(move |app| {
                    crate::app::RemoteLeaseRuntime::new(app)
                        .resume_held_turn_after_restart(&session, &agent, &prompt_id, &run)
                })
                .await;
                return Ok(());
            }
            None => {}
        }
        let provider_run_id = self
            .recover_local_prompt_provider(session_id, agent_id, prompt)
            .await?;
        let dispatch = restart_recovery_dispatch(session_id, agent_id, provider_run_id, prompt);
        let accepted = self
            .enqueue_prompt_dispatch_with_acceptance(&dispatch)
            .await?;
        if accepted {
            self.record_agent_event_dispatch_result(&dispatch, &Ok(true))?;
        }
        Ok(())
    }

    pub async fn reconcile_uncertain_local_prompt(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        prompt: &crate::session::PromptQueueItem,
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
    ) -> Result<UncertainLocalRecoveryOutcome, DaemonError> {
        let mut prompt = prompt.clone();
        // A turn delivered on a substitute goes on in that substitute's own
        // provider session; the agent's saved sessions belong to its configured
        // profile and never hold that turn.
        let substitute = prompt.durable_delivery_substitutes().last().cloned();
        let adapter_key = crate::provider::adapter_key_for_provider(
            substitute
                .as_ref()
                .map_or(agent.provider(), |substitute| substitute.provider.as_str()),
        );
        // A hot reload handed the running turn over: the same prompt continues it.
        #[cfg(unix)]
        let handed_over = crate::hot_reload::provider_handed_over(session_id, agent.id());
        #[cfg(not(unix))]
        let handed_over = false;
        if adapter_key == "dev-stub" || handed_over {
            self.redispatch_local_prompt(session_id, agent.id(), &prompt)
                .await?;
            return Ok(UncertainLocalRecoveryOutcome::OriginalRedispatched);
        }
        if !crate::provider::ExternalProviderObservationPolicy::for_provider(adapter_key)
            .is_configured()
        {
            return Ok(UncertainLocalRecoveryOutcome::Preserved);
        }
        let existing_recovery_operation =
            prompt.durable_recovery_operation_id().map(str::to_string);
        let session = self.owned.session_store.get_session(session_id).ok();
        let workflow_rendered_prompt = session
            .as_ref()
            .and_then(|session| workflow_turn_rendered_prompt(session, &prompt));
        let workflow_dispatch_prompt = workflow_rendered_prompt.as_ref().and_then(|rendered| {
            Some(
                crate::scheduler::prompt_injection::refresh_recovered_workflow_prompt(
                    session.as_ref()?,
                    prompt.workflow_run_id()?,
                    prompt.workflow_node_run_id()?,
                    rendered,
                ),
            )
        });
        let recovery_material = restart_recovery_prompt_material(
            &prompt,
            workflow_rendered_prompt.as_deref(),
            workflow_dispatch_prompt.as_deref(),
        );
        let prompt_text = recovery_material.transcript_match_text.clone();
        let worktree_path = agent.worktree_id().map(str::to_string).or_else(|| {
            session
                .as_ref()
                .map(|session| session.worktree_id().to_string())
        });
        let mut matched = None;
        for scan_attempt in 0..5 {
            let adapter_key_owned = adapter_key.to_string();
            let prompt_text = prompt_text.clone();
            let worktree_path = worktree_path.clone();
            let recovery_operation_for_scan = existing_recovery_operation.clone();
            matched = tokio::task::spawn_blocking(move || {
                crate::app::find_external_provider_prompt_recovery_match(
                    &adapter_key_owned,
                    &prompt_text,
                    worktree_path.as_deref(),
                    recovery_operation_for_scan.as_deref(),
                )
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "scan provider transcript for restart recovery",
                message: error.to_string(),
            })?;
            if matched.is_some() || scan_attempt == 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        let prompt_provider_session_id = prompt
            .durable_delivery_provider_session_id()
            .map(str::to_string);
        let agent_provider_session_id = agent
            .provider_resume_state()
            .provider_session_id(adapter_key)
            .filter(|_| substitute.is_none())
            .map(str::to_string);
        let provider_session_id = preferred_restart_recovery_provider_session_id(
            matched
                .as_ref()
                .map(|matched| matched.provider_session_id.as_str()),
            prompt_provider_session_id.as_deref(),
            agent_provider_session_id.as_deref(),
            prompt.workflow_run_id().is_some(),
        );
        let Some(provider_session_id) = provider_session_id else {
            // Dispatching means the provider call may already have succeeded.
            // Without a durable provider identity or transcript observation,
            // replaying the original prompt could repeat external side effects.
            // Accepted without a recovery operation is the only phase known to be safe for raw redispatch.
            return Ok(UncertainLocalRecoveryOutcome::TranscriptPending);
        };
        let request_text = request_to_repeat(
            &prompt,
            &provider_session_id,
            matched.as_ref().map(|matched| {
                (
                    matched.provider_session_id.as_str(),
                    matched.recovery_operation_observed,
                )
            }),
        );
        let moved_from_run = if prompt.durable_delivery_provider_session_id()
            == Some(provider_session_id.as_str())
        {
            None
        } else if let Some(provider_run_id) = prompt.durable_delivery_provider_run_id() {
            Some(provider_run_id.to_string())
        } else {
            // The newer provider session may be authoritative, but without the
            // durable run identity we cannot safely rewrite the prompt's delivery
            // record. Keep the recovery pending until transcript observation or
            // durable state supplies enough identity to reconcile it.
            return Ok(UncertainLocalRecoveryOutcome::TranscriptPending);
        };
        if let Some(operation_id) = existing_recovery_operation.as_deref() {
            let operation_observed = matched
                .as_ref()
                .is_some_and(|matched| matched.recovery_operation_observed);
            if operation_observed {
                self.owned.mark_active_prompt_recovery_phase(
                    session_id,
                    agent.id(),
                    prompt.id(),
                    operation_id,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                )?;
            } else if self.dispatched_by_this_kernel_life(operation_id) {
                // The turn goes on in the resumed session; its record names that session too.
                if let Some(provider_run_id) = moved_from_run {
                    self.owned.mark_active_prompt_delivery(
                        session_id,
                        agent.id(),
                        prompt.id(),
                        delivery_phase,
                        Some(provider_run_id),
                        Some(provider_session_id),
                    )?;
                }
                return Ok(UncertainLocalRecoveryOutcome::ContinuationInFlight);
            }
        }
        let command_interrupted = self.owned.end_foreground_provider_tools_left_by_restart(
            session_id,
            agent.id(),
            &prompt,
        )?;
        if substitute.is_none() {
            self.persist_recovered_provider_session(agent, adapter_key, &provider_session_id)?;
        }
        if !command_interrupted
            && delivery_phase == crate::session::DurablePromptDeliveryPhase::Delivered
        {
            let account_profile = substitute
                .as_ref()
                .map_or(agent.account_profile(), |substitute| {
                    substitute.account_profile.as_deref()
                });
            let turns =
                crate::runtime::external_provider_session_control::read_provider_session_turns(
                    self,
                    agent.owner_user_id(),
                    adapter_key,
                    account_profile,
                    &provider_session_id,
                )
                .await?;
            if let Some(run) = self.owned.run_that_finished_prompt(
                session_id,
                agent.id(),
                &prompt,
                adapter_key,
                &turns,
            )? {
                // Only its end was lost. Asked to continue, the agent would do the work again.
                self.complete_local_prompt_of_run(
                    session_id,
                    agent.id(),
                    Some(&run),
                    Some(prompt.id()),
                )
                .await?;
                self.recover_queue_head_after_restart(session_id, agent.id())?;
                return Ok(UncertainLocalRecoveryOutcome::AlreadyFinished);
            }
        }
        if let Some(provider_run_id) = moved_from_run {
            prompt = self.owned.mark_active_prompt_delivery(
                session_id,
                agent.id(),
                prompt.id(),
                delivery_phase,
                Some(provider_run_id),
                Some(provider_session_id.clone()),
            )?;
        }
        self.dispatch_prompt_continuation(
            session_id,
            agent.id(),
            &prompt,
            recovery_material.hidden_system_context,
            recovery_material.attachments,
            |operation_id| {
                delivered_recovery_continuation_prompt(
                    operation_id,
                    command_interrupted,
                    request_text.as_deref(),
                )
            },
        )
        .await
        .map_err(|failure| failure.error)?;
        Ok(UncertainLocalRecoveryOutcome::ContinuationDispatched)
    }

    /// Starts one durable recovery operation for the active `prompt` and sends the text
    /// `continuation` builds from its id to a provider run of the agent's current profile, as the
    /// same turn: a restart and a settings change both continue a turn this way.
    pub async fn dispatch_prompt_continuation(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        hidden_system_context: String,
        attachments: Vec<crate::session::PromptAttachment>,
        continuation: impl FnOnce(&str) -> String,
    ) -> Result<(), Box<ContinuationFailure>> {
        let recovery_prompt =
            self.owned
                .begin_active_prompt_recovery(session_id, agent_id, prompt.id())?;
        let operation_id = recovery_prompt
            .durable_recovery_operation_id()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "begin provider restart continuation",
                message: "recovery operation did not receive an id".to_string(),
            })?
            .to_string();
        self.owned.mark_active_prompt_recovery_phase(
            session_id,
            agent_id,
            prompt.id(),
            &operation_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        )?;
        let provider_run_id = match self
            .recover_local_prompt_provider(session_id, agent_id, &recovery_prompt)
            .await
        {
            Ok(provider_run_id) => provider_run_id,
            Err(error) => {
                let _ = self.owned.mark_active_prompt_recovery_phase(
                    session_id,
                    agent_id,
                    prompt.id(),
                    &operation_id,
                    crate::session::DurablePromptDeliveryPhase::Accepted,
                );
                return Err(error.into());
            }
        };
        let started_run_id = provider_run_id.clone();
        let failed = |error| {
            Box::new(ContinuationFailure {
                error,
                started_run_id: Some(started_run_id.clone()),
            })
        };
        let structured = self
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .is_ok_and(|run| {
                self.owned
                    .provider_store
                    .run_uses_structured_prompt_io(&run)
            });
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id,
            agent_id: agent_id.to_string(),
            prompt_id: prompt.id().to_string(),
            target_active_prompt_id: None,
            source_attachment_id: format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}"),
            prompt: {
                let text = continuation(&operation_id);
                #[cfg(any(test, feature = "test-support"))]
                SENT_CONTINUATIONS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((prompt.id().to_string(), text.clone()));
                text
            },
            hidden_system_context,
            attachments,
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering: false,
        };
        if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
            let _ = self.owned.mark_active_prompt_recovery_phase(
                session_id,
                agent_id,
                prompt.id(),
                &operation_id,
                crate::session::DurablePromptDeliveryPhase::Accepted,
            );
            return Err(failed(error));
        }
        self.restart_recovery_dispatched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(operation_id.clone());
        if !structured {
            self.owned
                .mark_active_prompt_recovery_phase(
                    session_id,
                    agent_id,
                    prompt.id(),
                    &operation_id,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                )
                .map_err(failed)?;
        }
        Ok(())
    }

    /// An operation the transcript does not show is in flight only if this kernel life started
    /// it. One from an earlier life lost its provider with that kernel while the turn stayed
    /// active, so recovery starts a new operation instead of waiting for one that cannot appear.
    pub fn dispatched_by_this_kernel_life(&self, operation_id: &str) -> bool {
        self.restart_recovery_dispatched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(operation_id)
    }

    pub fn persist_recovered_provider_session(
        &self,
        agent: &crate::agent::AgentInstance,
        adapter_key: &str,
        provider_session_id: &str,
    ) -> Result<(), DaemonError> {
        if agent
            .provider_resume_state()
            .provider_session_id(adapter_key)
            == Some(provider_session_id)
        {
            return Ok(());
        }
        self.owned
            .agent_store
            .set_agent_provider_session_id_durably(
                &self.owned.durable_state_store,
                agent.id(),
                adapter_key,
                provider_session_id,
                (agent.provider(), agent.provider_account_profile()),
                Some("provider_restart_transcript_reconciled"),
            )?;
        Ok(())
    }
}

/// A continuation that did not go through. `started_run_id` is the run it had started for the
/// turn: that run owns the turn from then on, so whoever fails the turn settles against it. It is
/// boxed in a `Result` because a `DaemonError` is large.
#[derive(Debug)]
pub struct ContinuationFailure {
    pub error: DaemonError,
    pub started_run_id: Option<String>,
}

impl From<DaemonError> for Box<ContinuationFailure> {
    fn from(error: DaemonError) -> Self {
        Box::new(ContinuationFailure {
            error,
            started_run_id: None,
        })
    }
}

impl KernelRuntimeOwnedState {
    /// The provider run that finished `prompt`'s turn: the provider's own record (`turns`, oldest
    /// first) ends with an answer given since the prompt began, the history holds that answer in
    /// full, and nothing the run started still works in the background.
    pub fn run_that_finished_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider: &str,
        turns: &[crate::provider::ObservedExternalProviderTurn],
    ) -> Result<Option<String>, DaemonError> {
        let Some(run) = prompt.durable_delivery_provider_run_id() else {
            return Ok(None);
        };
        let entries = self
            .operational_history_store
            .load_session_history_entries(session_id, Some(agent_id))?;
        let own_key = format!("prompt:{}", prompt.id());
        let Some(began_at_ms) = entries
            .iter()
            .find(|entry| {
                entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                    && entry.merge_key.as_deref() == Some(own_key.as_str())
            })
            .map(|entry| entry.timestamp_ms)
        else {
            return Ok(None);
        };
        let Some(answer) =
            crate::provider::ExternalProviderObservationPolicy::for_provider(provider)
                .final_answer_since(turns, began_at_ms)
        else {
            return Ok(None);
        };
        let without_spaces = |text: &str| text.split_whitespace().collect::<String>();
        let shown = without_spaces(
            &super::agent_task_projection::task_public_outputs(&entries, prompt.id(), Some(run))
                .concat(),
        );
        let answer = without_spaces(answer);
        if answer.is_empty()
            || !shown.ends_with(&answer)
            || self.run_has_running_background_calls(session_id, run)?
        {
            return Ok(None);
        }
        Ok(Some(run.to_string()))
    }
}

pub fn preferred_restart_recovery_provider_session_id(
    observed_session_id: Option<&str>,
    dispatch_session_id: Option<&str>,
    durable_agent_session_id: Option<&str>,
    workflow_prompt: bool,
) -> Option<String> {
    if workflow_prompt {
        observed_session_id.or(dispatch_session_id)
    } else {
        durable_agent_session_id
            .or(dispatch_session_id)
            .or(observed_session_id)
    }
    .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartRecoveryPromptMaterial {
    pub transcript_match_text: String,
    pub hidden_system_context: String,
    pub attachments: Vec<crate::session::PromptAttachment>,
}

pub fn restart_recovery_prompt_material(
    prompt: &crate::session::PromptQueueItem,
    workflow_rendered_prompt: Option<&str>,
    workflow_dispatch_prompt: Option<&str>,
) -> RestartRecoveryPromptMaterial {
    let transcript_match_text = workflow_rendered_prompt
        .unwrap_or_else(|| prompt.prompt())
        .to_string();
    let hidden_system_context = match workflow_rendered_prompt {
        Some(rendered_prompt) => join_restart_recovery_context(
            prompt.hidden_system_context(),
            &workflow_turn_recovery_context(workflow_dispatch_prompt.unwrap_or(rendered_prompt)),
        ),
        None => prompt.hidden_system_context().to_string(),
    };
    RestartRecoveryPromptMaterial {
        transcript_match_text,
        hidden_system_context,
        attachments: prompt.attachments().to_vec(),
    }
}

/// What a turn resumed after a restart carries of the workflow node turn it belongs to.
pub fn workflow_turn_recovery_context(dispatch_prompt: &str) -> String {
    format!(
        "Authoritative durable workflow turn interrupted by a kernel restart:\n\n{dispatch_prompt}"
    )
}

pub fn workflow_turn_rendered_prompt(
    session: &crate::session::RuntimeSession,
    prompt: &crate::session::PromptQueueItem,
) -> Option<String> {
    workflow_node_turn_rendered_prompt(
        session,
        prompt.workflow_run_id()?,
        prompt.workflow_node_run_id()?,
    )
}

/// The turn a workflow node was launched with, as its run recorded it.
pub fn workflow_node_turn_rendered_prompt(
    session: &crate::session::RuntimeSession,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
) -> Option<String> {
    session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == workflow_run_id)?
        .node_runs()
        .iter()
        .find(|node_run| node_run.id() == workflow_node_run_id)?
        .turn_envelope()?
        .rendered_prompt()
        .map(str::to_string)
}

pub fn join_restart_recovery_context(existing: &str, recovery: &str) -> String {
    match existing.trim() {
        "" => recovery.to_string(),
        existing => format!("{existing}\n\n{recovery}"),
    }
}

pub fn recoverable_queued_workflow_prompt(
    session: &crate::session::RuntimeSession,
    prompt: &crate::session::PromptQueueItem,
) -> bool {
    if !std::path::Path::new(session.worktree_id()).exists() {
        return false;
    }
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return false;
    };
    session
        .workflow_runs()
        .iter()
        .find(|run| run.id() == workflow_run_id)
        .is_some_and(|run| {
            run.publication_invocation().is_none_or(|invocation| {
                session.workflow_publications().iter().any(|publication| {
                    publication.id() == invocation.publication_id && publication.enabled()
                })
            }) && matches!(
                run.status(),
                crate::session::WorkflowRunStatus::Created
                    | crate::session::WorkflowRunStatus::Running
                    | crate::session::WorkflowRunStatus::Waiting
            ) && run
                .node_runs()
                .iter()
                .find(|node_run| node_run.id() == workflow_node_run_id)
                .is_some_and(|node_run| {
                    !matches!(
                        node_run.status(),
                        crate::session::WorkflowNodeRunStatus::Completed
                            | crate::session::WorkflowNodeRunStatus::Failed
                            | crate::session::WorkflowNodeRunStatus::Stopped
                    )
                })
        })
}

/// The continuation texts the tests' turns were sent, by prompt id.
#[cfg(any(test, feature = "test-support"))]
pub static SENT_CONTINUATIONS: std::sync::Mutex<Vec<(String, String)>> =
    std::sync::Mutex::new(Vec::new());

pub fn provider_restart_continuation_prompt(operation_id: &str) -> String {
    format!(
        "[Chariox recovery operation {operation_id}] Continue the active task from the current provider session state. Do not repeat completed tool calls or external side effects. If the task already completed, return its final response from the existing results."
    )
}

/// The request a delivered turn's continuation repeats when the resumed native session may not hold
/// it. That session holds it when the turn was delivered to it, or when its transcript shows it.
/// Repeated is safe, left out is not: the turn can go on in another session than the one it was
/// delivered to (a switch away and back while it ran), the delivery may name no session, and an
/// earlier recovery that already moved the delivery record may have failed before the provider got
/// its text. `transcript` is the session whose transcript shows this turn, and whether it shows the
/// earlier recovery. A workflow turn's session is always its own.
pub fn request_to_repeat(
    prompt: &crate::session::PromptQueueItem,
    resumed_session_id: &str,
    transcript: Option<(&str, bool)>,
) -> Option<String> {
    if prompt.workflow_run_id().is_some() {
        return None;
    }
    let seen = transcript.filter(|(session_id, _)| *session_id == resumed_session_id);
    let held = match prompt.durable_delivery_provider_session_id() {
        Some(delivered) if delivered != resumed_session_id => false,
        Some(_) if prompt.durable_recovery_operation_id().is_none() => true,
        // The record may be the earlier recovery's: its text, with the request, counts once the
        // provider took it.
        Some(_) => {
            prompt.durable_recovery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                || seen.is_some_and(|(_, recovery_observed)| recovery_observed)
        }
        None => seen.is_some(),
    };
    (!held).then(|| prompt.prompt().to_string())
}

pub fn delivered_recovery_continuation_prompt(
    operation_id: &str,
    command_interrupted: bool,
    request: Option<&str>,
) -> String {
    let mut continuation = provider_restart_continuation_prompt(operation_id);
    if command_interrupted {
        continuation.push(' ');
        continuation.push_str(crate::app::FOREGROUND_COMMAND_RESTART_REASON);
        continuation
            .push_str(" Do not rerun it automatically. Report its interruption when you answer.");
    }
    if let Some(request) = request {
        continuation.push_str("\n\nThe request you are working on:\n");
        continuation.push_str(request);
    }
    continuation
}

pub fn accepted_recovery_continuation_prompt(operation_id: &str, request: Option<&str>) -> String {
    match request {
        None => provider_restart_continuation_prompt(operation_id),
        Some(request) => format!(
            "[Chariox recovery operation {operation_id}] Continue the active task from the current state. Do not repeat completed tool calls or external side effects. If the task already completed, return its final response from the existing results.\n\nThe request you are working on:\n{request}"
        ),
    }
}

/// The reason names the Vault only for an agent whose launch the kernel saw it refuse.
pub fn unrecoverable_reason(
    awaiting_vault: &BTreeSet<(String, String)>,
    (session_id, agent_id, _): &DurableRestartRecoveryTarget,
) -> &'static str {
    if awaiting_vault.contains(&(session_id.clone(), agent_id.clone())) {
        UNRECOVERABLE_PROMPT_VAULT_REASON
    } else {
        UNRECOVERABLE_PROMPT_REASON
    }
}

pub fn log_restart_recovery_failure(
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
    error: &DaemonError,
) {
    crate::logging::warn_with_fields(
        "durable_state.recovery",
        "durable prompt restart reconciliation failed",
        serde_json::json!({
            "session_id": session_id,
            "agent_id": agent_id,
            "prompt_id": prompt_id,
            "error": error.to_string(),
        }),
    );
}
