//! Startup reconciliation for durable prompt work left active by a previous kernel process.

use super::prompt_cancellation_owned_state::PromptEnding;
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, Outcome};

/// Prefix stamped onto the `source_attachment_id` of every kernel-internal
/// restart-recovery dispatch. It identifies an envelope that carries provider
/// resume text (not user input) so downstream fanout can suppress it.
pub(crate) const KERNEL_RECOVERY_ATTACHMENT_PREFIX: &str = "kernel-recovery:";

/// Whether an attachment id belongs to a kernel-internal restart-recovery
/// dispatch. Kept as a shared helper so every fanout/persistence boundary
/// checks the same marker.
pub(crate) fn is_internal_recovery_prompt_attachment(attachment_id: &str) -> bool {
    attachment_id.starts_with(KERNEL_RECOVERY_ATTACHMENT_PREFIX)
}

pub(super) fn restart_recovery_dispatch(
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
pub(super) fn recovery_continuation_dispatch_for_history_rebuild(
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
pub(crate) struct DurableRestartRecoverySummary {
    pub(crate) cancelled_local_prompts_finalized: usize,
    pub(crate) accepted_local_redispatched: usize,
    pub(crate) uncertain_original_redispatched: usize,
    pub(crate) provider_continuations_dispatched: usize,
    pub(crate) provider_continuations_in_flight: usize,
    pub(crate) remote_reconciliations_started: usize,
    pub(crate) uncertain_local_prompts_preserved: usize,
    pub(crate) transcript_recovery_pending: usize,
    pub(crate) queued_local_prompts_started: usize,
    pub(crate) orphaned_workflow_prompts_finalized: usize,
    pub(crate) failed_reconciliations: usize,
    pub(crate) unrecoverable_local_prompts_cancelled: usize,
    pub(crate) handed_off_local_prompts_ended: usize,
    /// Turns that had ended before the restart; nothing was asked again.
    pub(crate) finished_local_prompts_ended: usize,
    failed_local_prompts: Vec<DurableRestartRecoveryTarget>,
    unidentified_local_prompts: Vec<DurableRestartRecoveryTarget>,
    /// Turns that waited on a question when the kernel stopped; nothing can answer them now.
    unanswerable_local_prompts: Vec<DurableRestartRecoveryTarget>,
    agents_awaiting_vault: BTreeSet<(String, String)>,
}

impl DurableRestartRecoverySummary {
    /// Counts one target's recovery into the pass's summary.
    fn add(&mut self, target: Self) {
        let Self {
            cancelled_local_prompts_finalized,
            accepted_local_redispatched,
            uncertain_original_redispatched,
            provider_continuations_dispatched,
            provider_continuations_in_flight,
            remote_reconciliations_started,
            uncertain_local_prompts_preserved,
            transcript_recovery_pending,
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

    fn note_vault_locked(&mut self, session_id: &str, agent_id: &str, error: &DaemonError) {
        if crate::secret::is_chariox_vault_locked_error(error) {
            self.agents_awaiting_vault
                .insert((session_id.to_string(), agent_id.to_string()));
        }
    }
}

pub(super) enum UncertainLocalRecoveryOutcome {
    OriginalRedispatched,
    ContinuationDispatched,
    ContinuationInFlight,
    Preserved,
    TranscriptPending,
    /// The provider had finished the turn before the restart and its answer is in the history.
    AlreadyFinished,
}

pub(super) enum CancelledLocalPromptRestartOutcome {
    Finalized,
    Recovered(UncertainLocalRecoveryOutcome),
}

type DurableRestartRecoveryTarget = (String, String, String);
// Wall clock, not attempts: one attempt can take seconds (a launch that waits on a locked Vault).
const RESTART_RECOVERY_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);
const UNRECOVERABLE_PROMPT_REASON: &str = "The prompt could not be restored after the restart";
// Named only when the kernel saw the locked Vault refuse the launch.
const UNRECOVERABLE_PROMPT_VAULT_REASON: &str =
    "The prompt could not be restored after the restart because the Chariox Vault stayed locked";
const UNIDENTIFIED_PROMPT_REASON: &str = "The prompt could not be resumed after the restart: no provider session or transcript identified the interrupted turn";
const UNTRACKED_PROVIDER_TURN_REASON: &str =
    "The kernel restarted during a provider-started turn whose process was not handed over. Send the request again to continue the conversation";
const NO_LIVE_RUN_REASON: &str = "The kernel restarted and no provider run took this turn over, so it was ended. Send the request again to continue";
const UNANSWERABLE_PROMPT_REASON: &str = "The kernel restarted while this turn waited for an answer to a question, and that answer can no longer reach it. Send the request again to continue the conversation";
const RESTART_RECOVERY_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

pub(crate) struct DurableRestartRecoveryTask(tokio::task::JoinHandle<()>);

#[cfg(test)]
impl DurableRestartRecoveryTask {
    pub(super) async fn wait(&mut self) {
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
    fn local_queue_waits_for_ended_turn(&self, session_id: &str, agent_id: &str) -> bool {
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
    fn recovered_prompt_has_no_live_run(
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
    #[cfg(test)]
    pub(super) async fn run_durable_restart_recovery_for_test(
        &self,
    ) -> DurableRestartRecoverySummary {
        let targets = self.durable_restart_recovery_targets();
        self.drive_durable_restart_recovery(
            &targets,
            &BTreeSet::new(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(1),
        )
        .await
    }

    pub(crate) fn spawn_durable_restart_recovery(&self) -> DurableRestartRecoveryTask {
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

    async fn drive_durable_restart_recovery(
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
    pub(super) fn end_agent_covers_left_by_restart(&self) {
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
    pub(super) fn end_background_provider_tools_left_by_restart(&self) {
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

    async fn drive_durable_restart_recovery_passes(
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
            if summary.transcript_recovery_pending == 0 && summary.failed_reconciliations == 0 {
                return summary;
            }
            if started.elapsed() >= window {
                self.cancel_unrecoverable_local_prompts_after_restart(&mut summary)
                    .await;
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
    fn local_prompt_task_handed_off(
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
    pub(super) async fn end_handed_off_local_prompt_after_restart(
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
    async fn unlock_vault_for_failed_recoveries(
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
    async fn cancel_unrecoverable_local_prompts_after_restart(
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
    async fn end_prompts_interrupted_by_restart(
        &self,
        summary: &mut DurableRestartRecoverySummary,
        prompts: impl Iterator<Item = (DurableRestartRecoveryTarget, &'static str)>,
    ) {
        for ((session_id, agent_id, prompt_id), reason) in prompts {
            let cancelled = async {
                let session = self.owned.session_store.get_session(&session_id)?;
                let Some(prompt) = self
                    .owned
                    .prompt_state_owner
                    .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(&prompt_id))
                else {
                    return Ok(None);
                };
                self.owned
                    .mirror_prompt_owner_agent_state(&session_id, &agent_id)?;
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
                    self.owned.record_notice_for_agent(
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
                Err(error) => {
                    log_restart_recovery_failure(&session_id, &agent_id, &prompt_id, &error)
                }
            }
        }
    }

    /// When restart recovery ends an interrupted prompt whose inbox delivery was never confirmed
    /// accepted by its provider, fail `"message"` deliveries (waking local senders) and recover
    /// non-message wakes to `"pending"` so resumed tasks' obligations stay settleable after Resume.
    pub(super) async fn settle_interrupted_inbox_delivery_after_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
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

    #[cfg(test)]
    pub(crate) async fn recover_durable_runtime_after_restart(
        &self,
    ) -> DurableRestartRecoverySummary {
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
    fn drop_cancelled_catalog_continuations(&self) {
        if let Err(error) = self.owned.drop_cancelled_catalog_continuations() {
            crate::logging::error_with_fields(
                "durable_state.recovery",
                "could not drop cancelled queued catalog continuations",
                serde_json::json!({"error": error.to_string()}),
            );
        }
    }

    fn durable_restart_recovery_targets(&self) -> BTreeSet<DurableRestartRecoveryTarget> {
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

    fn durable_restart_queued_recovery_targets(&self) -> BTreeSet<DurableRestartRecoveryTarget> {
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
    fn durable_restart_idle_queue_agents(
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

    fn durable_restart_uncertain_remote_steer_targets(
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

    async fn recover_durable_runtime_after_restart_targets(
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
        // Workspace claims are process-local, while blocked workflow nodes are durable.  After
        // a restart the old claim cannot still be held, so retry those nodes explicitly instead
        // of leaving event-delivery runs parked in `BlockedOnWorkspaceClaim` forever.
        self.spawn_workflow_prompt_dispatches(self.owned.workflow_retry_blocked_claims());
        summary
    }

    /// Recovers one agent's turn that was active when the kernel stopped.
    async fn recover_restart_target(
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

    async fn finalize_orphaned_workflow_prompt_after_restart(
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

        // The workflow run already exists; only its provider prompt was orphaned.
        // Recover the next provider prompt directly instead of asking the workflow
        // queue to create another run.  The latter leaves a Ready node stranded
        // because the invocation was already claimed before the restart.
        self.recover_queue_head_after_restart(session_id, agent_id)
    }

    /// Starts the prompt now at the head of an agent's queue once nothing is active for it.
    pub(super) fn recover_queue_head_after_restart(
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
    fn recover_queued_local_prompt_after_restart(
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

    /// A Stop the restart caught before the provider acknowledged it ends the turn's task as that
    /// Stop does, by its owner or by an agent, before the turn itself ends: left Working, the task
    /// would be ended minutes later by the supervision sweep as interrupted, and the owner's Stop
    /// lost (row 862). The kernel's own failed-delivery mark is no Stop; that turn ends with its
    /// failure.
    fn cancel_stopped_turn_task_after_restart(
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

    pub(super) async fn finalize_cancelled_local_prompt_after_restart(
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
    pub(super) async fn release_cancelled_local_prompt_after_restart(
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

    pub(super) async fn recover_local_prompt_provider(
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
    pub(super) async fn launch_provider_without_app<S>(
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
    async fn reusable_leased_turn_provider(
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
    pub(super) async fn relaunch_leased_turn_provider(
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
    async fn wait_until_provider_run_is_running(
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
    async fn continue_accepted_recovery_local_prompt(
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

    async fn redispatch_local_prompt(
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

    async fn reconcile_uncertain_local_prompt(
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
    pub(super) async fn dispatch_prompt_continuation(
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
                #[cfg(test)]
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
    fn dispatched_by_this_kernel_life(&self, operation_id: &str) -> bool {
        self.restart_recovery_dispatched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(operation_id)
    }

    pub(super) fn persist_recovered_provider_session(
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
pub(super) struct ContinuationFailure {
    pub(super) error: DaemonError,
    pub(super) started_run_id: Option<String>,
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
    fn run_that_finished_prompt(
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

fn preferred_restart_recovery_provider_session_id(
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
struct RestartRecoveryPromptMaterial {
    transcript_match_text: String,
    hidden_system_context: String,
    attachments: Vec<crate::session::PromptAttachment>,
}

fn restart_recovery_prompt_material(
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
pub(super) fn workflow_turn_recovery_context(dispatch_prompt: &str) -> String {
    format!(
        "Authoritative durable workflow turn interrupted by a kernel restart:\n\n{dispatch_prompt}"
    )
}

fn workflow_turn_rendered_prompt(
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
pub(super) fn workflow_node_turn_rendered_prompt(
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

pub(super) fn join_restart_recovery_context(existing: &str, recovery: &str) -> String {
    match existing.trim() {
        "" => recovery.to_string(),
        existing => format!("{existing}\n\n{recovery}"),
    }
}

fn recoverable_queued_workflow_prompt(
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
#[cfg(test)]
static SENT_CONTINUATIONS: std::sync::Mutex<Vec<(String, String)>> =
    std::sync::Mutex::new(Vec::new());

fn provider_restart_continuation_prompt(operation_id: &str) -> String {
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
fn request_to_repeat(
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

fn delivered_recovery_continuation_prompt(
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

fn accepted_recovery_continuation_prompt(operation_id: &str, request: Option<&str>) -> String {
    match request {
        None => provider_restart_continuation_prompt(operation_id),
        Some(request) => format!(
            "[Chariox recovery operation {operation_id}] Continue the active task from the current state. Do not repeat completed tool calls or external side effects. If the task already completed, return its final response from the existing results.\n\nThe request you are working on:\n{request}"
        ),
    }
}

/// The reason names the Vault only for an agent whose launch the kernel saw it refuse.
fn unrecoverable_reason(
    awaiting_vault: &BTreeSet<(String, String)>,
    (session_id, agent_id, _): &DurableRestartRecoveryTarget,
) -> &'static str {
    if awaiting_vault.contains(&(session_id.clone(), agent_id.clone())) {
        UNRECOVERABLE_PROMPT_VAULT_REASON
    } else {
        UNRECOVERABLE_PROMPT_REASON
    }
}

fn log_restart_recovery_failure(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_recovery_continuation_repeats_request_only_without_native_session() {
        let native = accepted_recovery_continuation_prompt("chariox-recovery:p1:1", None);
        assert!(native.starts_with(
            "[Chariox recovery operation chariox-recovery:p1:1] Continue the active task from the current provider session state. Do not repeat completed tool calls or external side effects."
        ));
        assert!(!native.contains("The request you are working on"));

        let carried =
            accepted_recovery_continuation_prompt("chariox-recovery:p1:1", Some("fix the bug"));
        assert!(carried.starts_with(
            "[Chariox recovery operation chariox-recovery:p1:1] Continue the active task from the current state. Do not repeat completed tool calls or external side effects."
        ));
        assert!(carried.ends_with("The request you are working on:\nfix the bug"));
    }

    // A launch the synchronous redelivery cannot complete because the Vault is locked must be
    // handed to the unlock prompt; any other failure must not open one.
    #[test]
    fn only_a_locked_vault_failure_asks_the_owner_to_unlock() {
        let mut summary = DurableRestartRecoverySummary::default();
        summary.note_vault_locked(
            "session",
            "other",
            &DaemonError::LocalTransport {
                operation: "provider_launch",
                message: "provider could not start".into(),
            },
        );
        assert!(summary.agents_awaiting_vault.is_empty());
        summary.note_vault_locked(
            "session",
            "agent",
            &DaemonError::LocalTransport {
                operation: "credential_vault_locked",
                message: "Chariox vault is locked".into(),
            },
        );
        assert_eq!(
            summary.agents_awaiting_vault,
            BTreeSet::from([("session".to_string(), "agent".to_string())])
        );
    }
    use crate::agent::CreateAgentRequest;
    use crate::app::KernelSessionService;
    use crate::attachment::{AttachRequest, ClientCapabilityLevel};
    use crate::config::DaemonConfig;
    use crate::provider::LaunchProviderRequest;
    use crate::session::{CreateSessionRequest, PromptQueueItem, PromptStatus};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[test]
    fn only_a_launch_the_locked_vault_refused_names_the_vault() {
        let target = (
            "session".to_string(),
            "agent".to_string(),
            "prompt".to_string(),
        );
        assert!(!unrecoverable_reason(&BTreeSet::new(), &target).contains("Vault"));
        let awaiting = BTreeSet::from([("session".to_string(), "agent".to_string())]);
        assert!(unrecoverable_reason(&awaiting, &target).contains("Vault stayed locked"));
        let other = (
            "session".to_string(),
            "other".to_string(),
            "prompt".to_string(),
        );
        assert!(!unrecoverable_reason(&awaiting, &other).contains("Vault"));
    }

    fn runtime_with_active_prompt(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
    ) -> (KernelRuntimeState, String, String, String) {
        runtime_with_active_prompt_in_worktree(
            delivery_phase,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
        )
    }

    fn runtime_with_active_prompt_in_worktree(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
        worktree: &str,
    ) -> (KernelRuntimeState, String, String, String) {
        runtime_with_active_prompt_config(delivery_phase, worktree, DaemonConfig::for_tests())
    }

    fn runtime_with_active_prompt_config(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
        worktree: &str,
        config: DaemonConfig,
    ) -> (KernelRuntimeState, String, String, String) {
        runtime_with_active_prompt_setup(delivery_phase, worktree, config, false)
    }

    fn runtime_with_active_prompt_setup(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
        worktree: &str,
        config: DaemonConfig,
        workflow_node: bool,
    ) -> (KernelRuntimeState, String, String, String) {
        runtime_with_active_prompt_named(
            delivery_phase,
            worktree,
            config,
            workflow_node,
            ("pending-restart-recovery", "fingerprint-restart-recovery"),
        )
    }

    fn runtime_with_active_prompt_named(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
        worktree: &str,
        config: DaemonConfig,
        workflow_node: bool,
        (prompt_name, fingerprint): (&str, &str),
    ) -> (KernelRuntimeState, String, String, String) {
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "workspace-restart-recovery",
                worktree,
            ))
            .expect("session should create");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(worktree))
            .expect("agent should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-restart-recovery",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let provider_run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider should launch");
        let prompt = PromptQueueItem::new(
            prompt_name,
            attachment.id(),
            agent.id(),
            "continue after restart",
            PromptStatus::Queued,
        )
        .with_durable_operation("command-restart-recovery", fingerprint);
        let prompt = if workflow_node {
            let (workflow_run_id, node_run_id) =
                start_restart_workflow_node(&mut app, session.id(), &agent, true);
            prompt.with_workflow_context(&workflow_run_id, &node_run_id)
        } else {
            prompt
        };
        let outcome = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should be accepted");
        let prompt = match outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("prompt should start")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            delivery_phase,
            (delivery_phase != crate::session::DurablePromptDeliveryPhase::Accepted)
                .then(|| provider_run.id().to_string()),
            None,
        )
        .expect("delivery phase should persist");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let prompt_id = prompt.id().to_string();
        app.attachments().remove_session_attachments(&session_id);
        let mut restored = app
            .sessions()
            .get_session(&session_id)
            .expect("session should load before simulated restart");
        restored.reconcile_after_kernel_restart();
        app.sessions_mut().restore_session(restored);
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        (router.runtime_state(), session_id, agent_id, prompt_id)
    }

    #[test]
    fn workflow_restart_recovery_never_uses_an_agent_level_session() {
        assert_eq!(
            preferred_restart_recovery_provider_session_id(
                None,
                Some("prompt-session"),
                Some("stale-agent-session"),
                true,
            ),
            Some("prompt-session".to_string())
        );
        assert_eq!(
            preferred_restart_recovery_provider_session_id(
                None,
                None,
                Some("stale-agent-session"),
                true,
            ),
            None
        );
        assert_eq!(
            preferred_restart_recovery_provider_session_id(
                Some("observed-session"),
                Some("prompt-session"),
                Some("stale-agent-session"),
                true,
            ),
            Some("observed-session".to_string())
        );
    }

    #[test]
    fn a_delivered_turn_repeats_its_request_unless_its_session_holds_it() {
        use crate::session::DurablePromptDeliveryPhase::{Delivered, Dispatching};
        let delivered_to = |session: Option<&str>| {
            let mut prompt = PromptQueueItem::new(
                "p1",
                "attachment",
                "agent",
                "fix the bug",
                PromptStatus::Queued,
            );
            prompt.set_durable_delivery(Delivered, Some("run".into()), session.map(Into::into));
            prompt
        };
        let request = Some("fix the bug".to_string());
        // Delivered to the second account's session, resumed in the first account's.
        let elsewhere = delivered_to(Some("second"));
        assert_eq!(request_to_repeat(&elsewhere, "first", None), request);
        // The session the turn was delivered to holds the request already.
        let mut here = delivered_to(Some("first"));
        assert_eq!(request_to_repeat(&here, "first", None), None);
        // A record that names no session: only the transcript can show the request.
        let unnamed = delivered_to(None);
        assert_eq!(request_to_repeat(&unnamed, "first", None), request);
        assert_eq!(
            request_to_repeat(&unnamed, "first", Some(("second", false))),
            request
        );
        assert_eq!(
            request_to_repeat(&unnamed, "first", Some(("first", false))),
            None
        );
        // An earlier recovery moved the record here; its text counts once the provider took it.
        let operation = here.begin_durable_recovery_operation();
        here.mark_durable_recovery_phase(&operation, Dispatching);
        assert_eq!(request_to_repeat(&here, "first", None), request);
        assert_eq!(
            request_to_repeat(&here, "first", Some(("first", true))),
            None
        );
        here.mark_durable_recovery_phase(&operation, Delivered);
        assert_eq!(request_to_repeat(&here, "first", None), None);

        let operation = "chariox-recovery:p1:1";
        let carried = delivered_recovery_continuation_prompt(operation, true, request.as_deref());
        assert!(carried.starts_with(&provider_restart_continuation_prompt(operation)));
        assert!(carried.contains(crate::app::FOREGROUND_COMMAND_RESTART_REASON));
        assert!(carried.ends_with("The request you are working on:\nfix the bug"));
        assert_eq!(
            delivered_recovery_continuation_prompt(operation, false, None),
            provider_restart_continuation_prompt(operation)
        );
    }

    /// A restart while an agent was back on its first account's session: the turn's delivery names
    /// no session, the second account's, or, after a recovery that failed to start the provider,
    /// already the resumed one. The provider gets the request each time.
    #[tokio::test]
    async fn a_restarted_turn_sends_its_request_to_a_session_that_never_had_it() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let worktree = worktree.to_string_lossy().into_owned();
        for (case, delivered_to, failed_before) in [
            ("first-turn", None, false),
            ("second-account", Some("claude-second"), false),
            ("failed-recovery", Some("claude-first"), true),
            ("ordinary", Some("claude-first"), false),
        ] {
            let mut app =
                crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
                    .expect("daemon should boot");
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.as_str(),
                    worktree.as_str(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    format!("attachment-{case}"),
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            app.agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    "claude",
                    Some("test-model".to_string()),
                    None,
                    Some("default".to_string()),
                    crate::provider::ProviderResumeState::from_claude_session_id("claude-first"),
                )
                .expect("resume state should seed");
            let prompt = PromptQueueItem::new(
                format!("prompt-{case}"),
                attachment.id(),
                agent.id(),
                format!("fix the bug of {case}"),
                PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should start")
            else {
                panic!("prompt should start immediately");
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(format!("run-before-{case}")),
                delivered_to.map(str::to_string),
            )
            .expect("delivery should persist");
            insert_running_test_provider_run(
                &mut app,
                "claude",
                session.id(),
                agent.id(),
                &format!("run-after-{case}"),
                "claude-first",
            );
            let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                Arc::new(Mutex::new(app)),
                crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
            );
            let runtime = router.runtime_state();
            if failed_before {
                // The operation stays Accepted when its provider did not start.
                runtime
                    .owned
                    .begin_active_prompt_recovery(session.id(), agent.id(), prompt.id())
                    .expect("recovery should begin");
            }
            let agent = runtime
                .owned
                .agent_store
                .get_agent(agent.id())
                .expect("agent should remain");
            let current = runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should remain");
            let prompt = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&current, agent.id())
                .expect("turn should remain active");
            // Every case starts a kernel of its own, and each one calls its first turn the same.
            SENT_CONTINUATIONS.lock().unwrap().clear();
            let outcome = runtime
                .reconcile_uncertain_local_prompt(
                    session.id(),
                    &agent,
                    &prompt,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                )
                .await
                .expect("recovery should run");
            assert!(
                matches!(
                    outcome,
                    UncertainLocalRecoveryOutcome::ContinuationDispatched
                ),
                "{case}"
            );
            let sent = SENT_CONTINUATIONS
                .lock()
                .unwrap()
                .iter()
                .filter(|(prompt_id, _)| prompt_id == prompt.id())
                .map(|(_, text)| text.clone())
                .collect::<Vec<_>>();
            assert_eq!(sent.len(), 1, "{case}");
            assert_eq!(
                sent[0].contains(&format!("fix the bug of {case}")),
                case != "ordinary",
                "{case}: {}",
                sent[0]
            );
        }
    }

    #[test]
    fn interactive_restart_recovery_prefers_the_durable_agent_session() {
        assert_eq!(
            preferred_restart_recovery_provider_session_id(
                Some("observed-session"),
                Some("dispatch-session"),
                Some("acknowledged-agent-session"),
                false,
            ),
            Some("acknowledged-agent-session".to_string())
        );
    }

    #[test]
    fn workflow_restart_recovery_preserves_durable_context_and_attachments() {
        let attachment = crate::session::PromptAttachment::new(
            "file:///tmp/review.patch",
            "text/plain",
            Some("review.patch".to_string()),
        );
        let prompt = PromptQueueItem::new(
            "pending-workflow-recovery",
            "workflow-run:test",
            "agent-1",
            "raw queued prompt",
            PromptStatus::Running,
        )
        .with_hidden_system_context("existing hidden context")
        .with_attachments(vec![attachment.clone()]);

        let material = restart_recovery_prompt_material(
            &prompt,
            Some("authoritative rendered workflow turn"),
            Some("current delivery copy"),
        );

        assert_eq!(
            material.transcript_match_text,
            "authoritative rendered workflow turn"
        );
        assert!(material
            .hidden_system_context
            .starts_with("existing hidden context\n\n"));
        assert!(material
            .hidden_system_context
            .contains("current delivery copy"));
        assert!(!material
            .hidden_system_context
            .contains("authoritative rendered workflow turn"));
        assert_eq!(material.attachments, vec![attachment]);
    }

    fn runtime_with_queued_metaagent_task() -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
    ) {
        let worktree = crate::test_support::TestWorktree::new("restart-recovery-meta-queue");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-restart-meta-queue",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.launch_provider(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "sonnet")
                .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
        app.sessions_mut()
            .enqueue_metaagent_task(
                session.id(),
                agent.id(),
                attachment.id(),
                "resume queued Meta work",
                Vec::new(),
            )
            .expect("Meta task should queue");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        (worktree, router.runtime_state(), session_id, agent_id)
    }

    /// Creates a workflow with one node on `agent`, starts a run (through a publication when
    /// `published`) and prepares its first turn; returns the run and node-run ids.
    fn start_restart_workflow_node(
        app: &mut DaemonApp,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        published: bool,
    ) -> (String, String) {
        let agent_id = agent.id();
        let mut session = app
            .sessions()
            .get_session(session_id)
            .expect("session should load");
        if !session
            .agents()
            .iter()
            .any(|listed| listed.id() == agent_id)
        {
            let mut agents = session.agents().to_vec();
            agents.push(agent.clone());
            session.set_agents(agents);
            app.sessions_mut().restore_session(session);
        }
        let workflow = app
            .sessions_mut()
            .create_workflow(session_id, Some(format!("restart-{agent_id}")))
            .expect("workflow should create");
        let node = app
            .sessions_mut()
            .add_workflow_node(session_id, workflow.id(), agent_id)
            .expect("workflow node should create");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session_id,
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should create");
        let workflow_run = if published {
            let publication = app
                .sessions_mut()
                .create_workflow_publication(
                    session_id,
                    workflow.id(),
                    endpoint.id(),
                    Some("default".to_string()),
                    Some("restart-publication".to_string()),
                    Some(crate::session::WORKFLOW_PUBLICATION_KIND_INGRESS.to_string()),
                    Some("/restart".to_string()),
                    vec!["POST".to_string()],
                    None,
                    None,
                    None,
                    None,
                    Some("async".to_string()),
                    None,
                    None,
                    "local".to_string(),
                )
                .expect("workflow publication should create");
            let publication_invocation = crate::session::WorkflowPublicationInvocationEnvelope {
                http_method: None,
                publication_id: publication.id().to_string(),
                hook_id: None,
                invocation_id: "invocation-restart".to_string(),
                transport: "event".to_string(),
                endpoint_id: endpoint.id().to_string(),
                queue_ref: Some("default".to_string()),
                input: serde_json::json!({"prompt": "resume queued work"}),
                artifacts: Vec::new(),
                mode: None,
                caller: serde_json::json!({"type": "event"}),
            };
            app.sessions_mut()
                .invoke_workflow_endpoint_with_publication_invocation(
                    session_id,
                    workflow.id(),
                    endpoint.id(),
                    Some("resume queued work".to_string()),
                    Some(publication_invocation),
                )
                .expect("published workflow run should create")
        } else {
            app.sessions_mut()
                .invoke_workflow_endpoint(
                    session_id,
                    workflow.id(),
                    endpoint.id(),
                    Some("resume queued work".to_string()),
                )
                .expect("manual workflow run should create")
        };
        let node_run_id = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session_id,
                workflow_run.id(),
                &node_run_id,
                format!("workflow-ack:{node_run_id}"),
                "resume queued work".to_string(),
                None,
                None,
            )
            .expect("workflow turn should prepare");
        (workflow_run.id().to_string(), node_run_id)
    }

    fn runtime_with_queued_workflow_prompt(
        published: bool,
    ) -> (KernelRuntimeState, String, String) {
        runtime_with_workflow_prompt(published, false)
    }

    fn runtime_with_workflow_prompt(
        published: bool,
        active: bool,
    ) -> (KernelRuntimeState, String, String) {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let workspace = std::env::current_dir().expect("test workspace should resolve");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                    .with_agent_defaults(crate::session::SessionAgentDefaults {
                        provider: "dev-stub".into(),
                        ..Default::default()
                    }),
            )
            .expect("session should create");
        let mut session_with_agents = session.clone();
        session_with_agents.set_agents(vec![agent.clone()]);
        app.sessions_mut().restore_session(session_with_agents);
        let _attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-restart-prompt-queue",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let (workflow_run_id, node_run_id) =
            start_restart_workflow_node(&mut app, session.id(), &agent, published);
        let prompt = PromptQueueItem::new(
            "pending-restart-prompt-queue",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(&workflow_run_id),
            agent.id(),
            "resume queued work",
            PromptStatus::Queued,
        )
        .with_workflow_context(&workflow_run_id, &node_run_id)
        .with_durable_operation("workflow-restart", "workflow-restart");
        let outcome = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, !active)
            .expect("workflow prompt should be admitted");
        if active {
            let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
                panic!("workflow prompt should start");
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            )
            .expect("accepted delivery should persist");
        } else {
            assert!(matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Queued { .. }
            ));
        }
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        (router.runtime_state(), session_id, agent_id)
    }

    #[tokio::test]
    async fn queued_metaagent_task_starts_after_restart_without_an_active_prompt() {
        let (_worktree, runtime, session_id, agent_id) = runtime_with_queued_metaagent_task();

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary, DurableRestartRecoverySummary::default());
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should remain available");
                if session.queued_metaagent_tasks().is_empty()
                    && session.metaagent_task(&agent_id).is_some_and(|task| {
                        task.status() == crate::session::MetaagentTaskStatus::Active
                    })
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("queued Meta task should restart");
    }

    #[tokio::test]
    async fn queued_user_started_workflow_prompt_starts_provider_after_restart() {
        // MP-08/MP-10/MP-11: a kernel killed between creating a user-started workflow run and
        // delivering its prompt left the run Created and the prompt Queued forever.
        let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(false);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.queued_local_prompts_started, 1);
        assert_eq!(summary.failed_reconciliations, 0);
        runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("queued workflow prompt recovery should launch its provider");
    }

    #[tokio::test]
    async fn queued_prompt_recovers_while_another_agents_move_is_stalled() {
        use crate::agent_move::{AgentMoveIdentity, HomeMoveOperation, HomeMovePhase};
        let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(true);
        let moving = runtime
            .with_app_side_effect(|app| {
                KernelSessionService::new(app)
                    .spawn_agent(crate::agent::CreateAgentRequest::new(
                        &session_id,
                        "dev-stub",
                    ))
                    .expect("second agent should spawn")
            })
            .await;
        let daemon_id = runtime.owned.config_projection.snapshot().daemon_id.clone();
        runtime
            .owned
            .agent_moves
            .save_home(HomeMoveOperation {
                composition: Default::default(),
                identity: AgentMoveIdentity {
                    operation_id: format!("move-{:032x}", 1),
                    generation: 1,
                    home_kernel_id: daemon_id.clone(),
                    home_session_id: session_id.clone(),
                    home_agent_id: moving.id().into(),
                    owner_user_id: moving.owner_user_id().into(),
                    source_kernel_id: daemon_id,
                    target_kernel_id: "target".into(),
                    home_key_thumbprint: "home-key".into(),
                    source_key_thumbprint: "home-key".into(),
                    target_key_thumbprint: "target-key".into(),
                    target_public_key: "target-public".into(),
                },
                revision: 0,
                original_agent: moving.clone(),
                target_ref: Some("target".into()),
                source_remote: None,
                phase: HomeMovePhase::Fenced,
            })
            .expect("pending Move should journal");
        // The Move waits on target setup or a peer for as long as its operation lock is held.
        let _stalled = runtime
            .owned
            .agent_moves
            .operation(format!("home:{session_id}:{}", moving.id()))
            .await;

        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
        };
        let recovered = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while runtime
                .owned
                .provider_store
                .get_run_for_agent(&session_id, &agent_id)
                .is_none()
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        recovery.abort();
        assert!(
            recovered.is_ok(),
            "an unrelated agent's queued prompt must not wait for a stalled Move"
        );
        assert!(
            runtime
                .owned
                .agent_moves
                .dispatch_fenced(&session_id, moving.id()),
            "the stalled Move's own agent stays fenced"
        );
    }

    #[tokio::test]
    async fn queued_local_prompt_starts_provider_after_restart() {
        let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(true);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.queued_local_prompts_started, 1);
        assert_eq!(summary.failed_reconciliations, 0);
        let run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("queued prompt recovery should launch its provider");
        assert!(matches!(
            run.state(),
            crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running
        ));
    }

    #[tokio::test]
    async fn queued_manual_workflow_prompt_starts_provider_after_restart() {
        let (runtime, session_id, agent_id) = runtime_with_queued_workflow_prompt(false);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.queued_local_prompts_started, 1);
        assert_eq!(summary.failed_reconciliations, 0);
        let run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("queued workflow recovery should launch its provider");
        assert!(run.workflow_tools_enabled());
        assert!(matches!(
            run.state(),
            crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running
        ));
    }

    #[tokio::test]
    async fn accepted_workflow_restart_keeps_its_runtime_tools() {
        let (runtime, session_id, agent_id) = runtime_with_workflow_prompt(false, true);
        let before = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let original = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&before, &agent_id)
            .unwrap();
        let original_binding = (
            original.workflow_run_id().unwrap().to_string(),
            original.workflow_node_run_id().unwrap().to_string(),
        );

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.accepted_local_redispatched, 1, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0);
        let run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .unwrap();
        assert!(
            run.workflow_tools_enabled(),
            "recovered node needs its runtime tools before dispatch"
        );
        let tools =
            runtime.runtime_tool_specs_for_auth_token(run.runtime_mcp_auth_token().unwrap());
        for name in [
            "ack_workflow_turn",
            "validate_workflow_handoff",
            "validate_and_submit_workflow_run_output",
        ] {
            assert!(tools.iter().any(|tool| tool.name == name), "missing {name}");
        }
        let after = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let recovered = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after, &agent_id)
            .unwrap();
        assert_eq!(recovered.id(), original.id());
        assert_eq!(
            recovered.workflow_run_id(),
            Some(original_binding.0.as_str())
        );
        assert_eq!(
            recovered.workflow_node_run_id(),
            Some(original_binding.1.as_str())
        );
        assert_eq!(after.workflow_runs().len(), 1);
        assert_eq!(after.workflow_runs()[0].node_runs().len(), 1);
    }

    #[tokio::test]
    async fn accepted_prompt_is_redispatched_after_restart() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.accepted_local_redispatched, 1);
        assert_eq!(summary.failed_reconciliations, 0);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("prompt should remain active");
        assert_eq!(prompt.id(), prompt_id);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
    }

    #[tokio::test]
    async fn restart_recovery_retry_ignores_prompt_outside_startup_snapshot() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);

        let summary = runtime
            .recover_durable_runtime_after_restart_targets(&BTreeSet::new(), &BTreeSet::new())
            .await;

        assert_eq!(summary, DurableRestartRecoverySummary::default());
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("post-startup prompt should remain active");
        assert_eq!(prompt.id(), prompt_id);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );
    }

    #[tokio::test]
    async fn restart_recovery_skips_local_prompt_when_its_workspace_is_gone() {
        let missing_worktree =
            crate::test_support::TestWorktree::new("restart-recovery-missing-workspace");
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_in_worktree(
            crate::session::DurablePromptDeliveryPhase::Delivered,
            missing_worktree.path().to_string_lossy().as_ref(),
        );
        drop(missing_worktree);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary, DurableRestartRecoverySummary::default());
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("unrecoverable prompt should remain preserved");
        assert_eq!(prompt.id(), prompt_id);
    }

    // Cancelling the recovery's Vault unlock must stay cancelled for the rest of the recovery:
    // the next pass finds the same locked Vault and must not open the same popup again.
    #[tokio::test]
    async fn a_dismissed_recovery_vault_unlock_is_not_asked_again_by_later_passes() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let worktree = crate::test_support::TestWorktree::new("restart-recovery-vault-dismissed");
        let vault = worktree.path().join("recovery.vault");
        crate::secret::create_chariox_encrypted_vault_for_test(&vault, "recovery passphrase")
            .expect("vault should create");
        crate::secret::lock_chariox_encrypted_vault(&vault).expect("vault should lock");
        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault.display().to_string();
        let (runtime, session_id, agent_id, _prompt_id) = runtime_with_active_prompt_config(
            crate::session::DurablePromptDeliveryPhase::Accepted,
            worktree.path().to_string_lossy().as_ref(),
            config,
        );
        let mut summary = DurableRestartRecoverySummary::default();
        summary.note_vault_locked(
            &session_id,
            &agent_id,
            &DaemonError::LocalTransport {
                operation: "credential_vault_locked",
                message: "Chariox vault is locked".into(),
            },
        );
        let mut declined = BTreeSet::new();
        let mut asked = 0;
        for pass in 0..3 {
            let unlock = runtime.unlock_vault_for_failed_recoveries(&summary, &mut declined);
            let dismiss = async {
                for _ in 0..40 {
                    let session = runtime
                        .session_snapshot(&session_id)
                        .await
                        .expect("session should project");
                    if let Some(interaction) = session.active_interaction_for_agent(&agent_id) {
                        runtime
                            .answer_terminal_runtime_interaction(
                                &session_id,
                                interaction.id(),
                                "cancel",
                                None,
                                Some("local"),
                                None,
                                None,
                                Some(crate::local::KernelConnectionClass::Terminal),
                            )
                            .await
                            .expect("owner can dismiss the unlock");
                        return true;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                false
            };
            let (unlocks, dismissed) = tokio::join!(unlock, dismiss);
            assert!(
                unlocks.is_empty(),
                "pass {pass}: a dismissed unlock holds nothing"
            );
            asked += usize::from(dismissed);
        }
        assert_eq!(asked, 1, "the dismissed unlock came back in a later pass");
    }

    #[tokio::test]
    async fn restart_recovery_cancels_a_prompt_that_cannot_be_redispatched() {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
            crate::session::DurablePromptDeliveryPhase::Accepted,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
        );
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: "local".into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now: 1,
            })
            .expect("task should begin");
        // A provider whose account is not signed in cannot launch, whatever the retry count.
        runtime
            .owned
            .agent_store
            .update_agent_profile(&agent_id, Some("claude".into()), None, None)
            .expect("agent provider should change");
        let targets = runtime.durable_restart_recovery_targets();

        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        assert_eq!(summary.failed_reconciliations, 1, "{summary:?}");
        assert_eq!(summary.unrecoverable_local_prompts_cancelled, 1);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none_or(|prompt| prompt.id() != prompt_id),
            "a prompt that restart recovery cannot redeliver must settle, not stay active"
        );
        let task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .into_iter()
            .find(|task| task.prompt_id == prompt_id)
            .expect("task should exist");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
            "the task must carry the definitive outcome: {task:?}"
        );
        assert!(
            !task.reason.contains("Vault"),
            "the kernel did not see a locked Vault, so the receipt must not name one: {}",
            task.reason
        );
        assert!(
            task.reason.contains("could not be restored"),
            "{}",
            task.reason
        );
    }

    /// The turn yields on a one-minute timer, its provider turn settles to the wait, and the
    /// timer fires, all while the session still holds the prompt active.
    fn yield_to_a_fired_timer(
        store: &crate::durable_state::DurableKernelStateStore,
        session_id: &str,
        agent_id: &str,
        task_id: &str,
        prompt_id: &str,
        now: u64,
    ) {
        use crate::durable_state::agent_lifecycle::Operation;
        let wake: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "g13-timer", "task_id": task_id, "room_id": session_id,
                "agent_id": agent_id, "registration_id": "completion-g13-timer",
                "kind": "timer", "label": "one-minute timer", "state": "",
                "created_at_ms": now, "verified_at_ms": null, "next_due_ms": now + 1,
                "interval_ms": null, "command": [], "match_text": null,
                "matched_at_ms": null, "pid": null, "exit_code": null, "summary": "",
                "detail": null, "fire_count": 0, "missed_fires": 0,
                "last_fired_at_ms": null, "last_sequence": null, "last_delivery": null,
                "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
                "alerted_sequence": null
            }))
            .expect("wake should parse");
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task_id.into(),
                prompt: prompt_id.into(),
                wake,
            })
            .expect("wake should register");
        store
            .agent_lifecycle(Operation::Yield {
                task: task_id.into(),
                prompt: prompt_id.into(),
                registrations: vec!["completion-g13-timer".into()],
                cursor: 0,
                deadline: Some(now + 120_000),
                reason: "Wait for the one-minute timer".into(),
                now,
            })
            .expect("the turn yields");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.into(),
                agent: agent_id.into(),
                prompt: prompt_id.into(),
                run: "provider-run-yielded".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("the yielded turn settles to its wait");
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 1_000 })
            .expect("the timer fires");
        assert_eq!(
            store
                .agent_wake("g13-timer")
                .expect("wake should load")
                .expect("wake exists")
                .last_delivery
                .as_deref(),
            Some("pending"),
            "the timer fired before the restart"
        );
    }

    // MP-08 / MP-09 / MP-10 G13 (accam r12): the kernel stopped right after a turn yielded,
    // while its prompt was still active. Recovery retried redispatching that prompt for the
    // whole window ("non-working task cannot dispatch a provider turn"), so the wake that had
    // already fired stayed pending for about five minutes after the restart.
    #[tokio::test]
    async fn a_prompt_whose_turn_yielded_before_the_restart_ends_and_its_wake_is_delivered() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
        for (phase, workflow_node) in [
            (crate::session::DurablePromptDeliveryPhase::Accepted, false),
            (crate::session::DurablePromptDeliveryPhase::Delivered, false),
            (crate::session::DurablePromptDeliveryPhase::Delivered, true),
        ] {
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = true;
            let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_setup(
                phase,
                std::env::current_dir()
                    .expect("test workspace should resolve")
                    .to_string_lossy()
                    .as_ref(),
                config,
                workflow_node,
            );
            let workflow_run_id = {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should load");
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .and_then(|prompt| prompt.workflow_run_id().map(str::to_string))
            };
            assert_eq!(workflow_run_id.is_some(), workflow_node, "{phase:?}");
            if workflow_node {
                // A restart leaves no provider process: the wake launches a cold one.
                let cold_run = runtime
                    .owned
                    .provider_store
                    .get_run_for_agent(&session_id, &agent_id)
                    .expect("the fixture launched a provider run");
                runtime
                    .owned
                    .provider_store
                    .mark_run_ended_provider_only(&session_id, cold_run.id())
                    .expect("the fixture's provider run ends");
            }
            let store = &runtime.owned.durable_state_store;
            let now = crate::session::unix_epoch_ms();
            let Outcome::Task(task) = store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: session_id.clone(),
                    agent: agent_id.clone(),
                    prompt: prompt_id.clone(),
                    run: None,
                    now,
                })
                .expect("task should begin")
            else {
                panic!("begin returns the task");
            };
            if let Some(workflow_run_id) = workflow_run_id.as_deref() {
                let node_run_id = runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(
                        &runtime
                            .owned
                            .session_store
                            .get_session(&session_id)
                            .expect("session should load"),
                        &agent_id,
                    )
                    .and_then(|prompt| prompt.workflow_node_run_id().map(str::to_string))
                    .expect("the workflow prompt names its node run");
                store
                    .agent_lifecycle(Operation::BindWorkflow {
                        task: task.task_id.clone(),
                        prompt: prompt_id.clone(),
                        run: workflow_run_id.to_string(),
                        node: node_run_id,
                    })
                    .expect("the task binds to its workflow node");
            }
            yield_to_a_fired_timer(
                store,
                &session_id,
                &agent_id,
                &task.task_id,
                &prompt_id,
                now,
            );
            let targets = runtime.durable_restart_recovery_targets();

            let window = std::time::Duration::from_secs(2);
            let started = std::time::Instant::now();
            let summary = runtime
                .drive_durable_restart_recovery(
                    &targets,
                    &BTreeSet::new(),
                    window,
                    std::time::Duration::from_millis(1),
                )
                .await;

            assert!(
                started.elapsed() < window,
                "{phase:?}: recovery must not spend its window on a turn that yielded: {summary:?}"
            );
            assert_eq!(summary.failed_reconciliations, 0, "{phase:?}: {summary:?}");
            assert_eq!(
                summary.unrecoverable_local_prompts_cancelled, 0,
                "{phase:?}"
            );
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should load");
            assert!(
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .is_none_or(|prompt| prompt.id() != prompt_id),
                "{phase:?}: the yielded prompt ends: {summary:?} {:?}",
                store.agent_tasks(Some(&session_id), Some(&agent_id))
            );
            if let Some(workflow_run_id) = workflow_run_id.as_deref() {
                let run = session
                    .workflow_run(workflow_run_id)
                    .expect("the workflow run stays");
                assert!(
                    !run.status().is_terminal()
                        && run
                            .node_runs()
                            .iter()
                            .all(|node| node.status()
                                != crate::session::WorkflowNodeRunStatus::Stopped),
                    "{phase:?}: ending the yielded prompt keeps its workflow node live: {run:?}"
                );
            }
            let task = store
                .agent_tasks(Some(&session_id), Some(&agent_id))
                .expect("tasks should load")
                .into_iter()
                .find(|candidate| candidate.task_id == task.task_id)
                .expect("task should exist");
            assert!(
                task.state == ExecutionState::Working && task.prompt_id != prompt_id,
                "{phase:?}: the fired timer is delivered as the task's next turn: {task:?}"
            );
        }
    }

    // Restart recovery found the prompt a yielded turn left active while the task's fired wake
    // had already queued its continuation: the task then names the continuation prompt, so
    // redispatching the old one failed ("superseded turn or conflicting task identity") for the
    // whole window and ended it as interrupted by the restart, with a card for a turn that went on.
    #[tokio::test]
    async fn a_prompt_its_task_continued_without_ends_silently_after_the_restart() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_setup(
            crate::session::DurablePromptDeliveryPhase::Delivered,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
            false,
        );
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now,
            })
            .expect("task should begin")
        else {
            panic!("begin returns the task");
        };
        // The owner resumes the blocked task while its prompt is still active: the continuation
        // queues behind that prompt, and admitting it moves the task onto the continuation.
        store
            .agent_lifecycle(Operation::Block {
                task: task.task_id.clone(),
                prompt: prompt_id.clone(),
                reason: "Waiting for the owner".into(),
            })
            .expect("the task blocks");
        let Outcome::Task(blocked) = store
            .agent_lifecycle(Operation::OwnerResponse {
                task: task.task_id.clone(),
                revision: store
                    .agent_task(&task.task_id)
                    .expect("task should load")
                    .expect("task exists")
                    .blocked_revision,
                resume: true,
                initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
                now,
            })
            .expect("the owner resumes the task")
        else {
            panic!("owner response returns the task");
        };
        store
            .agent_lifecycle(Operation::BeginContinuation {
                task: task.task_id.clone(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: blocked
                    .pending_prompt_id
                    .clone()
                    .expect("resume names its continuation prompt"),
                run: None,
                now,
            })
            .expect("the queued continuation is admitted");
        let continued = store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .into_iter()
            .find(|candidate| candidate.task_id == task.task_id)
            .expect("task should exist");
        assert!(
            continued.state == ExecutionState::Working && continued.prompt_id != prompt_id,
            "the task moved onto its continuation: {continued:?}"
        );
        assert_recovery_retires_the_superseded_prompt(
            &runtime,
            &session_id,
            &agent_id,
            &prompt_id,
            &task.task_id,
        )
        .await;
    }

    // The task continued under C1, then blocked and was resumed again: C2 is admitted while C1
    // is still the session's active prompt, so the task names C2 and C1 is neither the task's
    // id nor its prompt. C1 still carries the `task:T:revision` fingerprint of the task that
    // handed it off, and recovery must retire it instead of redispatching it as a new task.
    #[tokio::test]
    async fn a_continuation_its_task_resumed_past_ends_silently_after_the_restart() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let task_id = "origin-prompt-1";
        let first_continuation = format!("task-resume-{task_id}-3");
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_named(
            crate::session::DurablePromptDeliveryPhase::Delivered,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
            false,
            (&first_continuation, &format!("task:{task_id}:3")),
        );
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: task_id.into(),
                run: None,
                now,
            })
            .expect("task should begin")
        else {
            panic!("begin returns the task");
        };
        let resume_and_continue = |blocked_prompt: &str| {
            store
                .agent_lifecycle(Operation::Block {
                    task: task.task_id.clone(),
                    prompt: blocked_prompt.into(),
                    reason: "Waiting for the owner".into(),
                })
                .expect("the task blocks");
            let Outcome::Task(resumed) = store
                .agent_lifecycle(Operation::OwnerResponse {
                    task: task.task_id.clone(),
                    revision: store
                        .agent_task(&task.task_id)
                        .expect("task should load")
                        .expect("task exists")
                        .blocked_revision,
                    resume: true,
                    initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
                    now,
                })
                .expect("the owner resumes the task")
            else {
                panic!("owner response returns the task");
            };
            let continuation = resumed
                .pending_prompt_id
                .clone()
                .expect("resume names its continuation prompt");
            store
                .agent_lifecycle(Operation::BeginContinuation {
                    task: task.task_id.clone(),
                    room: session_id.clone(),
                    agent: agent_id.clone(),
                    prompt: continuation.clone(),
                    run: None,
                    now,
                })
                .expect("the queued continuation is admitted");
            continuation
        };
        assert_eq!(resume_and_continue(task_id), prompt_id);
        let second_continuation = resume_and_continue(&prompt_id);
        let current = store
            .agent_task(&task.task_id)
            .expect("task should load")
            .expect("task exists");
        assert!(
            current.state == ExecutionState::Working
                && current.prompt_id == second_continuation
                && current.prompt_id != prompt_id,
            "the task moved past the continuation the session still holds: {current:?}"
        );
        let tasks_before = store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .len();

        assert_recovery_retires_the_superseded_prompt(
            &runtime,
            &session_id,
            &agent_id,
            &prompt_id,
            &task.task_id,
        )
        .await;
        assert_eq!(
            store
                .agent_tasks(Some(&session_id), Some(&agent_id))
                .expect("tasks should load")
                .len(),
            tasks_before,
            "retiring the obsolete turn admits no new task"
        );
        let task = store
            .agent_task(&task.task_id)
            .expect("task should load")
            .expect("task exists");
        assert_eq!(task.prompt_id, second_continuation, "{task:?}");
    }

    /// Restarts recovery over the session and asserts that the prompt its task went on from ends
    /// without a card, a redispatch or a spent window, and that the task keeps working.
    async fn assert_recovery_retires_the_superseded_prompt(
        runtime: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        task_id: &str,
    ) {
        use crate::durable_state::agent_lifecycle::ExecutionState;
        let store = &runtime.owned.durable_state_store;
        let notices_before = runtime.agent_notices_for_test(session_id, agent_id);
        let targets = runtime.durable_restart_recovery_targets();

        let window = std::time::Duration::from_secs(2);
        let started = std::time::Instant::now();
        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                window,
                std::time::Duration::from_millis(1),
            )
            .await;

        assert!(
            started.elapsed() < window,
            "recovery must not spend its window on a prompt its task left: {summary:?}"
        );
        assert_eq!(summary.accepted_local_redispatched, 0, "{summary:?}");
        assert_eq!(summary.uncertain_original_redispatched, 0, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
        assert_eq!(summary.unrecoverable_local_prompts_cancelled, 0);
        assert_eq!(summary.handed_off_local_prompts_ended, 1, "{summary:?}");
        let session = runtime
            .owned
            .session_store
            .get_session(session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_none_or(|prompt| prompt.id() != prompt_id),
            "the superseded prompt ends: {summary:?}"
        );
        assert_eq!(
            runtime.agent_notices_for_test(session_id, agent_id),
            notices_before,
            "a superseded turn settles without a card"
        );
        let task = store
            .agent_tasks(Some(session_id), Some(agent_id))
            .expect("tasks should load")
            .into_iter()
            .find(|candidate| candidate.task_id == task_id)
            .expect("task should exist");
        assert_eq!(
            task.state,
            ExecutionState::Working,
            "the continuation keeps running: {task:?}"
        );
    }

    async fn runtime_blocked_on_native_interaction(
        kind: crate::session::RuntimeInteractionKind,
    ) -> (KernelRuntimeState, String, String, String) {
        use crate::session::{
            DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
        };

        let phase = match kind {
            RuntimeInteractionKind::Choice => DurablePromptDeliveryPhase::Accepted,
            RuntimeInteractionKind::Permission => DurablePromptDeliveryPhase::Dispatching,
        };
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
            phase,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
        );
        let run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("the agent has a run")
            .id()
            .to_owned();
        let origin = match kind {
            RuntimeInteractionKind::Choice => NativeInteractionOrigin::Prompt {
                provider_run_id: run_id,
                prompt_id: prompt_id.clone(),
            },
            RuntimeInteractionKind::Permission => NativeInteractionOrigin::ProviderStartup {
                provider_run_id: run_id,
            },
        };
        let popup = crate::session::RuntimeInteraction::new(
            "popup-before-restart",
            agent_id.clone(),
            kind,
            crate::session::RuntimeInteractionLevel::Info,
            Some("Which one?".into()),
            "Pick a branch",
            vec![crate::session::RuntimeInteractionChoice::new(
                "a", "A", "a", None,
            )],
            None,
            Some(280),
            None,
        )
        .with_native_origin(Some(origin));
        let _pending = runtime
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &session_id,
                popup,
            )
            .await
            .expect("the popup is pending when the kernel stops");
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .expect("the real admission creates its task before dispatch");
        (runtime, session_id, agent_id, prompt_id)
    }

    async fn assert_recovery_ends_the_turn_as_interrupted(
        runtime: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let targets = runtime.durable_restart_recovery_targets();
        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt_id)
            .expect("history loads")
            .expect("the turn has settlement history");
        assert_eq!(
            settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
            "{:?}",
            settlement.metadata
        );
        assert!(
            settlement.metadata["turn_outcome"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("waited for an answer")),
            "{:?}",
            settlement.metadata
        );
    }

    /// ORCH-15: a turn blocked on a question when the kernel crashed is ended as
    /// interrupted by the restart; the model is not resumed into a refusal nobody gave.
    #[tokio::test]
    async fn a_restart_with_a_pending_popup_ends_the_turn_as_interrupted_by_restart() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_blocked_on_native_interaction(crate::session::RuntimeInteractionKind::Choice)
                .await;
        assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
            .await;
    }

    /// ORCH-15 live: the graceful stop withdraws the popup before recovery runs, so the
    /// withdrawal itself leaves the mark that ends the turn as interrupted by the restart.
    #[tokio::test]
    async fn a_graceful_stop_with_a_pending_popup_ends_the_turn_as_interrupted_by_restart() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_blocked_on_native_interaction(crate::session::RuntimeInteractionKind::Choice)
                .await;
        runtime
            .owned
            .withdraw_agent_interactions_for_shutdown(&session_id)
            .expect("the stop withdraws the turn's popup");
        assert!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session")
                .active_interaction_for_agent(&agent_id)
                .is_none(),
            "the withdrawn popup is no card after the stop"
        );
        assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
            .await;
    }

    /// Row 862: the owner stops a running turn and the kernel stops before the provider
    /// acknowledges that Stop. Restart recovery ends the turn and its task as the owner's Stop;
    /// the task is not left Working for the supervision sweep to end as interrupted.
    #[tokio::test]
    async fn an_owner_stop_a_restart_caught_before_it_settled_ends_stopped_by_the_owner() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
            crate::session::DurablePromptDeliveryPhase::Delivered,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
        );
        let store = &runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .expect("the real admission creates its task before dispatch");
        let owner = runtime
            .attach(AttachRequest::new(
                &session_id,
                "owner-client-row862",
                ClientCapabilityLevel::FullTerminal,
            ))
            .await
            .expect("the owner's client attaches");
        let stop = runtime
            .cancel_agent_prompt_if_matches_with_external_authority(
                &session_id,
                &agent_id,
                owner.id(),
                Some(&prompt_id),
                None,
            )
            .await
            .expect("the owner's Stop is accepted");
        assert!(
            stop.dispatch.is_some(),
            "the Stop still has to reach the provider when the kernel stops"
        );

        let targets = runtime.durable_restart_recovery_targets();
        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        assert_eq!(summary.cancelled_local_prompts_finalized, 1, "{summary:?}");
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .expect("history loads")
            .expect("the stopped turn has settlement history");
        assert_eq!(
            settlement.metadata["turn_outcome"]["kind"], "cancelled",
            "{:?}",
            settlement.metadata
        );
        let task = store
            .agent_turn_task(&session_id, &agent_id, &prompt_id)
            .expect("tasks load")
            .expect("the turn has its task");
        assert_eq!(
            (&task.state, task.reason.as_str()),
            (&ExecutionState::Cancelled, "Stopped by you"),
            "{task:?}"
        );
    }

    #[tokio::test]
    async fn a_graceful_stop_with_a_pending_startup_permission_ends_the_turn_as_interrupted() {
        let (runtime, session_id, agent_id, prompt_id) = runtime_blocked_on_native_interaction(
            crate::session::RuntimeInteractionKind::Permission,
        )
        .await;
        runtime
            .owned
            .withdraw_agent_interactions_for_shutdown(&session_id)
            .expect("the stop withdraws the startup permission");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        assert!(session.active_interaction_for_agent(&agent_id).is_none());
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .expect("the interrupted prompt is still active")
                .question_wait_stopped(),
            "the pending startup permission must leave a durable interruption mark"
        );
        assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
            .await;
    }

    /// The shutdown path holds the interaction store's admission guard while it records the
    /// interruption and withdraws the cards: marking a turn must not take that guard again.
    async fn assert_closing_provider_decisions_does_not_hang(
        kind: crate::session::RuntimeInteractionKind,
    ) {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_blocked_on_native_interaction(kind).await;
        let (done, finished) = std::sync::mpsc::channel();
        let closing = runtime.as_kernel();
        std::thread::spawn(move || {
            let _ = done.send(closing.close_provider_decisions_for_shutdown());
        });
        finished
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("closing the provider decisions at shutdown must not hang")
            .expect("shutdown withdraws the pending decision");
        assert!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session")
                .active_interaction_for_agent(&agent_id)
                .is_none(),
            "the pending decision is withdrawn"
        );
        assert_recovery_ends_the_turn_as_interrupted(&runtime, &session_id, &agent_id, &prompt_id)
            .await;
    }

    #[tokio::test]
    async fn closing_provider_decisions_does_not_hang_cases() {
        {
            eprintln!("case: shutdown_closing_a_pending_native_question_does_not_hang");
            assert_closing_provider_decisions_does_not_hang(
                crate::session::RuntimeInteractionKind::Choice,
            )
            .await;
        }
        {
            eprintln!("case: shutdown_closing_a_pending_startup_permission_does_not_hang");
            assert_closing_provider_decisions_does_not_hang(
                crate::session::RuntimeInteractionKind::Permission,
            )
            .await;
        }
    }

    /// Row 746 (2nd half): an agent message to an idle peer interrupted by a cold restart
    /// while waiting on a startup permission (such as Claude workspace trust) must end as
    /// interrupted by the restart (not "Stopped by an agent"), fail its unsettled inbox
    /// delivery instead of silently marking it accepted, and notify the sender.
    #[tokio::test]
    async fn a_cold_restart_interrupting_a_starting_agent_message_fails_the_delivery_and_tells_the_sender(
    ) {
        use crate::durable_state::agent_lifecycle::{
            occurrence, DelegateGoneReason, ExecutionState, Operation, Outcome, DELIVERY_TIMEOUT_MS,
        };
        use crate::session::{
            DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
        };

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Dispatching,
                &workspace,
                config,
            );
        // Clear the fixture's generic active prompt so we can admit the real agent-event prompt.
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let sender = runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_alias("sender-746"),
                &mut runtime.owned.session_store.write(),
            )
            .expect("peer sender agent should be created");
        let sender_id = sender.id().to_string();
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        // Give the peer sender a finished task so delivery_failure::tell_sender knows it.
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-1".into(),
                run: Some("sender-run-1".into()),
                now,
            })
            .expect("sender task should admit");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-1".into(),
                run: "sender-run-1".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("sender task should finish");
        let Outcome::Event(message) = store
            .agent_lifecycle(Operation::Occur(occurrence(
                &session_id,
                &recipient_id,
                &sender_id,
                "pong746-occurrence",
                "message",
                serde_json::json!({
                    "sender_agent_id": sender_id,
                    "sender_room_id": session_id,
                    "message": "pong746 please: reply with exactly pong746",
                }),
            )))
            .expect("message should enter recipient inbox")
        else {
            panic!("message event expected");
        };
        let prompt_id = message.transport_prompt_id(false);
        let run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &recipient_id)
            .expect("recipient has a provider run")
            .id()
            .to_owned();
        store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: message.sequence,
                prompt: prompt_id.clone(),
                target: None,
                run: Some(run_id.clone()),
                now,
                work: None,
                through: message.sequence,
            })
            .expect("message delivery attempt should be recorded");
        let recipient = runtime
            .owned
            .agent_store
            .get_agent(&recipient_id)
            .expect("recipient");
        let msg_attachment = runtime
            .ensure_agent_message_attachment(&session_id, &recipient)
            .expect("message attachment");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let prompt = crate::session::PromptQueueItem::new(
            &prompt_id,
            &msg_attachment,
            &recipient_id,
            "pong746 please: reply with exactly pong746",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("agent message prompt should start")
        else {
            panic!("agent message prompt should become active");
        };
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
            .expect("prompt state should mirror");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &recipient_id,
                &prompt_id,
                DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.clone()),
                None,
            )
            .expect("delivery phase should mark Dispatching");
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: prompt_id.clone(),
                run: Some(run_id.clone()),
                now,
            })
            .expect("recipient task should admit");
        let trust_card = crate::session::RuntimeInteraction::new(
            "trust-before-restart",
            recipient_id.clone(),
            RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Trust this Claude Code workspace?".into()),
            "Trust folder?",
            vec![crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Trust workspace",
                "allow",
                None,
            )],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id.clone(),
        }));
        let _pending = runtime
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &session_id,
                trust_card,
            )
            .await
            .expect("startup trust card should register");

        // Waiting past DELIVERY_TIMEOUT_MS on startup must not mark the message accepted.
        runtime
            .settle_interrupted_deliveries(now + DELIVERY_TIMEOUT_MS + 1_000)
            .expect("sweep while waiting on startup");
        let after_wait = store
            .agent_inbox_event(message.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            after_wait.state, "submitting",
            "an in-flight startup delivery must not be marked accepted before provider acceptance"
        );

        // Cold stop withdraws the card and marks question_wait_stopped.
        runtime
            .close_provider_decisions_for_shutdown()
            .expect("shutdown withdraws startup permission");

        // Even if the lifecycle sweep runs after boot before restart recovery, it must not
        // prematurely mark the interrupted delivery accepted.
        runtime
            .settle_interrupted_deliveries(now + DELIVERY_TIMEOUT_MS + 2_000)
            .expect("boot sweep before recovery");
        let before_recovery = store
            .agent_inbox_event(message.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            before_recovery.state, "submitting",
            "boot sweep must leave interrupted startup delivery for restart recovery"
        );

        let targets = runtime.durable_restart_recovery_targets();
        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &recipient_id, &prompt_id)
            .expect("history loads")
            .expect("turn has settlement history");
        assert_eq!(
            settlement.metadata["turn_outcome"]["kind"], "interrupted_by_restart",
            "{:?}",
            settlement.metadata
        );
        let task = store
            .agent_turn_task(&session_id, &recipient_id, &prompt_id)
            .expect("task loads")
            .expect("task exists");
        assert_eq!(
            task.state,
            ExecutionState::Blocked,
            "interrupted turn task should be Blocked, not Stopped by an agent: {task:?}"
        );
        assert_ne!(task.reason, "Stopped by an agent");

        let final_event = store
            .agent_inbox_event(message.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            final_event.state, "failed",
            "undelivered message interrupted by restart must be failed, not accepted: {final_event:?}"
        );

        let sender_inbox = store
            .agent_inbox(&session_id, &sender_id, 0)
            .expect("sender inbox loads");
        assert!(
            sender_inbox.iter().any(|event| {
                event.kind == "source_lost"
                    && event.occurrence_id == format!("undelivered-{}", message.sequence)
                    && event.payload["public_answer"]
                        == DelegateGoneReason::FailedStart.answer(&recipient_id)
            }),
            "the sender must be told its message was not delivered: {sender_inbox:?}"
        );
    }

    /// Row 746 shutdown-race regression: when Boot 1 shuts down while an agent-event dispatch is
    /// still unwinding, clearing in-memory active_prompt during daemon shutdown must NOT cause the
    /// unwinding dispatch to write `Operation::Receipt { state: "rejected" }` and wipe `prompt_id`.
    /// Leaving the inbox row in `submitting` lets Boot 2 restart recovery immediately fail it and
    /// wake the sender with `source_lost` — with zero retries and zero spurious `cancelled`
    /// settlements.
    #[tokio::test]
    async fn an_unwinding_agent_event_dispatch_during_shutdown_preserves_submitting_inbox_state_for_restart_recovery(
    ) {
        use crate::durable_state::agent_lifecycle::{
            occurrence, DelegateGoneReason, ExecutionState, Operation, Outcome,
        };
        use crate::session::{
            DurablePromptDeliveryPhase, NativeInteractionOrigin, PromptOrigin,
            RuntimeInteractionKind,
        };

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let now = crate::session::unix_epoch_ms();

        let (session_id, recipient_id, sender_id, message_seq, prompt_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("boot 1 daemon");
            let (session, recipient) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(&workspace, &workspace))
                .expect("session should create");
            let session_id = session.id().to_string();
            let recipient_id = recipient.id().to_string();
            let run_id = "provider-run-boot1-race".to_string();
            let launch_request = LaunchProviderRequest::new(
                &session_id,
                "dev-stub",
                "claude-headless",
                "default",
                "default",
            )
            .with_agent_id(&recipient_id);
            let mut provider_run = crate::provider::RuntimeProviderRun::new(
                &run_id,
                &launch_request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::External,
                    process_label: "test-claude-headless".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: Default::default(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            provider_run.mark_running();
            app.providers_mut().insert_run_for_test(provider_run);
            let app = Arc::new(Mutex::new(app));
            let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                app,
                crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
            );
            let runtime = router.runtime_state();
            let sender = runtime
                .owned
                .agent_store
                .create_agent(
                    crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                        .with_alias("sender-746-race"),
                    &mut runtime.owned.session_store.write(),
                )
                .expect("sender agent should create");
            let sender_id = sender.id().to_string();
            runtime
                .owned
                .durable_state_store
                .append_event(
                    "agent.created",
                    Some(sender_id.clone()),
                    serde_json::json!({ "agent": &sender }),
                )
                .expect("sender agent should persist");
            let store = &runtime.owned.durable_state_store;
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: session_id.clone(),
                    agent: sender_id.clone(),
                    prompt: "sender-turn-race".into(),
                    run: Some("sender-run-race".into()),
                    now,
                })
                .expect("sender task should admit");
            store
                .agent_lifecycle(Operation::Settle {
                    room: session_id.clone(),
                    agent: sender_id.clone(),
                    prompt: "sender-turn-race".into(),
                    run: "sender-run-race".into(),
                    has_answer: true,
                    cancelled: false,
                    now,
                })
                .expect("sender task should settle");

            let Outcome::Event(message) = store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &session_id,
                    &recipient_id,
                    &sender_id,
                    "race-746-occurrence",
                    "message",
                    serde_json::json!({
                        "sender_agent_id": sender_id,
                        "sender_room_id": session_id,
                        "message": "ping across cold stop",
                    }),
                )))
                .expect("message should enter recipient inbox")
            else {
                panic!("message event expected");
            };
            let prompt_id = message.transport_prompt_id(false);
            store
                .agent_lifecycle(Operation::Attempt {
                    room: session_id.clone(),
                    agent: recipient_id.clone(),
                    sequence: message.sequence,
                    prompt: prompt_id.clone(),
                    target: None,
                    run: Some(run_id.clone()),
                    now,
                    work: None,
                    through: message.sequence,
                })
                .expect("message delivery attempt should be recorded");
            let recipient_agent = runtime
                .owned
                .agent_store
                .get_agent(&recipient_id)
                .expect("recipient");
            let msg_attachment = runtime
                .ensure_agent_message_attachment(&session_id, &recipient_agent)
                .expect("message attachment");
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session");
            let prompt = crate::session::PromptQueueItem::new(
                &prompt_id,
                &msg_attachment,
                &recipient_id,
                "ping across cold stop",
                crate::session::PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
                .owned
                .prompt_state_owner
                .submit_prepared_prompt(&session, prompt, false)
                .expect("agent message prompt should start")
            else {
                panic!("agent message prompt should become active");
            };
            runtime
                .owned
                .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
                .expect("prompt state should mirror");
            runtime
                .owned
                .mark_active_prompt_delivery(
                    &session_id,
                    &recipient_id,
                    &prompt_id,
                    DurablePromptDeliveryPhase::Dispatching,
                    Some(run_id.clone()),
                    None,
                )
                .expect("delivery phase should mark Dispatching");
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: session_id.clone(),
                    agent: recipient_id.clone(),
                    prompt: prompt_id.clone(),
                    run: Some(run_id.clone()),
                    now,
                })
                .expect("recipient task should admit");
            let trust_card = crate::session::RuntimeInteraction::new(
                "trust-before-shutdown-race",
                recipient_id.clone(),
                RuntimeInteractionKind::Permission,
                crate::session::RuntimeInteractionLevel::Warning,
                Some("Trust this Claude Code workspace?".into()),
                "Trust folder?",
                vec![crate::session::RuntimeInteractionChoice::new(
                    "allow_once",
                    "Trust workspace",
                    "allow",
                    None,
                )],
                None,
                Some(300),
                Some("deny".into()),
            )
            .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
                provider_run_id: run_id.clone(),
            }));
            let _pending = runtime
                .create_runtime_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    &session_id,
                    trust_card,
                )
                .await
                .expect("startup trust card should register");

            // Boot 1 shutdown: withdraw open provider decisions and clear in-memory active_prompt.
            runtime
                .close_provider_decisions_for_shutdown()
                .expect("shutdown withdraws startup permission");
            runtime
                .shutdown_cleanup()
                .await
                .expect("shutdown cleanup cleans runtime state");

            // Now the still-in-flight dispatch unwinds after active_prompt was cleared for shutdown.
            let dispatch = crate::app::KernelPromptDispatch {
                session_id: session_id.clone(),
                provider_run_id: run_id,
                agent_id: recipient_id.clone(),
                prompt_id: prompt_id.clone(),
                target_active_prompt_id: None,
                source_attachment_id: msg_attachment,
                prompt: "ping across cold stop".into(),
                hidden_system_context: String::new(),
                attachments: Vec::new(),
                prompt_origin: PromptOrigin::Chariox,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                steering: false,
            };
            runtime
                .dispatch_agent_event_prompt(dispatch)
                .await
                .expect("unwinding dispatch during shutdown should succeed cleanly");

            let after_shutdown_unwind = store
                .agent_inbox_event(message.sequence)
                .expect("load event")
                .expect("event exists")
                .0;
            assert_eq!(
                after_shutdown_unwind.state, "submitting",
                "unwinding dispatch during shutdown must NOT revert inbox row to pending: {after_shutdown_unwind:?}"
            );
            assert_eq!(
                after_shutdown_unwind.prompt_id.as_deref(),
                Some(prompt_id.as_str()),
                "unwinding dispatch during shutdown must NOT clear prompt_id: {after_shutdown_unwind:?}"
            );

            (
                session_id,
                recipient_id,
                sender_id,
                message.sequence,
                prompt_id,
            )
        };

        // Boot 2: fresh daemon boots from durable state and runs restart recovery.
        let app2 = DaemonApp::bootstrap(config).expect("boot 2 daemon");
        let app2 = Arc::new(Mutex::new(app2));
        let router2 = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app2,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime2 = router2.runtime_state();
        let targets = runtime2.durable_restart_recovery_targets();
        runtime2
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        let store2 = &runtime2.owned.durable_state_store;
        let final_event = store2
            .agent_inbox_event(message_seq)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            final_event.state, "failed",
            "Boot 2 restart recovery must immediately fail the interrupted delivery: {final_event:?}"
        );
        let task = store2
            .agent_turn_task(&session_id, &recipient_id, &prompt_id)
            .expect("task loads")
            .expect("task exists");
        assert_eq!(task.state, ExecutionState::Blocked);
        assert_ne!(task.reason, "Stopped by an agent");

        let sender_inbox = store2
            .agent_inbox(&session_id, &sender_id, 0)
            .expect("sender inbox loads");
        assert!(
            sender_inbox.iter().any(|event| {
                event.kind == "source_lost"
                    && event.occurrence_id == format!("undelivered-{message_seq}")
                    && event.payload["public_answer"]
                        == DelegateGoneReason::FailedStart.answer(&recipient_id)
            }),
            "Boot 2 must immediately notify sender with source_lost: {sender_inbox:?}"
        );

        // Sweep must not retry or emit any cancelled settlements.
        runtime2
            .sweep_agent_lifecycle()
            .await
            .expect("post-recovery sweep succeeds");
        let settlements: Vec<_> = runtime2
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&recipient_id))
            .expect("operational history loads")
            .into_iter()
            .filter(|event| {
                event.prompt_id.as_deref() == Some(prompt_id.as_str())
                    && event.metadata.contains_key("prompt_settled_at_ms")
            })
            .collect();
        assert_eq!(
            settlements.len(),
            1,
            "must have exactly 1 settlement (no retry storm / no cancelled settlements): {settlements:?}"
        );
        assert_eq!(
            settlements[0].metadata["turn_outcome"]["kind"],
            "interrupted_by_restart"
        );
    }

    /// Defense in depth: if a pending inbox row's deterministic transport prompt_id already has a
    /// settled task (Blocked / Cancelled / Done) in `agent_tasks`, `deliver_agent_inbox` must
    /// reconcile it directly instead of starting a stale-settlement retry storm.
    #[tokio::test]
    async fn retrying_a_pending_inbox_event_whose_prompt_already_settled_reconciles_without_cancelled_storm(
    ) {
        use crate::durable_state::agent_lifecycle::{
            occurrence, DelegateGoneReason, Operation, Outcome,
        };
        use crate::session::DurablePromptDeliveryPhase;

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Dispatching,
                &workspace,
                config,
            );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let sender = runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_alias("sender-storm"),
                &mut runtime.owned.session_store.write(),
            )
            .expect("sender agent");
        let sender_id = sender.id().to_string();
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-storm".into(),
                run: Some("sender-run-storm".into()),
                now,
            })
            .expect("sender task admits");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-turn-storm".into(),
                run: "sender-run-storm".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("sender task settles");

        // Case 1: Blocked task -> pending inbox row reconciles to failed + notifies sender, 0 cancelled settlements.
        let mut blocked_event = occurrence(
            &session_id,
            &recipient_id,
            &sender_id,
            "storm-blocked-occurrence",
            "message",
            serde_json::json!({
                "sender_agent_id": sender_id,
                "sender_room_id": session_id,
                "message": "already interrupted",
            }),
        );
        blocked_event.urgent = true;
        let Outcome::Event(blocked_msg) = store
            .agent_lifecycle(Operation::Occur(blocked_event))
            .expect("blocked message enters inbox")
        else {
            panic!("message expected");
        };
        let blocked_prompt_id = blocked_msg.transport_prompt_id(false);
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: blocked_prompt_id.clone(),
                run: Some("old-provider-run".into()),
                now,
            })
            .expect("recipient task admits");
        store
            .agent_lifecycle(Operation::BlockInterrupted {
                task: blocked_prompt_id.clone(),
                prompt: blocked_prompt_id.clone(),
                reason: "interrupted by restart".into(),
            })
            .expect("recipient task blocks");

        runtime
            .deliver_agent_inbox(&session_id, &recipient_id)
            .await
            .expect("deliver_agent_inbox should reconcile settled blocked prompt");

        let reconciled_blocked = store
            .agent_inbox_event(blocked_msg.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            reconciled_blocked.state, "failed",
            "pending inbox row for already-blocked prompt must reconcile to failed: {reconciled_blocked:?}"
        );
        let sender_inbox = store
            .agent_inbox(&session_id, &sender_id, 0)
            .expect("sender inbox");
        assert!(
            sender_inbox.iter().any(|event| {
                event.kind == "source_lost"
                    && event.occurrence_id == format!("undelivered-{}", blocked_msg.sequence)
                    && event.payload["public_answer"]
                        == DelegateGoneReason::FailedStart.answer(&recipient_id)
            }),
            "sender must receive source_lost for reconciled blocked delivery: {sender_inbox:?}"
        );
        let cancelled_settlements: Vec<_> = runtime
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&recipient_id))
            .expect("operational history")
            .into_iter()
            .filter(|event| {
                event.prompt_id.as_deref() == Some(blocked_prompt_id.as_str())
                    && event.metadata.contains_key("prompt_settled_at_ms")
            })
            .collect();
        assert!(
            cancelled_settlements.is_empty(),
            "reconciling settled prompt must emit zero spurious settlements: {cancelled_settlements:?}"
        );

        // Case 2: Done task -> pending inbox row reconciles to accepted, 0 spurious settlements.
        let mut done_event = occurrence(
            &session_id,
            &recipient_id,
            &sender_id,
            "storm-done-occurrence",
            "message",
            serde_json::json!({
                "sender_agent_id": sender_id,
                "sender_room_id": session_id,
                "message": "already completed",
            }),
        );
        done_event.urgent = true;
        let Outcome::Event(done_msg) = store
            .agent_lifecycle(Operation::Occur(done_event))
            .expect("done message enters inbox")
        else {
            panic!("message expected");
        };
        let done_prompt_id = done_msg.transport_prompt_id(false);
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: done_prompt_id.clone(),
                run: Some("old-provider-run-2".into()),
                now,
            })
            .expect("done task admits");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: done_prompt_id.clone(),
                run: "old-provider-run-2".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("done task settles");

        runtime
            .deliver_agent_inbox(&session_id, &recipient_id)
            .await
            .expect("deliver_agent_inbox should reconcile settled done prompt");

        let reconciled_done = store
            .agent_inbox_event(done_msg.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert_eq!(
            reconciled_done.state, "accepted",
            "pending inbox row for already-done prompt must reconcile to accepted: {reconciled_done:?}"
        );
    }

    /// Review P1 #2 on #1942: a non-message wake (such as `source_completed` for an open
    /// obligation on a `Waiting` task) on a startup prompt interrupted by restart recovery must be
    /// settled back via `"recovered"` (NOT `"failed"`), so `task_settle_steps`, `is_open`, and
    /// `Operation::Ack` continue to settle the obligation after owner Resume.
    #[tokio::test]
    async fn a_cold_restart_interrupting_a_non_message_wake_keeps_the_obligation_settleable_after_resume(
    ) {
        use crate::durable_state::agent_lifecycle::{
            is_open, CancelInitiator, ExecutionState, Operation, Registration,
        };
        use crate::session::{
            DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
        };

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Dispatching,
                &workspace,
                config,
            );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &recipient_id)
            .expect("recipient has a provider run")
            .id()
            .to_owned();

        // Create a Waiting task with an open obligation subscribed to a child source.
        let parent_task_id = "waiting-obligation-task";
        let source_id = "child-source-746";
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: Some(run_id.clone()),
                now,
            })
            .expect("parent task admits");
        store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: Some(run_id.clone()),
                id: "obl-child-746".into(),
                kind: "delegate".into(),
                resource: Some(source_id.into()),
                now,
            })
            .expect("obligation registers");
        store
            .agent_lifecycle(Operation::Subscribe {
                task: parent_task_id.into(),
                prompt: parent_task_id.into(),
                registration: Registration {
                    id: "reg-child-746".into(),
                    task_id: parent_task_id.into(),
                    source_id: source_id.into(),
                    obligation_id: Some("obl-child-746".into()),
                    source_cursor: 0,
                    live: true,
                    peer: false,
                },
            })
            .expect("subscription registers");
        store
            .agent_lifecycle(Operation::Yield {
                task: parent_task_id.into(),
                prompt: parent_task_id.into(),
                registrations: vec!["reg-child-746".into()],
                cursor: 0,
                deadline: None,
                reason: "wait for child completion".into(),
                now,
            })
            .expect("parent task yields");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: run_id.clone(),
                has_answer: false,
                cancelled: false,
                now: now + 5,
            })
            .expect("parent task enters Waiting");

        // Child source completes -> non-message wake enters inbox, obligation moves to `settling`.
        store
            .agent_lifecycle(Operation::SourceOutcome {
                room: session_id.clone(),
                source: source_id.into(),
                occurrence: "child-done-746".into(),
                success: true,
                public_answer: Some(serde_json::json!("child finished cleanly")),
                now: now + 10,
            })
            .expect("source outcome recorded");
        let wake = store
            .agent_inbox(&session_id, &recipient_id, 0)
            .expect("inbox loads")
            .into_iter()
            .find(|event| event.source_id == source_id)
            .expect("non-message wake exists in inbox");
        assert_ne!(wake.kind, "message");
        let wake_prompt_id = wake.transport_prompt_id(false);

        // Admit the wake into a startup prompt that gets blocked on Claude workspace trust.
        store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: wake.sequence,
                prompt: wake_prompt_id.clone(),
                target: None,
                run: Some(run_id.clone()),
                now: now + 20,
                work: None,
                through: wake.sequence,
            })
            .expect("wake delivery attempt recorded");
        let recipient = runtime
            .owned
            .agent_store
            .get_agent(&recipient_id)
            .expect("recipient");
        let msg_attachment = runtime
            .ensure_agent_message_attachment(&session_id, &recipient)
            .expect("message attachment");
        let prompt = crate::session::PromptQueueItem::new(
            &wake_prompt_id,
            &msg_attachment,
            &recipient_id,
            "Child completed",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("wake prompt starts")
        else {
            panic!("wake prompt should become active");
        };
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
            .expect("prompt state mirrors");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &recipient_id,
                &wake_prompt_id,
                DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.clone()),
                None,
            )
            .expect("delivery marks Dispatching");
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: wake_prompt_id.clone(),
                run: Some(run_id.clone()),
                now: now + 20,
            })
            .expect("wake continues waiting task");
        let trust_card = crate::session::RuntimeInteraction::new(
            "trust-before-restart-wake",
            recipient_id.clone(),
            RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Trust this Claude Code workspace?".into()),
            "Trust folder?",
            vec![crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Trust workspace",
                "allow",
                None,
            )],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id.clone(),
        }));
        let _pending = runtime
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &session_id,
                trust_card,
            )
            .await
            .expect("startup trust card registers");

        runtime
            .close_provider_decisions_for_shutdown()
            .expect("shutdown withdraws startup permission");
        let targets = runtime.durable_restart_recovery_targets();
        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        let blocked_task = store
            .agent_tasks(Some(&session_id), Some(&recipient_id))
            .expect("tasks load")
            .into_iter()
            .find(|task| task.task_id == parent_task_id)
            .expect("parent task exists");
        assert_eq!(
            blocked_task.state,
            ExecutionState::Blocked,
            "interrupted wake task should move to Blocked: {blocked_task:?}"
        );

        let recovered_wake = store
            .agent_inbox_event(wake.sequence)
            .expect("load wake")
            .expect("wake exists")
            .0;
        assert_eq!(
            recovered_wake.state, "pending",
            "non-message wake on interrupted prompt must be settled back via recovered (pending), not failed: {recovered_wake:?}"
        );
        assert!(
            is_open(&recovered_wake),
            "recovered non-message wake must remain open for events.inbox: {recovered_wake:?}"
        );
        let steps = runtime
            .owned
            .task_settle_steps(&blocked_task)
            .expect("task_settle_steps computes");
        let expected_ack_hint = format!(
            "chariox.events.ack with sequence {} and handled:true",
            wake.sequence
        );
        assert!(
            steps.iter().any(|step| step.contains(&expected_ack_hint)),
            "task_settle_steps must name the recovered wake sequence: {steps:?}"
        );

        // Delivery pass while Blocked must hold (or expire) the wake — never fail it.
        runtime
            .deliver_agent_inbox(&session_id, &recipient_id)
            .await
            .expect("deliver_agent_inbox succeeds");
        let after_delivery = store
            .agent_inbox_event(wake.sequence)
            .expect("load wake")
            .expect("wake exists")
            .0;
        assert_ne!(
            after_delivery.state, "failed",
            "deliver_agent_inbox must never mark a non-message wake failed: {after_delivery:?}"
        );

        // Owner Resume + Operation::Ack must satisfy the obligation cleanly.
        store
            .agent_lifecycle(Operation::OwnerResponse {
                task: blocked_task.task_id.clone(),
                revision: blocked_task.blocked_revision,
                resume: true,
                initiator: CancelInitiator::Owner,
                now: now + 100,
            })
            .expect("owner resume succeeds");
        store
            .agent_lifecycle(Operation::Ack {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: wake.sequence,
                handled: true,
                now: now + 110,
                reader: None,
            })
            .expect("ack succeeds after resume");
        let resumed_task = store
            .agent_tasks(Some(&session_id), Some(&recipient_id))
            .expect("tasks load")
            .into_iter()
            .find(|task| task.task_id == parent_task_id)
            .expect("parent task exists");
        assert_eq!(
            resumed_task.obligations[0].status, "satisfied",
            "obligation must settle to satisfied after owner Resume + Ack: {resumed_task:?}"
        );
    }

    /// Review P1 #2 on #1942: in a mixed batch sharing one startup `prompt_id` (a `"message"` + a
    /// non-message wake), restart recovery must fail ONLY the `"message"` and wake its sender,
    /// while recovering the non-message sibling so its task's obligation remains settleable after
    /// owner Resume.
    #[tokio::test]
    async fn a_cold_restart_interrupting_a_mixed_batch_fails_the_message_and_recovers_the_wake() {
        use crate::durable_state::agent_lifecycle::{
            is_open, occurrence, CancelInitiator, DelegateGoneReason, ExecutionState, Operation,
            Outcome, Registration,
        };
        use crate::session::{
            DurablePromptDeliveryPhase, NativeInteractionOrigin, RuntimeInteractionKind,
        };

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Dispatching,
                &workspace,
                config,
            );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let sender = runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_alias("sender-mixed-746"),
                &mut runtime.owned.session_store.write(),
            )
            .expect("sender agent created");
        let sender_id = sender.id().to_string();
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &recipient_id)
            .expect("recipient has a provider run")
            .id()
            .to_owned();

        // Give sender a finished task so delivery_failure::tell_sender notifies it.
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-mixed-turn".into(),
                run: Some("sender-mixed-run".into()),
                now,
            })
            .expect("sender task admits");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: sender_id.clone(),
                prompt: "sender-mixed-turn".into(),
                run: "sender-mixed-run".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .expect("sender task settles");

        // Recipient has a Waiting task with an open obligation.
        let parent_task_id = "mixed-waiting-task";
        let source_id = "child-source-mixed-746";
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: Some(run_id.clone()),
                now,
            })
            .expect("parent task admits");
        store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: Some(run_id.clone()),
                id: "obl-mixed-746".into(),
                kind: "delegate".into(),
                resource: Some(source_id.into()),
                now,
            })
            .expect("obligation registers");
        store
            .agent_lifecycle(Operation::Subscribe {
                task: parent_task_id.into(),
                prompt: parent_task_id.into(),
                registration: Registration {
                    id: "reg-mixed-746".into(),
                    task_id: parent_task_id.into(),
                    source_id: source_id.into(),
                    obligation_id: Some("obl-mixed-746".into()),
                    source_cursor: 0,
                    live: true,
                    peer: false,
                },
            })
            .expect("subscription registers");
        store
            .agent_lifecycle(Operation::Yield {
                task: parent_task_id.into(),
                prompt: parent_task_id.into(),
                registrations: vec!["reg-mixed-746".into()],
                cursor: 0,
                deadline: None,
                reason: "wait for mixed child".into(),
                now,
            })
            .expect("parent task yields");
        store
            .agent_lifecycle(Operation::Settle {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: parent_task_id.into(),
                run: run_id.clone(),
                has_answer: false,
                cancelled: false,
                now: now + 5,
            })
            .expect("parent task enters Waiting");

        // Enqueue a message FIRST and a non-message wake SECOND so the lead is a `"message"` and
        // the sibling in the same batch is a non-message `source_completed` wake.
        let mut msg_event = occurrence(
            &session_id,
            &recipient_id,
            &sender_id,
            "mixed-msg-746",
            "message",
            serde_json::json!({
                "sender_agent_id": sender_id,
                "sender_room_id": session_id,
                "message": "ping in mixed batch",
            }),
        );
        msg_event.urgent = true;
        let Outcome::Event(message) = store
            .agent_lifecycle(Operation::Occur(msg_event))
            .expect("message enters inbox")
        else {
            panic!("message expected");
        };
        store
            .agent_lifecycle(Operation::SourceOutcome {
                room: session_id.clone(),
                source: source_id.into(),
                occurrence: "child-mixed-done-746".into(),
                success: true,
                public_answer: Some(serde_json::json!("mixed child finished")),
                now: now + 10,
            })
            .expect("source outcome recorded");
        let wake = store
            .agent_inbox(&session_id, &recipient_id, 0)
            .expect("inbox loads")
            .into_iter()
            .find(|event| event.source_id == source_id)
            .expect("wake exists in inbox");
        assert!(wake.sequence > message.sequence);

        let batch_prompt_id = message.transport_prompt_id(false);
        store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: message.sequence,
                prompt: batch_prompt_id.clone(),
                target: None,
                run: Some(run_id.clone()),
                now: now + 20,
                work: None,
                through: wake.sequence,
            })
            .expect("mixed batch attempt recorded");
        // Verify both rows share the same prompt_id before the restart.
        assert_eq!(
            store
                .agent_inbox_event(wake.sequence)
                .unwrap()
                .unwrap()
                .0
                .prompt_id
                .as_deref(),
            Some(batch_prompt_id.as_str())
        );

        let recipient = runtime
            .owned
            .agent_store
            .get_agent(&recipient_id)
            .expect("recipient");
        let msg_attachment = runtime
            .ensure_agent_message_attachment(&session_id, &recipient)
            .expect("message attachment");
        let prompt = crate::session::PromptQueueItem::new(
            &batch_prompt_id,
            &msg_attachment,
            &recipient_id,
            "Mixed batch prompt",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("mixed prompt starts")
        else {
            panic!("mixed prompt should become active");
        };
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
            .expect("prompt state mirrors");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &recipient_id,
                &batch_prompt_id,
                DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.clone()),
                None,
            )
            .expect("delivery marks Dispatching");
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: batch_prompt_id.clone(),
                run: Some(run_id.clone()),
                now: now + 20,
            })
            .expect("mixed batch continues waiting task");
        let trust_card = crate::session::RuntimeInteraction::new(
            "trust-before-restart-mixed",
            recipient_id.clone(),
            RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Trust this Claude Code workspace?".into()),
            "Trust folder?",
            vec![crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Trust workspace",
                "allow",
                None,
            )],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run_id.clone(),
        }));
        let _pending = runtime
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &session_id,
                trust_card,
            )
            .await
            .expect("startup trust card registers");

        runtime
            .close_provider_decisions_for_shutdown()
            .expect("shutdown withdraws startup permission");
        let targets = runtime.durable_restart_recovery_targets();
        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        // The message row MUST be failed and its sender notified with source_lost.
        let final_message = store
            .agent_inbox_event(message.sequence)
            .expect("load message")
            .expect("message exists")
            .0;
        assert_eq!(
            final_message.state, "failed",
            "message row in mixed batch must settle failed: {final_message:?}"
        );
        let sender_inbox = store
            .agent_inbox(&session_id, &sender_id, 0)
            .expect("sender inbox loads");
        assert!(
            sender_inbox.iter().any(|event| {
                event.kind == "source_lost"
                    && event.occurrence_id == format!("undelivered-{}", message.sequence)
                    && event.payload["public_answer"]
                        == DelegateGoneReason::FailedStart.answer(&recipient_id)
            }),
            "sender of failed message in mixed batch must receive source_lost: {sender_inbox:?}"
        );

        // The non-message wake sibling MUST be recovered (`pending`), NOT `failed`.
        let final_wake = store
            .agent_inbox_event(wake.sequence)
            .expect("load wake")
            .expect("wake exists")
            .0;
        assert_eq!(
            final_wake.state, "pending",
            "non-message sibling in mixed batch must be recovered (pending), not failed: {final_wake:?}"
        );
        assert!(is_open(&final_wake));

        let blocked_task = store
            .agent_tasks(Some(&session_id), Some(&recipient_id))
            .expect("tasks load")
            .into_iter()
            .find(|task| task.task_id == parent_task_id)
            .expect("parent task exists");
        assert_eq!(blocked_task.state, ExecutionState::Blocked);
        let steps = runtime
            .owned
            .task_settle_steps(&blocked_task)
            .expect("task_settle_steps computes");
        let expected_ack_hint = format!(
            "chariox.events.ack with sequence {} and handled:true",
            wake.sequence
        );
        assert!(
            steps.iter().any(|step| step.contains(&expected_ack_hint)),
            "task_settle_steps must still include the mixed-batch wake sequence: {steps:?}"
        );

        store
            .agent_lifecycle(Operation::OwnerResponse {
                task: blocked_task.task_id.clone(),
                revision: blocked_task.blocked_revision,
                resume: true,
                initiator: CancelInitiator::Owner,
                now: now + 100,
            })
            .expect("owner resume succeeds");
        store
            .agent_lifecycle(Operation::Ack {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: wake.sequence,
                handled: true,
                now: now + 110,
                reader: None,
            })
            .expect("ack succeeds after resume");
        let resumed_task = store
            .agent_tasks(Some(&session_id), Some(&recipient_id))
            .expect("tasks load")
            .into_iter()
            .find(|task| task.task_id == parent_task_id)
            .expect("parent task exists");
        assert_eq!(
            resumed_task.obligations[0].status, "satisfied",
            "mixed-batch wake obligation must settle to satisfied after owner Resume + Ack: {resumed_task:?}"
        );
    }

    /// Review P1 #2 on #1942: a pending non-message event that bypasses `wake_disposition`'s
    /// `Hold`/`Retire` (such as `after_turn: true`) and whose deterministic transport prompt already
    /// settled as `Blocked` must reconcile to `"expired"` rather than `"failed"`, preserving
    /// `task_settle_steps` and `Operation::Ack` after owner Resume.
    #[tokio::test]
    async fn a_settled_non_message_wake_reconciles_to_expired_instead_of_failed() {
        use crate::durable_state::agent_lifecycle::{
            occurrence, CancelInitiator, ExecutionState, Operation, Outcome,
        };
        use crate::session::DurablePromptDeliveryPhase;

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Dispatching,
                &workspace,
                config,
            );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();

        let source_id = "after-turn-source-746";
        let Outcome::Event(wake) = store
            .agent_lifecycle(Operation::Occur(occurrence(
                &session_id,
                &recipient_id,
                source_id,
                "after-turn-occ-746",
                "source_completed",
                serde_json::json!({
                    "source_id": source_id,
                    "after_turn": true,
                    "success": true,
                }),
            )))
            .expect("non-message wake enters inbox")
        else {
            panic!("wake expected");
        };
        let wake_prompt_id = wake.transport_prompt_id(false);

        // Admit a task under the wake's deterministic transport prompt with a settling obligation
        // on that same source, then block it (as if interrupted by restart).
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: wake_prompt_id.clone(),
                run: Some("old-run-746".into()),
                now,
            })
            .expect("task admits");
        store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: wake_prompt_id.clone(),
                run: Some("old-run-746".into()),
                id: "obl-after-turn-746".into(),
                kind: "delegate".into(),
                resource: Some(source_id.into()),
                now,
            })
            .expect("obligation registers");
        store
            .agent_lifecycle(Operation::SourceOutcome {
                room: session_id.clone(),
                source: source_id.into(),
                occurrence: "after-turn-outcome-746".into(),
                success: true,
                public_answer: Some(serde_json::json!("done")),
                now: now + 5,
            })
            .expect("obligation moves to settling");
        store
            .agent_lifecycle(Operation::BlockInterrupted {
                task: wake_prompt_id.clone(),
                prompt: wake_prompt_id.clone(),
                reason: "interrupted by restart".into(),
            })
            .expect("task blocks");

        runtime
            .deliver_agent_inbox(&session_id, &recipient_id)
            .await
            .expect("deliver_agent_inbox reconciles settled non-message wake");

        let reconciled = store
            .agent_inbox_event(wake.sequence)
            .expect("load wake")
            .expect("wake exists")
            .0;
        assert_eq!(
            reconciled.state, "expired",
            "settled non-message wake must expire rather than fail: {reconciled:?}"
        );

        let blocked_task = store
            .agent_turn_task(&session_id, &recipient_id, &wake_prompt_id)
            .expect("task loads")
            .expect("task exists");
        assert_eq!(blocked_task.state, ExecutionState::Blocked);
        let steps = runtime
            .owned
            .task_settle_steps(&blocked_task)
            .expect("task_settle_steps computes");
        let expected_ack_hint = format!(
            "chariox.events.ack with sequence {} and handled:true",
            wake.sequence
        );
        assert!(
            steps.iter().any(|step| step.contains(&expected_ack_hint)),
            "task_settle_steps must still name expired wake sequence: {steps:?}"
        );

        store
            .agent_lifecycle(Operation::OwnerResponse {
                task: blocked_task.task_id.clone(),
                revision: blocked_task.blocked_revision,
                resume: true,
                initiator: CancelInitiator::Owner,
                now: now + 100,
            })
            .expect("owner resume succeeds");
        store
            .agent_lifecycle(Operation::Ack {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: wake.sequence,
                handled: true,
                now: now + 110,
                reader: None,
            })
            .expect("ack succeeds on expired wake after resume");
        let resumed_task = store
            .agent_turn_task(&session_id, &recipient_id, &wake_prompt_id)
            .expect("task loads")
            .expect("task exists");
        assert_eq!(
            resumed_task.obligations[0].status, "satisfied",
            "expired wake must settle obligation to satisfied after Resume + Ack: {resumed_task:?}"
        );
    }

    /// Row 746 (2nd half): when a cold restart interrupts an idle agent's starting message
    /// before provider submission (phase Accepted, no blocking question), restart recovery
    /// redispatches the turn and settles its inbox event as accepted.
    #[tokio::test]
    async fn a_cold_restart_of_an_accepted_starting_agent_message_redispatches_and_accepts_its_inbox_event(
    ) {
        use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
        use crate::session::DurablePromptDeliveryPhase;

        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let workspace = std::env::current_dir()
            .expect("test workspace should resolve")
            .to_string_lossy()
            .into_owned();
        let (runtime, session_id, recipient_id, _initial_prompt_id) =
            runtime_with_active_prompt_config(
                DurablePromptDeliveryPhase::Accepted,
                &workspace,
                config,
            );
        let store = &runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Event(message) = store
            .agent_lifecycle(Operation::Occur(occurrence(
                &session_id,
                &recipient_id,
                "peer-sender",
                "pong746-accepted-occurrence",
                "message",
                serde_json::json!({
                    "sender_agent_id": "peer-sender",
                    "sender_room_id": session_id,
                    "message": "pong746 please: reply with exactly pong746",
                }),
            )))
            .expect("message should enter recipient inbox")
        else {
            panic!("message event expected");
        };
        let prompt_id = message.transport_prompt_id(false);
        store
            .agent_lifecycle(Operation::Attempt {
                room: session_id.clone(),
                agent: recipient_id.clone(),
                sequence: message.sequence,
                prompt: prompt_id.clone(),
                target: None,
                run: None,
                now,
                work: None,
                through: message.sequence,
            })
            .expect("attempt should be recorded");
        let recipient = runtime
            .owned
            .agent_store
            .get_agent(&recipient_id)
            .expect("recipient");
        let msg_attachment = runtime
            .ensure_agent_message_attachment(&session_id, &recipient)
            .expect("message attachment");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &recipient_id);
        let prompt = crate::session::PromptQueueItem::new(
            &prompt_id,
            &msg_attachment,
            &recipient_id,
            "pong746 please: reply with exactly pong746",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, prompt, false)
            .expect("agent message prompt should start")
        else {
            panic!("agent message prompt should become active");
        };
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &recipient_id)
            .expect("prompt state should mirror");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &recipient_id,
                &prompt_id,
                DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            )
            .expect("delivery phase should mark Accepted");
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: recipient_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now,
            })
            .expect("recipient task should admit");

        let targets = runtime.durable_restart_recovery_targets();
        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(50),
                std::time::Duration::from_millis(1),
            )
            .await;
        assert_eq!(summary.accepted_local_redispatched, 1, "{summary:?}");
        let after = store
            .agent_inbox_event(message.sequence)
            .expect("load event")
            .expect("event exists")
            .0;
        assert!(
            matches!(after.state.as_str(), "accepted" | "acknowledged"),
            "redispatched agent message must settle its inbox event immediately: {after:?}"
        );
    }

    #[tokio::test]
    async fn restart_owner_prompt_retires_failure_cases() {
        {
            eprintln!("case: a_turn_recovery_gives_up_on_ends_failed_as_interrupted_by_restart");
            assert_restart_owner_prompt_retires_failure(false).await;
        }
        {
            eprintln!("case: queued_restart_owner_prompt_retires_failure_after_source_detaches");
            assert_restart_owner_prompt_retires_failure(true).await;
        }
    }

    async fn assert_restart_owner_prompt_retires_failure(detach_source: bool) {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
            crate::session::DurablePromptDeliveryPhase::Accepted,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
        );
        // A provider whose account is not signed in cannot launch.
        runtime
            .owned
            .agent_store
            .update_agent_profile(&agent_id, Some("claude".into()), None, None)
            .expect("agent provider should change");
        runtime
            .outside_part_request(
                "follower",
                true,
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
                &crate::local::LocalDaemonRequest::SubscribeEvents(
                    crate::local::SubscribeEventsRequest {
                        targets: vec![crate::local::EventTarget {
                            kernel: runtime.owned.config_projection.snapshot().daemon_id,
                            session_id: session_id.clone(),
                            agent_id: Some(agent_id.clone()),
                        }],
                        sources: Vec::new(),
                        like: None,
                    },
                ),
            )
            .expect("the follower subscribes");
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .expect("the real admission creates its task before dispatch");
        let targets = runtime.durable_restart_recovery_targets();

        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        runtime.owned.publish_outside_run_states(None);
        runtime
            .outside_store()
            .outside_settled()
            .expect("the follower's state is published");
        let events: Vec<serde_json::Value> = runtime
            .outside_store()
            .outside_list("follower", None, 100)
            .expect("events list")
            .expect("the follower has events")
            .events
            .into_iter()
            .map(|event| serde_json::to_value(event.value).expect("event serializes"))
            .filter(|value| value["type"] == "agent" && value["value"]["run_state"].is_string())
            .map(|value| value["value"].clone())
            .collect();
        let ended = events.last().expect("the follower hears the turn end");
        assert_eq!(ended["run_state"], "error", "{ended}");
        assert_eq!(
            ended["outcome"]["kind"], "interrupted_by_restart",
            "{ended}"
        );
        assert_eq!(ended["outcome"]["retryable"], true, "{ended}");
        assert!(
            ended["outcome"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("could not be restored")),
            "{ended}"
        );
        assert_eq!(ended["prompt_id"], prompt_id.as_str(), "{ended}");
        assert_eq!(ended["turn_id"], prompt_id.as_str(), "{ended}");
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .expect("history loads")
            .expect("the turn has settlement history");
        assert_eq!(
            settlement.metadata["prompt_settlement_status"], "failed",
            "an interrupted turn is not a cancelled one"
        );
        assert_eq!(
            settlement.metadata["turn_outcome"]["kind"],
            "interrupted_by_restart"
        );
        let turn = runtime
            .owned
            .completed_git_turn_snapshots
            .latest_projection_for_agent(&session_id, &agent_id)
            .expect("the turn is in the state");
        assert_eq!(
            serde_json::to_value(turn).expect("turn serializes")["outcome"]["kind"],
            "interrupted_by_restart"
        );

        // A later owner prompt replaces this failed attempt; its owner decision must
        // not keep the agent blocked after the new turn completes or is stopped.
        let old_task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == prompt_id)
            .unwrap();
        runtime
            .ensure_task_owner_interaction(old_task.clone())
            .await
            .unwrap();
        // An attempt interrupted before it, which later turns have already moved past, is stranded
        // the same way: it is not the latest turn, so only a rule over all of the agent's tasks finds it.
        let stranded = {
            let store = &runtime.owned.durable_state_store;
            let task = format!("{prompt_id}-stranded");
            store
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: session_id.clone(),
                    agent: agent_id.clone(),
                    prompt: task.clone(),
                    run: None,
                    now: 1,
                })
                .unwrap();
            let crate::durable_state::agent_lifecycle::Outcome::Task(blocked) = store
                .agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::BlockInterrupted {
                        task: task.clone(),
                        prompt: task,
                        reason: "Interrupted before it finished.".into(),
                    },
                )
                .unwrap()
            else {
                panic!()
            };
            blocked
        };
        runtime
            .ensure_task_owner_interaction(stranded.clone())
            .await
            .unwrap();
        let attachment = runtime
            .with_app_side_effect(|app| {
                KernelSessionService::new(app).attach(AttachRequest::new(
                    &session_id,
                    "owner-continue",
                    ClientCapabilityLevel::FullTerminal,
                ))
            })
            .await
            .unwrap();
        runtime
            .owned
            .agent_store
            .update_agent_profile(&agent_id, Some("dev-stub".into()), None, None)
            .unwrap();
        let run = runtime
            .with_app_side_effect(|app| {
                let run = app.launch_provider(
                    LaunchProviderRequest::new(
                        &session_id,
                        "dev-stub",
                        "dev-stub",
                        "default",
                        "sonnet",
                    )
                    .with_agent_id(&agent_id),
                )?;
                app.update_provider_run_projection(run.clone());
                Ok::<_, DaemonError>(run)
            })
            .await
            .unwrap();
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "owner-continue",
                attachment.id(),
                &agent_id,
                "Continue",
                PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: true,
        };
        prepared
            .prepare_task_prompt_identity(|| "owner-continue".into())
            .unwrap();
        let started = runtime.submit_prepared_prompt(prepared).await.unwrap();
        assert!(matches!(
            started.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ));
        // The interrupted attempt is status on the row, not a card, until the turn replaces it.
        assert!(started
            .session
            .active_interactions()
            .iter()
            .all(|interaction| !interaction.id().starts_with("work-blocked-")));
        assert!(
            runtime
                .owned
                .blocked_task_for_command(&session_id, &agent_id)
                .unwrap()
                .is_some(),
            "the owner can still settle the interrupted attempt before the turn replaces it"
        );
        if detach_source {
            runtime
                .with_app_side_effect(|app| {
                    KernelSessionService::new(app).attach(AttachRequest::new(
                        &session_id,
                        "owner-observer",
                        ClientCapabilityLevel::FullTerminal,
                    ))
                })
                .await
                .expect("a second terminal keeps the provider active");
            runtime
                .with_app_side_effect(|app| KernelSessionService::new(app).detach(attachment.id()))
                .await
                .expect("the submitting terminal detaches before provider readiness");
            assert!(runtime
                .owned
                .attachment_store
                .get_attachment(attachment.id())
                .is_err());
        }
        let dispatch = runtime
            .owned
            .advance_next_queued_prompt_dispatch(&session_id, &agent_id, run.id())
            .unwrap()
            .expect("the queued owner turn promotes when the provider is ready");
        assert!(runtime
            .enqueue_prompt_dispatch_with_acceptance(&dispatch)
            .await
            .unwrap());
        let retired = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == old_task.task_id)
            .unwrap();
        assert_eq!(
            retired.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
            "a superseded restart attempt must not keep the agent blocked"
        );
        let older = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == stranded.task_id)
            .unwrap();
        assert_eq!(
            older.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
            "an older interrupted attempt is superseded by the agent's later turn too"
        );
        assert!(!runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|interaction| interaction
                .id()
                .starts_with(&format!("work-blocked-{}-", stranded.task_id))));
        assert!(!runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|interaction| interaction
                .id()
                .starts_with(&format!("work-blocked-{}-", old_task.task_id))));
    }

    #[tokio::test]
    async fn restart_recovery_ends_a_turn_no_provider_session_identifies() {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let (runtime, session_id, agent_id, prompt_id) = runtime_with_active_prompt_config(
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            std::env::current_dir()
                .expect("test workspace should resolve")
                .to_string_lossy()
                .as_ref(),
            config,
        );
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                owner: "local".into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt_id.clone(),
                run: None,
                now: 1,
            })
            .expect("task should begin");
        // The turn may have reached its provider, but nothing names a session to resume.
        runtime
            .owned
            .agent_store
            .update_agent_profile(&agent_id, Some("claude".into()), None, None)
            .expect("agent provider should change");
        let targets = runtime.durable_restart_recovery_targets();

        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        assert_eq!(
            summary.unrecoverable_local_prompts_cancelled, 1,
            "{summary:?}"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none_or(|prompt| prompt.id() != prompt_id),
            "a turn that stays unidentified must not stay active with no provider run"
        );
        let task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .expect("tasks should load")
            .into_iter()
            .find(|task| task.prompt_id == prompt_id)
            .expect("task should exist");
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
            "the holder must see the definitive outcome: {task:?}"
        );
        assert!(
            task.reason.contains("could not be resumed"),
            "{}",
            task.reason
        );
    }

    /// A turn recovery keeps (its provider has no transcript to identify it by)
    /// but no provider run takes over is not left showing as running: once
    /// recovery is done it ends as interrupted with its reason, so the prompts
    /// queued behind it can start.
    #[tokio::test]
    async fn restart_recovery_ends_a_kept_turn_that_no_provider_run_took_over() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
        runtime
            .owned
            .agent_store
            .update_agent_profile(&agent_id, Some("unobserved-harness".into()), None, None)
            .expect("agent provider should change");
        // After a cold restart no provider process of the old kernel runs.
        if let Some(run) = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
        {
            runtime
                .owned
                .provider_store
                .terminate_run_provider_only(&session_id, run.id())
                .expect("the old run should end");
        }
        let targets = runtime.durable_restart_recovery_targets();

        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(1),
            )
            .await;

        assert_eq!(summary.uncertain_local_prompts_preserved, 1, "{summary:?}");
        assert_eq!(
            summary.unrecoverable_local_prompts_cancelled, 1,
            "{summary:?}"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none_or(|prompt| prompt.id() != prompt_id),
            "a turn no provider run took over must not stay active"
        );
    }

    #[tokio::test]
    async fn uncertain_dev_stub_prompt_is_redispatched_after_restart() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.accepted_local_redispatched, 0);
        assert_eq!(summary.uncertain_original_redispatched, 1);
        assert_eq!(summary.uncertain_local_prompts_preserved, 0);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("redispatched prompt should remain active");
        assert_eq!(prompt.id(), prompt_id);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
    }

    #[tokio::test]
    async fn uncertain_remote_workflow_prompt_is_reconciled_before_orphan_finalization() {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "workspace-uncertain-workflow-restart",
                "worktree-uncertain-workflow-restart",
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "uncertain-workflow-restart-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-orphaned-workflow".to_string(),
                    worker_machine_id: "machine-orphaned-workflow".to_string(),
                    execution_lease_id: "lease-orphaned-workflow".to_string(),
                    leased_agent_id: "leased-orphaned-workflow".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to the remote worker");

        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let started = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: PromptQueueItem::new(
                    "uncertain-orphaned-workflow",
                    attachment.id(),
                    agent.id(),
                    "prompt that may have been accepted by the worker",
                    PromptStatus::Queued,
                )
                .with_workflow_context("missing-workflow-run", "missing-workflow-node"),
                force_queue: false,
                refresh_projection: true,
            })
            .expect("remote prompt should be accepted")
            .expect("remote binding should produce a dispatch");
        let dispatch = started
            .remote_dispatch
            .expect("remote dispatch should exist");
        runtime
            .owned
            .mark_active_prompt_delivery(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("dispatching phase should be durable before send");
        let queued_submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: PromptQueueItem::new(
                    "queued-after-uncertain-orphaned-workflow",
                    attachment.id(),
                    agent.id(),
                    "successor must stay queued",
                    PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: true,
            })
            .expect("successor should remain queued");

        let targets = BTreeSet::from([(
            session.id().to_string(),
            agent.id().to_string(),
            dispatch.prompt_id.clone(),
        )]);
        let summary = runtime
            .recover_durable_runtime_after_restart_targets(&targets, &BTreeSet::new())
            .await;

        assert_eq!(summary.remote_reconciliations_started, 1);
        assert_eq!(summary.orphaned_workflow_prompts_finalized, 0);
        assert_eq!(summary.failed_reconciliations, 0);
        let session_after = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available");
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session_after, agent.id());
        let active = active.expect("the uncertain prompt should stay active");
        assert_eq!(active.id(), dispatch.prompt_id);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        );
        assert!(active.durable_delivery_reconciliation_pending());
        assert_eq!(queued.len(), 1, "successor must not be promoted");
        let crate::session::PromptSubmissionOutcome::Queued {
            prompt: expected_queued,
        } = queued_submission
            .expect("remote binding should produce queued admission")
            .outcome
        else {
            panic!("successor should queue");
        };
        assert_eq!(queued[0].id(), expected_queued.id());
        assert_eq!(queued[0].prompt(), "successor must stay queued");
    }

    #[tokio::test]
    async fn cancelling_local_prompt_is_finalized_instead_of_resumed_after_restart() {
        let (runtime, session_id, agent_id, _prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Delivered);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &agent_id)
            .expect("prompt should begin cancelling");
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &agent_id)
            .expect("cancelling state should persist");

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.cancelled_local_prompts_finalized, 1);
        assert_eq!(summary.provider_continuations_dispatched, 0);
        assert_eq!(summary.failed_reconciliations, 0);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "cancelled prompt must not be resumed after restart"
        );
    }

    #[tokio::test]
    async fn failed_delivery_intent_recovers_after_fresh_bootstrap_without_provider_run() {
        let config = DaemonConfig::for_tests();
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let (session_id, agent_id, provider_run_id, prompt_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.to_string_lossy(),
                    worktree.to_string_lossy(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-fresh-bootstrap-failed-delivery",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let updated_agent = app
                .agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    "codex",
                    Some("gpt-5.5".to_string()),
                    None,
                    Some("default".to_string()),
                    crate::provider::ProviderResumeState::from_codex_thread_id(
                        "codex-thread-failed-before-restart",
                    ),
                )
                .expect("failed resume should seed");
            app.durable_state_store()
                .append_event(
                    "agent.runtime_profile_updated",
                    Some(updated_agent.id().to_string()),
                    serde_json::json!({
                        "agent": &updated_agent,
                        "reason": "test_failed_delivery_resume_seeded",
                    }),
                )
                .expect("failed resume should persist");
            let request =
                LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5.5")
                    .with_agent_id(agent.id())
                    .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
                        "codex-thread-failed-before-restart",
                    ));
            let mut provider_run = crate::provider::RuntimeProviderRun::new(
                "provider-run-failed-before-restart",
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::External,
                    process_label: "test-codex".to_string(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: Default::default(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: Some("test-codex-runtime".to_string()),
                },
            );
            provider_run.mark_running();
            app.providers_mut()
                .insert_run_for_test(provider_run.clone());
            app.sessions_mut()
                .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
                .expect("failed run should be active");
            app.update_provider_run_projection(provider_run.clone());
            let prompt = PromptQueueItem::new(
                "prompt-failed-before-restart",
                attachment.id(),
                agent.id(),
                "do not replay this failed delivery",
                PromptStatus::Queued,
            );
            let prompt = match app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should start")
            {
                crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
                crate::session::PromptSubmissionOutcome::Queued { .. } => {
                    panic!("prompt should start immediately")
                }
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(provider_run.id().to_string()),
                Some("codex-thread-failed-before-restart".to_string()),
            )
            .expect("dispatch identity should persist");
            let session_id = session.id().to_string();
            let agent_id = agent.id().to_string();
            let provider_run_id = provider_run.id().to_string();
            let prompt_id = prompt.id().to_string();
            let app = Arc::new(Mutex::new(app));
            let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                app,
                crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
            );
            let runtime = router.runtime_state();
            let active_status = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should remain available")
                .active_prompt_for_agent(&agent_id)
                .expect("prompt should remain active")
                .status();
            runtime
                .owned
                .compare_and_mark_active_prompt_delivery_failure(
                    &session_id,
                    &agent_id,
                    &prompt_id,
                    &provider_run_id,
                    "codex-thread-failed-before-restart",
                    (active_status, PromptStatus::Cancelling),
                    "Provider prompt dispatch failed: no rollout found",
                )
                .expect("failure intent should persist")
                .expect("failure intent should match");
            (session_id, agent_id, provider_run_id, prompt_id)
        };

        let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
        assert!(
            app.providers().get_run(&provider_run_id).is_err(),
            "process-local provider runs must not survive a fresh bootstrap",
        );
        assert_eq!(
            app.sessions()
                .get_session(&session_id)
                .expect("session should restore")
                .active_provider_run_id(),
            None,
        );
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let restored_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should restore");
        let restored_prompt = restored_session
            .active_prompt_for_agent(&agent_id)
            .expect("failure intent should restore")
            .clone();
        assert_eq!(restored_prompt.id(), prompt_id);
        assert_eq!(restored_prompt.status(), PromptStatus::Cancelling);
        assert!(restored_prompt.durable_delivery_failure_pending());
        assert_eq!(
            restored_prompt.delivery_failure_reason(),
            Some("Provider prompt dispatch failed: no rollout found"),
            "the kernel's failure reason survives the restart"
        );

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.failed_reconciliations, 0);
        assert_eq!(summary.cancelled_local_prompts_finalized, 1);
        assert!(runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available")
            .active_prompt_for_agent(&agent_id)
            .is_none(),);
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .provider_resume_state()
                .codex_thread_id(),
            None,
        );
    }

    async fn assert_restart_prefers_durable_agent_session_over_prompt_session(
        delivery_phase: crate::session::DurablePromptDeliveryPhase,
        persist_provider_run_id: bool,
    ) {
        let config = DaemonConfig::for_tests();
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let (session_id, agent_id, prompt_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("first daemon should boot");
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.to_string_lossy(),
                    worktree.to_string_lossy(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-structured-ack-crash-prefix",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let updated_agent = app
                .agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    "codex",
                    Some("gpt-5.5".to_string()),
                    None,
                    Some("default".to_string()),
                    crate::provider::ProviderResumeState::from_codex_thread_id(
                        "codex-thread-acknowledged-s2",
                    ),
                )
                .expect("acknowledged resume should seed");
            app.durable_state_store()
                .append_event(
                    "agent.runtime_profile_updated",
                    Some(updated_agent.id().to_string()),
                    serde_json::json!({
                        "agent": &updated_agent,
                        "reason": "test_structured_ack_crash_prefix",
                    }),
                )
                .expect("acknowledged resume should persist");
            let mut prompt = PromptQueueItem::new(
                "prompt-structured-ack-crash-prefix",
                attachment.id(),
                agent.id(),
                "continue the acknowledged provider session",
                PromptStatus::Queued,
            );
            let recovery_operation_id = prompt.begin_durable_recovery_operation();
            assert!(prompt.mark_durable_recovery_phase(
                &recovery_operation_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
            ));
            let prompt = match app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should start")
            {
                crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
                crate::session::PromptSubmissionOutcome::Queued { .. } => {
                    panic!("prompt should start immediately")
                }
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                delivery_phase,
                persist_provider_run_id
                    .then(|| "provider-run-structured-ack-crash-prefix".to_string()),
                Some("codex-thread-dispatch-s1".to_string()),
            )
            .expect("dispatch identity should persist");
            (
                session.id().to_string(),
                agent.id().to_string(),
                prompt.id().to_string(),
            )
        };

        let app = DaemonApp::bootstrap(config).expect("second daemon should boot");
        let restored_agent = app
            .agents()
            .get_agent(&agent_id)
            .expect("agent should restore");
        assert_eq!(
            restored_agent.provider_resume_state().codex_thread_id(),
            Some("codex-thread-acknowledged-s2"),
        );
        let restored_session = app
            .sessions()
            .get_session(&session_id)
            .expect("session should restore");
        assert_eq!(
            restored_session
                .active_prompt_for_agent(&agent_id)
                .expect("prompt should restore")
                .durable_delivery_provider_session_id(),
            Some("codex-thread-dispatch-s1"),
        );
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        // The prompt's recovery operation is in flight in this kernel life: recovery must wait for
        // it and reconcile only the session identity.
        runtime
            .restart_recovery_dispatched
            .lock()
            .expect("recovery dispatches should lock")
            .insert("chariox-recovery:prompt-structured-ack-crash-prefix:1".to_string());

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.failed_reconciliations, 0);
        if persist_provider_run_id {
            assert_eq!(summary.provider_continuations_in_flight, 1);
            assert_eq!(summary.transcript_recovery_pending, 0);
        } else {
            assert_eq!(summary.transcript_recovery_pending, 1);
        }
        let restored_agent = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available");
        assert_eq!(
            restored_agent.provider_resume_state().codex_thread_id(),
            Some("codex-thread-acknowledged-s2"),
            "restart recovery must not downgrade the durable acknowledgement to dispatch S1",
        );
        let restored_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let restored_prompt = restored_session
            .active_prompt_for_agent(&agent_id)
            .expect("uncertain prompt should remain active");
        assert_eq!(restored_prompt.id(), prompt_id);
        assert_eq!(
            restored_prompt.durable_delivery_provider_session_id(),
            if persist_provider_run_id {
                Some("codex-thread-acknowledged-s2")
            } else {
                Some("codex-thread-dispatch-s1")
            },
            "the prompt may converge only when its durable provider run identifies the delivery",
        );
        assert_eq!(
            restored_prompt.durable_delivery_phase(),
            Some(delivery_phase),
            "reconciling the session identity must preserve the established delivery phase",
        );
    }

    #[tokio::test]
    async fn restart_prefers_durable_agent_session_over_prompt_session_cases() {
        {
            eprintln!(
                "case: structured_ack_restart_prefers_durable_agent_session_over_dispatch_session"
            );
            assert_restart_prefers_durable_agent_session_over_prompt_session(
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                true,
            )
            .await;
        }
        {
            eprintln!(
                "case: structured_output_restart_updates_delivered_prompt_to_durable_agent_session"
            );
            assert_restart_prefers_durable_agent_session_over_prompt_session(
                crate::session::DurablePromptDeliveryPhase::Delivered,
                true,
            )
            .await;
        }
        {
            eprintln!("case: restart_session_mismatch_without_a_provider_run_remains_pending");
            assert_restart_prefers_durable_agent_session_over_prompt_session(
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                false,
            )
            .await;
        }
    }

    #[tokio::test]
    async fn restart_recovery_preserves_superseding_resume_as_uncertain_delivery() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let mut app = crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
            .expect("daemon should boot");
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                worktree.to_string_lossy(),
                worktree.to_string_lossy(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-restart-superseded-resume",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let updated_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "codex",
                Some("current-model".to_string()),
                None,
                Some("default".to_string()),
                crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-current"),
            )
            .expect("superseding resume should update");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(updated_agent.id().to_string()),
                serde_json::json!({
                    "agent": &updated_agent,
                    "reason": "test_superseding_resume_seeded",
                }),
            )
            .expect("superseding resume should persist");
        let request =
            LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5.5")
                .with_agent_id(agent.id())
                .with_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-current",
                ));
        let mut provider_run = crate::provider::RuntimeProviderRun::new(
            "provider-run-restart-superseded-resume",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "test-codex".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-codex-runtime".to_string()),
            },
        );
        provider_run.mark_running();
        app.providers_mut()
            .insert_run_for_test(provider_run.clone());
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
            .expect("failed provider run should be active");
        app.update_provider_run_projection(provider_run.clone());
        let prompt = PromptQueueItem::new(
            "prompt-restart-superseded-resume",
            attachment.id(),
            agent.id(),
            "recover without replaying this prompt",
            PromptStatus::Queued,
        );
        let prompt = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("prompt should start immediately")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(provider_run.id().to_string()),
            Some("codex-thread-failed".to_string()),
        )
        .expect("dispatch identity should persist");
        let app = Arc::new(Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("session should remain available"),
                agent.id(),
            )
            .expect("prompt should remain active");
        runtime
            .owned
            .compare_and_mark_active_prompt_delivery_failure(
                session.id(),
                agent.id(),
                active.id(),
                provider_run.id(),
                "codex-thread-failed",
                (active.status(), PromptStatus::Cancelling),
                "Provider prompt dispatch failed: no rollout found",
            )
            .expect("failure intent should persist")
            .expect("failure intent should match the active prompt");

        let summary = runtime.recover_durable_runtime_after_restart().await;

        assert_eq!(summary.failed_reconciliations, 0);
        assert_eq!(summary.cancelled_local_prompts_finalized, 0);
        assert_eq!(summary.uncertain_local_prompts_preserved, 0);
        assert_eq!(summary.provider_continuations_dispatched, 1);
        let session_state = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_state, agent.id())
            .expect("uncertain prompt should remain active");
        assert_eq!(prompt.status(), PromptStatus::Dispatching);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        );
        assert_eq!(
            prompt.durable_delivery_provider_session_id(),
            Some("codex-thread-current"),
        );
        assert!(!prompt.durable_delivery_failure_pending());
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("superseded provider run should remain recoverable")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
    }

    /// A fixture process that is ended and reaped when the test ends, even on a failed assertion.
    #[cfg(target_os = "linux")]
    struct FixtureProcess(std::process::Child);

    #[cfg(target_os = "linux")]
    impl FixtureProcess {
        fn sleeping(owner: Option<&str>) -> Self {
            let mut command = crate::process_spawn::command("sleep");
            command.arg("300");
            if let Some(owner) = owner {
                command.env(crate::provider::process_owner::OWNER_ENV, owner);
            }
            Self(command.spawn().expect("fixture process should start"))
        }

        fn id(&self) -> u32 {
            self.0.id()
        }

        fn exited_within(&mut self, timeout: std::time::Duration) -> bool {
            let started = std::time::Instant::now();
            while started.elapsed() < timeout {
                if self
                    .0
                    .try_wait()
                    .expect("fixture process should poll")
                    .is_some()
                {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for FixtureProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    // Recovery ends a dead kernel's leftovers only where `dead_kernel_leftovers` can find them.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn restart_recovery_ends_only_the_processes_a_dead_kernel_launched() {
        crate::test_support::isolated_env_test!();
        let mut dead_kernel = FixtureProcess::sleeping(None);
        let dead_owner = crate::provider::process_owner::marker_for_pid(dead_kernel.id()).unwrap();
        // The interrupted turn's tool process, and a copy from a second tool call of the same run.
        let mut tool = FixtureProcess::sleeping(Some(&dead_owner));
        let mut second_tool = FixtureProcess::sleeping(Some(&dead_owner));
        dead_kernel.0.kill().unwrap();
        dead_kernel.0.wait().unwrap();
        // Another kernel that is still alive, and a tool process it launched.
        let live_kernel = FixtureProcess::sleeping(None);
        let mut live_kernel_tool = FixtureProcess::sleeping(
            crate::provider::process_owner::marker_for_pid(live_kernel.id()).as_deref(),
        );
        // A process no kernel launched, and one this kernel launched in this life.
        let mut unrelated = FixtureProcess::sleeping(None);
        let mut own_tool =
            FixtureProcess::sleeping(crate::provider::process_owner::current_marker().as_deref());
        let (runtime, _session_id, _agent_id, _prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Accepted);
        let targets = runtime.durable_restart_recovery_targets();

        runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_secs(5),
                std::time::Duration::from_millis(1),
            )
            .await;

        let gone = std::time::Duration::from_secs(5);
        assert!(
            tool.exited_within(gone),
            "the dead kernel's tool process must be ended"
        );
        assert!(
            second_tool.exited_within(gone),
            "every process of the dead kernel must be ended"
        );
        let survives = std::time::Duration::from_millis(300);
        assert!(
            !live_kernel_tool.exited_within(survives),
            "a live kernel's process survives"
        );
        assert!(
            !unrelated.exited_within(survives),
            "an unrelated process survives"
        );
        assert!(
            !own_tool.exited_within(survives),
            "this kernel's own process survives"
        );
    }

    /// One life of a kernel: boot from the durable state, give the agent the provider run a
    /// restored kernel would have started for it, and run one restart recovery pass.
    async fn restart_and_recover_once(
        config: &DaemonConfig,
        adapter: &str,
        session_id: &str,
        agent_id: &str,
        resume_session_id: &str,
        life: usize,
    ) -> (
        crate::runtime::router::CommandRouter,
        KernelRuntimeState,
        DurableRestartRecoverySummary,
    ) {
        let mut app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
        insert_running_test_provider_run(
            &mut app,
            adapter,
            session_id,
            agent_id,
            &format!("provider-run-life-{life}"),
            resume_session_id,
        );
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let targets = runtime.durable_restart_recovery_targets();
        let summary = runtime
            .drive_durable_restart_recovery(
                &targets,
                &BTreeSet::new(),
                std::time::Duration::from_secs(20),
                std::time::Duration::from_millis(1),
            )
            .await;
        (router, runtime, summary)
    }

    /// The restarted kernel holds a running provider run for the agent that resumes its session.
    fn insert_running_test_provider_run(
        app: &mut DaemonApp,
        adapter: &str,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        resume_session_id: &str,
    ) {
        let session = app
            .sessions()
            .get_session(session_id)
            .expect("session should restore");
        let agent = app
            .agents()
            .get_agent(agent_id)
            .expect("agent should restore");
        let request = LaunchProviderRequest::new(
            session.id(),
            adapter,
            adapter,
            "default",
            agent.model().unwrap_or("default"),
        )
        .with_agent_id(agent.id())
        .with_resume_state(agent.provider_resume_state().clone());
        let mut provider_run = crate::provider::RuntimeProviderRun::new(
            provider_run_id.to_string(),
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: format!("test-{adapter}"),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some(format!("test-{adapter}-runtime")),
            },
        );
        provider_run.set_provider_session_id(Some(resume_session_id.to_string()));
        provider_run.mark_running();
        app.providers_mut()
            .insert_run_for_test(provider_run.clone());
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
            .expect("restored provider run should be active");
        app.update_provider_run_projection(provider_run);
    }

    /// `provider_output_seen`: the resumed provider produced output before the next restart,
    /// which settles the continuation as Delivered; otherwise it was still Dispatching.
    async fn a_resumed_turn_is_resumed_again_on_every_restart(
        adapter: &str,
        resume_state: crate::provider::ProviderResumeState,
        resume_session_id: &str,
        provider_output_seen: bool,
    ) {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let config = DaemonConfig::for_tests();
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let (session_id, agent_id, prompt_id) = {
            let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
                .expect("daemon should boot");
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.to_string_lossy(),
                    worktree.to_string_lossy(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-resumed-again",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let updated_agent = app
                .agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    adapter,
                    Some("test-model".to_string()),
                    None,
                    Some("default".to_string()),
                    resume_state,
                )
                .expect("resume state should seed");
            app.durable_state_store()
                .append_event(
                    "agent.runtime_profile_updated",
                    Some(updated_agent.id().to_string()),
                    serde_json::json!({
                        "agent": &updated_agent,
                        "reason": "test_resumed_again",
                    }),
                )
                .expect("resume state should persist");
            let prompt = PromptQueueItem::new(
                "prompt-resumed-again",
                attachment.id(),
                agent.id(),
                "build the whole thing, one commit at a time",
                PromptStatus::Queued,
            );
            let prompt = match app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should start")
            {
                crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
                crate::session::PromptSubmissionOutcome::Queued { .. } => {
                    panic!("prompt should start immediately")
                }
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("provider-run-life-0".to_string()),
                Some(resume_session_id.to_string()),
            )
            .expect("delivery should persist");
            (
                session.id().to_string(),
                agent.id().to_string(),
                prompt.id().to_string(),
            )
        };

        for life in 1..=3 {
            let (router, runtime, summary) = restart_and_recover_once(
                &config,
                adapter,
                &session_id,
                &agent_id,
                resume_session_id,
                life,
            )
            .await;

            assert_eq!(
                summary.failed_reconciliations, 0,
                "restart {life}: {summary:?}"
            );
            assert_eq!(
                summary.transcript_recovery_pending, 0,
                "restart {life} must resume the turn, not wait for a transcript: {summary:?}"
            );
            assert_eq!(
                summary.provider_continuations_dispatched
                    + summary.provider_continuations_in_flight,
                1,
                "restart {life}: {summary:?}"
            );
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should restore");
            let prompt = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .expect("the turn must still be active");
            assert_eq!(prompt.id(), prompt_id);
            let run_id = format!("provider-run-life-{life}");
            assert_eq!(
                prompt.durable_delivery_provider_run_id(),
                Some(run_id.as_str()),
                "restart {life}: the resumed process must be the prompt's durable delivery",
            );
            assert_eq!(
                runtime
                    .owned
                    .provider_store
                    .get_run(&run_id)
                    .expect("the prompt's provider run must exist")
                    .state(),
                crate::provider::ProviderRunState::Running,
                "restart {life}: an active turn must be held by a live provider run",
            );
            assert_eq!(
                prompt.durable_recovery_operation_id(),
                Some(format!("chariox-recovery:{prompt_id}:{life}").as_str()),
            );

            // One continuation per kernel life: a later pass waits for it, it does not start a
            // second beside it.
            let again = runtime.recover_durable_runtime_after_restart().await;
            assert_eq!(
                again.provider_continuations_dispatched, 0,
                "restart {life}: {again:?}"
            );
            assert_eq!(
                again.provider_continuations_in_flight, 1,
                "restart {life}: {again:?}"
            );
            assert_eq!(
                again.transcript_recovery_pending, 0,
                "restart {life}: {again:?}"
            );
            if provider_output_seen {
                let operation_id = format!("chariox-recovery:{prompt_id}:{life}");
                runtime
                    .owned
                    .mark_active_prompt_recovery_phase(
                        &session_id,
                        &agent_id,
                        &prompt_id,
                        &operation_id,
                        crate::session::DurablePromptDeliveryPhase::Delivered,
                    )
                    .expect("provider output settles the continuation");
            }
            // The kernel stops here; the next life boots over the same durable state.
            drop(runtime);
            drop(router);
        }
    }

    /// What the old kernel left of a turn when it stopped.
    #[derive(Clone, Copy, PartialEq)]
    enum StoppedTurn {
        /// The provider had ended it and the history holds the whole answer.
        Finished,
        /// The provider had ended it, but the history misses the end of the answer.
        AnswerCutShort,
        /// The answer is there and a command still ran in the background.
        BackgroundCommandRuns,
        /// The provider had not reported the end.
        StillWorking,
        /// Claude Code wrote that the sign-in expired in place of an answer.
        SignInExpired,
    }

    const FINISHED_ANSWER: &str = "All three files are written.\n\nThe tests pass.";
    const SIGN_IN_EXPIRED: &str = "Login expired · Please run /login";

    /// The provider's own record of one turn, in the shape Claude Code and Codex write it.
    fn write_provider_record(
        provider: &str,
        root: &std::path::Path,
        provider_session_id: &str,
        worktree: &str,
        prompt: &str,
        left: StoppedTurn,
    ) {
        let ended = left != StoppedTurn::StillWorking;
        let now = chrono::Utc::now();
        let at = |ms: i64| {
            (now + chrono::Duration::milliseconds(ms))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        };
        let (folder, lines) = if provider == "claude" {
            let stop_reason = if ended { "end_turn" } else { "tool_use" };
            let mut answer = serde_json::json!({"type": "assistant", "uuid": "a-1",
                "sessionId": provider_session_id, "cwd": worktree, "timestamp": at(2),
                "message": {"role": "assistant", "stop_reason": stop_reason,
                    "content": [{"type": "text", "text": FINISHED_ANSWER}]}});
            if left == StoppedTurn::SignInExpired {
                answer["isApiErrorMessage"] = true.into();
                answer["error"] = "authentication_failed".into();
                answer["message"]["model"] = "<synthetic>".into();
                answer["message"]["stop_reason"] = "stop_sequence".into();
                answer["message"]["content"][0]["text"] = SIGN_IN_EXPIRED.into();
            }
            (
                root.join("projects/-work"),
                vec![
                    serde_json::json!({"type": "user", "uuid": "u-1", "sessionId": provider_session_id,
                        "cwd": worktree, "timestamp": at(1),
                        "message": {"role": "user", "content": [{"type": "text", "text": prompt}]}}),
                    answer,
                    serde_json::json!({"type": "last-prompt", "sessionId": provider_session_id,
                        "timestamp": at(3)}),
                ],
            )
        } else {
            let mut lines = vec![
                serde_json::json!({"type": "session_meta", "timestamp": at(0),
                    "payload": {"id": provider_session_id, "cwd": worktree}}),
                serde_json::json!({"type": "event_msg", "timestamp": at(1),
                    "payload": {"type": "user_message", "message": prompt}}),
                serde_json::json!({"type": "event_msg", "timestamp": at(2),
                    "payload": {"type": "agent_message", "message": FINISHED_ANSWER}}),
                serde_json::json!({"type": "event_msg", "timestamp": at(2),
                    "payload": {"type": "item_completed", "turn_id": "turn-1"}}),
                serde_json::json!({"type": "response_item", "timestamp": at(2),
                    "payload": {"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": FINISHED_ANSWER}]}}),
                serde_json::json!({"type": "event_msg", "timestamp": at(3),
                    "payload": {"type": "token_count", "info": {}}}),
            ];
            if ended {
                lines.push(serde_json::json!({"type": "event_msg", "timestamp": at(4),
                    "payload": {"type": "task_complete", "turn_id": "turn-1",
                        "last_agent_message": FINISHED_ANSWER}}));
            }
            (root.join("sessions"), lines)
        };
        std::fs::create_dir_all(&folder).unwrap();
        let text = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        std::fs::write(folder.join(format!("{provider_session_id}.jsonl")), text).unwrap();
    }

    /// The kernel stops after the provider answered but before the turn's end is stored. The next
    /// kernel asks the agent to go on only when the turn had not finished.
    async fn a_turn_stopped_at_its_end(provider: &str, left: StoppedTurn) {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let worktree = worktree.to_string_lossy();
        let request = "write the three files and test them";
        let provider_session_id = format!("{provider}-session-1644");
        let run_id = "provider-run-life-0";
        let (session_id, agent_id, prompt_id) = {
            let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
                .expect("daemon should boot");
            let (session, agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    worktree.as_ref(),
                    worktree.as_ref(),
                ))
                .expect("session should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-stopped-at-its-end",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            // An account of its own: its sessions are not where the provider keeps them by default.
            let registry = app.provider_account_profile_registry().clone();
            let account = registry
                .create_managed(agent.owner_user_id(), provider, "Work")
                .expect("account should create");
            let environment = registry
                .resolve_environment(agent.owner_user_id(), provider, &account.profile_id)
                .expect("account should resolve");
            let root = &environment[if provider == "claude" {
                "CLAUDE_CONFIG_DIR"
            } else {
                "CODEX_HOME"
            }];
            let resume_state = if provider == "claude" {
                crate::provider::ProviderResumeState::from_claude_session_id(&provider_session_id)
            } else {
                crate::provider::ProviderResumeState::from_codex_thread_id(&provider_session_id)
            };
            let updated_agent = app
                .agents_mut()
                .set_agent_runtime_profile_with_account_profile(
                    agent.id(),
                    provider,
                    Some("test-model".to_string()),
                    None,
                    Some(account.profile_id.clone()),
                    resume_state,
                )
                .expect("resume state should seed");
            app.durable_state_store()
                .append_event(
                    "agent.runtime_profile_updated",
                    Some(updated_agent.id().to_string()),
                    serde_json::json!({
                        "agent": &updated_agent,
                        "reason": "test_stopped_at_its_end",
                    }),
                )
                .expect("resume state should persist");
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(
                    session.id(),
                    PromptQueueItem::new(
                        "prompt-stopped-at-its-end",
                        attachment.id(),
                        agent.id(),
                        request,
                        PromptStatus::Queued,
                    ),
                    false,
                )
                .expect("prompt should start")
            else {
                panic!("prompt should start immediately")
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run_id.to_string()),
                Some(provider_session_id.clone()),
            )
            .expect("delivery should persist");

            let mut boundary = crate::history::SessionHistoryEntry::user_prompt(
                session.id(),
                attachment.id(),
                agent.id(),
                request,
            );
            boundary.merge_key = Some(format!("prompt:{}", prompt.id()));
            let mut rows = vec![boundary];
            let shown = match left {
                StoppedTurn::AnswerCutShort => "All three files are written.",
                StoppedTurn::SignInExpired => SIGN_IN_EXPIRED,
                _ => FINISHED_ANSWER,
            };
            let output = |kind, key: &str, text: String| {
                crate::history::SessionHistoryEntry::provider_output(
                    session.id(),
                    run_id,
                    Some(agent.id()),
                    kind,
                    Some(key.to_string()),
                    text,
                )
            };
            if left == StoppedTurn::BackgroundCommandRuns {
                rows.push(output(
                    crate::terminal::TerminalOutputKind::ProviderTool,
                    "tool-1",
                    serde_json::json!({"id": "tool-1", "tool": "bash", "status": "completed",
                        "background": true, "finished_at_ms": null})
                    .to_string(),
                ));
            }
            rows.push(output(
                crate::terminal::TerminalOutputKind::ProviderOutput,
                "answer-1",
                shown.to_string(),
            ));
            for row in &rows {
                app.operational_history_store()
                    .append_transcript(row, Default::default())
                    .expect("history should append");
            }
            write_provider_record(
                provider,
                std::path::Path::new(root),
                &provider_session_id,
                &worktree,
                request,
                left,
            );
            (
                session.id().to_string(),
                agent.id().to_string(),
                prompt.id().to_string(),
            )
        };

        let (_router, runtime, summary) = restart_and_recover_once(
            &config,
            provider,
            &session_id,
            &agent_id,
            &provider_session_id,
            1,
        )
        .await;

        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should restore");
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id);
        if left != StoppedTurn::Finished {
            assert_eq!(
                summary.provider_continuations_dispatched, 1,
                "an unfinished turn goes on: {summary:?}"
            );
            assert!(active.is_some(), "the turn is still active");
            return;
        }
        assert_eq!(
            summary.provider_continuations_dispatched + summary.uncertain_original_redispatched,
            0,
            "the agent was asked for finished work again: {summary:?}"
        );
        assert!(active.is_none(), "the finished turn has ended: {active:?}");
        let settled = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .expect("the settlement should load")
            .expect("the turn's end is in the history");
        assert_eq!(
            settled.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["kind"],
            "completed"
        );
        let task = runtime
            .owned
            .durable_state_store
            .agent_task(&prompt_id)
            .expect("the task should load")
            .expect("the turn has a task");
        assert_ne!(task.state, ExecutionState::Working, "{task:?}");
        assert_ne!(task.state, ExecutionState::Blocked, "{task:?}");
        // A second look finds nothing left to do.
        let again = runtime.recover_durable_runtime_after_restart().await;
        assert_eq!(again.provider_continuations_dispatched, 0, "{again:?}");
    }

    #[tokio::test]
    async fn a_claude_turn_that_finished_before_the_restart_is_not_asked_again() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        a_turn_stopped_at_its_end("claude", StoppedTurn::Finished).await;
    }

    #[tokio::test]
    async fn a_codex_turn_that_finished_before_the_restart_is_not_asked_again() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        a_turn_stopped_at_its_end("codex", StoppedTurn::Finished).await;
    }

    #[tokio::test]
    async fn a_turn_that_had_not_finished_before_the_restart_goes_on() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        for provider in ["claude", "codex"] {
            for left in [
                StoppedTurn::AnswerCutShort,
                StoppedTurn::BackgroundCommandRuns,
                StoppedTurn::StillWorking,
            ] {
                a_turn_stopped_at_its_end(provider, left).await;
            }
        }
        a_turn_stopped_at_its_end("claude", StoppedTurn::SignInExpired).await;
    }

    /// Row 361: after a cold restart every agent's turn resumes at once. No transcript names
    /// these Claude turns, so each waits out its whole transcript scan before its continuation:
    /// agents recovered one after another would start their continuations a scan apart.
    #[tokio::test]
    async fn restart_recovery_resumes_each_agents_turn_without_waiting_on_the_others() {
        crate::test_support::isolated_env_test!();
        let _environment = crate::env_lock::lock();
        let config = DaemonConfig::for_tests();
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let worktree = worktree.to_string_lossy().into_owned();
        let mut turns = Vec::new();
        {
            let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
                .expect("daemon should boot");
            for index in 0..3 {
                let (session, agent) = KernelSessionService::new(&mut app)
                    .create_session(CreateSessionRequest::new(
                        worktree.as_str(),
                        worktree.as_str(),
                    ))
                    .expect("session should create");
                let attachment = KernelSessionService::new(&mut app)
                    .attach(AttachRequest::new(
                        session.id(),
                        format!("attachment-parallel-{index}"),
                        ClientCapabilityLevel::FullTerminal,
                    ))
                    .expect("attachment should attach");
                let resume_session_id = format!("claude-session-{index}");
                let updated_agent = app
                    .agents_mut()
                    .set_agent_runtime_profile_with_account_profile(
                        agent.id(),
                        "claude",
                        Some("test-model".to_string()),
                        None,
                        Some("default".to_string()),
                        crate::provider::ProviderResumeState::from_claude_session_id(
                            &resume_session_id,
                        ),
                    )
                    .expect("resume state should seed");
                app.durable_state_store()
                    .append_event(
                        "agent.runtime_profile_updated",
                        Some(updated_agent.id().to_string()),
                        serde_json::json!({
                            "agent": &updated_agent,
                            "reason": "test_parallel_recovery",
                        }),
                    )
                    .expect("resume state should persist");
                let prompt = PromptQueueItem::new(
                    format!("prompt-parallel-{index}"),
                    attachment.id(),
                    agent.id(),
                    format!("work on part {index}"),
                    PromptStatus::Queued,
                );
                let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                    .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                    .expect("prompt should start")
                else {
                    panic!("prompt should start immediately");
                };
                app.mark_active_prompt_delivery(
                    session.id(),
                    agent.id(),
                    prompt.id(),
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                    Some(format!("provider-run-before-restart-{index}")),
                    Some(resume_session_id.clone()),
                )
                .expect("delivery should persist");
                turns.push((
                    session.id().to_string(),
                    agent.id().to_string(),
                    resume_session_id,
                ));
            }
        }
        let mut app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
        for (index, (session_id, agent_id, resume_session_id)) in turns.iter().enumerate() {
            insert_running_test_provider_run(
                &mut app,
                "claude",
                session_id,
                agent_id,
                &format!("provider-run-restored-{index}"),
                resume_session_id,
            );
        }
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let targets = runtime.durable_restart_recovery_targets();
        assert_eq!(targets.len(), turns.len());
        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move {
                runtime
                    .drive_durable_restart_recovery(
                        &targets,
                        &BTreeSet::new(),
                        std::time::Duration::from_secs(60),
                        std::time::Duration::from_millis(1),
                    )
                    .await
            })
        };
        // When each turn's continuation began.
        let mut continued = vec![None; turns.len()];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while continued.iter().any(Option::is_none) && std::time::Instant::now() < deadline {
            for (index, (session_id, agent_id, _)) in turns.iter().enumerate() {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(session_id)
                    .expect("session should restore");
                let began = runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .is_some_and(|prompt| prompt.durable_recovery_operation_id().is_some());
                if began && continued[index].is_none() {
                    continued[index] = Some(std::time::Instant::now());
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let summary = recovery.await.expect("recovery should finish");
        assert_eq!(
            summary.provider_continuations_dispatched,
            turns.len(),
            "{summary:?}"
        );
        let continued = continued
            .into_iter()
            .map(|at| at.expect("every turn should continue"))
            .collect::<Vec<_>>();
        let first = continued.iter().min().expect("turns");
        let last = continued.iter().max().expect("turns");
        // One transcript scan waits at least two seconds between its attempts.
        assert!(
            *last - *first < std::time::Duration::from_secs(2),
            "the last turn continued {:?} after the first",
            *last - *first
        );
    }

    /// An agent whose turn the provider admitted but never received when the kernel stopped:
    /// after the restart no provider process holds the turn.
    fn admit_turn_lost_by_a_restart(
        app: &mut DaemonApp,
        worktree: &str,
        label: &str,
    ) -> (String, String) {
        let (session, _default_agent) = KernelSessionService::new(app)
            .create_session(CreateSessionRequest::new(
                format!("workspace-{label}"),
                worktree,
            ))
            .expect("session should create");
        let agent = KernelSessionService::new(app)
            .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(worktree))
            .expect("agent should create");
        let attachment = KernelSessionService::new(app)
            .attach(AttachRequest::new(
                session.id(),
                format!("attachment-{label}"),
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt = PromptQueueItem::new(
            format!("prompt-{label}"),
            attachment.id(),
            agent.id(),
            "continue after restart",
            PromptStatus::Queued,
        )
        .with_durable_operation(format!("command-{label}"), format!("fingerprint-{label}"));
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should be accepted")
        else {
            panic!("prompt should start");
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )
        .expect("delivery phase should persist");
        app.attachments().remove_session_attachments(session.id());
        let mut restored = app
            .sessions()
            .get_session(session.id())
            .expect("session should load before simulated restart");
        restored.reconcile_after_kernel_restart();
        app.sessions_mut().restore_session(restored);
        (session.id().to_string(), agent.id().to_string())
    }

    /// Runs restart recovery while `stalled_agent_id`'s new provider process does not answer its
    /// handshake, and says whether `agent_id`'s turn reached its provider during that hold.
    async fn recover_with_a_held_handshake(
        runtime: &KernelRuntimeState,
        stalled_agent_id: &str,
        session_id: &str,
        agent_id: &str,
    ) -> (bool, DurableRestartRecoverySummary) {
        let hold = crate::provider::ProviderInitializationHold::install(
            stalled_agent_id,
            std::time::Duration::from_secs(10),
        );
        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
        };
        let delivered = || {
            let session = runtime
                .owned
                .session_store
                .get_session(session_id)
                .expect("session should restore");
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_some_and(|prompt| {
                    prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                })
        };
        let mut delivered_while_held = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if hold.entered() && delivered() {
                delivered_while_held = hold.holding();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        hold.release();
        let summary = recovery.await.expect("recovery should finish");
        (delivered_while_held, summary)
    }

    /// Row 361: after a restart one agent's new provider process does not answer its handshake
    /// (a Codex app-server that hangs). Another agent's turn still reaches its provider while
    /// that launch is held.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_provider_launch_does_not_hold_back_another_agents_recovery() {
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let worktree = worktree.to_string_lossy().into_owned();
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let mut turns = (0..2)
            .map(|index| {
                admit_turn_lost_by_a_restart(
                    &mut app,
                    &worktree,
                    &format!("stalled-launch-{index}"),
                )
            })
            .collect::<Vec<_>>();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        // Recovery takes the turns in session order: the first one's launch stalls.
        let first_session = runtime
            .owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .find(|session| {
                turns
                    .iter()
                    .any(|(session_id, _)| session.id() == session_id)
            })
            .expect("the sessions should restore");
        turns.sort_by_key(|(session_id, _)| session_id != first_session.id());
        let (_, stalled_agent_id) = &turns[0];
        let (session_id, agent_id) = &turns[1];

        let (delivered_while_held, summary) =
            recover_with_a_held_handshake(&runtime, stalled_agent_id, session_id, agent_id).await;

        assert!(
            delivered_while_held,
            "the other agent's turn should reach its provider while the stalled launch is held"
        );
        assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
    }

    /// Agents of one Room, each with an accepted workflow node turn lost by a restart.
    fn runtime_with_workflow_prompts(count: usize) -> (KernelRuntimeState, String, Vec<String>) {
        runtime_with_accepted_prompts(count, true)
    }

    /// `count` agents of one Room, each with an accepted turn (a workflow node's or, without
    /// `workflow`, an ordinary one) and no run, as after a restart.
    fn runtime_with_accepted_prompts(
        count: usize,
        workflow: bool,
    ) -> (KernelRuntimeState, String, Vec<String>) {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let workspace = std::env::current_dir().expect("test workspace should resolve");
        let (session, first) = KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                    .with_agent_defaults(crate::session::SessionAgentDefaults {
                        provider: "dev-stub".into(),
                        ..Default::default()
                    }),
            )
            .expect("session should create");
        let mut agents = vec![first];
        for _ in 1..count {
            agents.push(
                KernelSessionService::new(&mut app)
                    .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
                    .expect("agent should spawn"),
            );
        }
        let mut session_with_agents = app.sessions().get_session(session.id()).unwrap();
        session_with_agents.set_agents(agents.clone());
        app.sessions_mut().restore_session(session_with_agents);
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-restart-prompt-queue",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        for (index, agent) in agents.iter().enumerate() {
            let prompt = if workflow {
                let (workflow_run_id, node_run_id) =
                    start_restart_workflow_node(&mut app, session.id(), agent, false);
                PromptQueueItem::new(
                    format!("pending-restart-workflow-{index}"),
                    crate::scheduler::runtime::workflow_prompt_source_attachment_id(
                        &workflow_run_id,
                    ),
                    agent.id(),
                    "resume queued work",
                    PromptStatus::Queued,
                )
                .with_workflow_context(&workflow_run_id, &node_run_id)
            } else {
                PromptQueueItem::new(
                    format!("pending-restart-turn-{index}"),
                    attachment.id(),
                    agent.id(),
                    "resume queued work",
                    PromptStatus::Queued,
                )
            }
            .with_durable_operation(
                format!("workflow-restart-{index}"),
                format!("workflow-restart-{index}"),
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("workflow prompt should be admitted")
            else {
                panic!("workflow prompt should start");
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            )
            .expect("accepted delivery should persist");
        }
        let session_id = session.id().to_string();
        let agent_ids = agents.iter().map(|agent| agent.id().to_string()).collect();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(Mutex::new(app)),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        (router.runtime_state(), session_id, agent_ids)
    }

    /// Review P1 on #1854: two workflow agents of one Room need new workflow-capable processes
    /// after a restart, and the first one's handshake does not answer. The second one's launch
    /// leaves the first one's starting process alone: both turns reach their providers, each on
    /// the process launched for it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_workflow_launch_in_the_room_keeps_the_first_ones_starting_process() {
        let (runtime, session_id, agents) = runtime_with_workflow_prompts(2);

        let (delivered_while_held, summary) =
            recover_with_a_held_handshake(&runtime, &agents[0], &session_id, &agents[1]).await;

        assert!(
            delivered_while_held,
            "the second agent's turn should reach its provider while the first launch is held"
        );
        assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
        let ended: Vec<_> = runtime
            .owned
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| run.state() == crate::provider::ProviderRunState::Ended)
            .map(|run| {
                (
                    run.agent_instance_id().map(str::to_owned),
                    run.id().to_owned(),
                )
            })
            .collect();
        assert!(
            ended.is_empty(),
            "no launch ends another agent's starting process: {ended:?}"
        );
    }

    /// Review P2 on #1854: two workflow agents of one Room relaunch after a restart, and the older
    /// launch's handshake answers only after the newer launch has gone live. The older turn still
    /// reaches its provider, and the Room keeps the newer launch's run.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_older_workflow_launch_answering_last_leaves_the_room_to_the_newer_one() {
        let (runtime, session_id, agents) = runtime_with_workflow_prompts(2);
        let holds: Vec<_> = agents
            .iter()
            .map(|agent| {
                crate::provider::ProviderInitializationHold::install(
                    agent,
                    std::time::Duration::from_secs(10),
                )
            })
            .collect();
        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            holds.iter().all(|hold| hold.holding()),
            "both launches should wait in their handshakes"
        );
        // Recovery picks the launch order; the newer launch is released first.
        let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
            .iter()
            .enumerate()
            .map(|(index, agent)| {
                let run = runtime
                    .owned
                    .provider_store
                    .get_latest_run_for_agent(&session_id, agent)
                    .expect("each agent has a launched run");
                (index, run)
            })
            .collect();
        launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
        let ((older, older_run), (newer, newer_run)) = (&launches[0], &launches[1]);
        let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
        holds[*newer].release();
        while state_of(newer_run.id()) != crate::provider::ProviderRunState::Running
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            state_of(newer_run.id()),
            crate::provider::ProviderRunState::Running,
            "the newer launch goes live"
        );
        holds[*older].release();
        let summary = recovery.await.expect("recovery should finish");

        assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
        assert_ne!(
            state_of(older_run.id()),
            crate::provider::ProviderRunState::Ended,
            "the older launch still completes: {summary:?}"
        );
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_provider_run_id(),
            Some(newer_run.id()),
            "a request naming no run reaches the newer launch"
        );
    }

    /// Two ordinary turns of one Room with no active run relaunch after a restart while both
    /// handshakes are held; with `focus_older`, the person then focuses the agent whose launch
    /// started first. The handshakes answer, the newer one first with `newer_first`, and both
    /// turns reach their providers. Returns the Room's active run then, and the older and newer
    /// launches' runs.
    async fn relaunch_two_held_ordinary_turns(
        newer_first: bool,
        focus_older: bool,
    ) -> (Option<String>, String, String) {
        let (runtime, session_id, agents) = runtime_with_accepted_prompts(2, false);
        let holds: Vec<_> = agents
            .iter()
            .map(|agent| {
                crate::provider::ProviderInitializationHold::install(
                    agent,
                    std::time::Duration::from_secs(10),
                )
            })
            .collect();
        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            holds.iter().all(|hold| hold.holding()),
            "both launches should wait in their handshakes"
        );
        let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
            .iter()
            .enumerate()
            .map(|(index, agent)| {
                let run = runtime
                    .owned
                    .provider_store
                    .get_latest_run_for_agent(&session_id, agent)
                    .expect("each agent has a launched run");
                (index, run)
            })
            .collect();
        launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
        let ((older, older_run), (newer, newer_run)) = (&launches[0], &launches[1]);
        let active_run = || {
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_provider_run_id()
                .map(str::to_owned)
        };
        if focus_older {
            runtime
                .focus_agent(
                    &session_id,
                    &agents[*older],
                    crate::session::DEFAULT_LOCAL_USER_ID,
                )
                .await
                .expect("the person focuses the older launch's agent");
            assert_eq!(
                active_run().as_deref(),
                Some(older_run.id()),
                "the focus names the older launch's run"
            );
        }
        let (first, first_run, last) = if newer_first {
            (*newer, newer_run, *older)
        } else {
            (*older, older_run, *newer)
        };
        let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
        holds[first].release();
        while state_of(first_run.id()) != crate::provider::ProviderRunState::Running
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            state_of(first_run.id()),
            crate::provider::ProviderRunState::Running,
            "newer first {newer_first}: the first released launch goes live"
        );
        holds[last].release();
        let summary = recovery.await.expect("recovery should finish");
        assert_eq!(
            summary.accepted_local_redispatched, 2,
            "newer first {newer_first}: {summary:?}"
        );
        (
            active_run(),
            older_run.id().to_owned(),
            newer_run.id().to_owned(),
        )
    }

    /// Review P2 on #1854: of two ordinary launches recovering in a Room with no active run,
    /// whichever handshake answers first, the Room ends on the newer launch's run.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_newer_of_two_ordinary_launches_keeps_the_room_whichever_answers_first() {
        for newer_first in [false, true] {
            let (active, _, newer) = relaunch_two_held_ordinary_turns(newer_first, false).await;
            assert_eq!(
                active,
                Some(newer),
                "newer first {newer_first}: a request naming no run reaches the newer launch"
            );
        }
    }

    /// Review P2 on #1854: the person focuses the agent whose launch started first while both
    /// handshakes are pending. Whichever answers first, the newer launch leaves the Room to the
    /// person's choice.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_focus_during_two_pending_launches_keeps_the_room_whichever_answers_first() {
        for newer_first in [false, true] {
            let (active, older, _) = relaunch_two_held_ordinary_turns(newer_first, true).await;
            assert_eq!(
                active,
                Some(older),
                "newer first {newer_first}: a request naming no run reaches the focused agent"
            );
        }
    }

    /// Review P1 on #1854: three workflow agents of one Room relaunch after a restart while their
    /// handshakes are held, and the middle launch fails. Its cleanup leaves the Room to the later
    /// launch that took it over: the other two turns reach their providers, on their own processes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_middle_workflow_launch_leaves_the_other_recoveries_in_the_room() {
        let (runtime, session_id, agents) = runtime_with_workflow_prompts(3);
        let holds: Vec<_> = agents
            .iter()
            .map(|agent| {
                crate::provider::ProviderInitializationHold::install(
                    agent,
                    std::time::Duration::from_secs(10),
                )
            })
            .collect();
        let recovery = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.recover_durable_runtime_after_restart().await })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !holds.iter().all(|hold| hold.holding()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            holds.iter().all(|hold| hold.holding()),
            "all three launches should wait in their handshakes"
        );
        // Each agent's newest run is the launch held for it; recovery picks the launch order.
        let mut launches: Vec<(usize, crate::provider::RuntimeProviderRun)> = agents
            .iter()
            .enumerate()
            .map(|(index, agent)| {
                let run = runtime
                    .owned
                    .provider_store
                    .get_latest_run_for_agent(&session_id, agent)
                    .expect("each agent has a launched run");
                (index, run)
            })
            .collect();
        launches.sort_by(|(_, left), (_, right)| left.start_order().cmp(&right.start_order()));
        let order: Vec<usize> = launches.iter().map(|(index, _)| *index).collect();
        let held: Vec<String> = launches
            .iter()
            .map(|(_, run)| run.id().to_owned())
            .collect();
        let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_provider_run_id(),
            Some(held[2].as_str()),
            "the last launch holds the Room"
        );
        // The middle launch's handshake fails once released.
        let _failure = crate::provider::ProviderLifecycleFailureInjection::install(
            &held[1],
            crate::provider::ProviderLifecycleFailureStage::Bind,
        );
        holds[order[1]].release();
        while state_of(&held[1]) != crate::provider::ProviderRunState::Ended
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            state_of(&held[1]),
            crate::provider::ProviderRunState::Ended,
            "the middle launch fails"
        );
        holds[order[0]].release();
        holds[order[2]].release();
        let summary = recovery.await.expect("recovery should finish");

        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        for (agent, run) in [(&agents[order[0]], &held[0]), (&agents[order[2]], &held[2])] {
            assert_ne!(
                state_of(run),
                crate::provider::ProviderRunState::Ended,
                "the failed launch does not end {agent}'s process: {summary:?}"
            );
            assert_eq!(
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent)
                    .and_then(|prompt| prompt.durable_delivery_phase()),
                Some(crate::session::DurablePromptDeliveryPhase::Delivered),
                "{agent}'s turn reaches its provider: {summary:?}"
            );
        }
    }

    /// Row 361: a workflow node's turn needs a new workflow-capable process after a restart, and
    /// its handshake does not answer. Another agent's turn still reaches its provider meanwhile,
    /// and the node's process keeps its workflow tools and node binding once released.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_workflow_provider_launch_does_not_hold_back_another_agents_recovery() {
        let worktree = std::env::current_dir().expect("test workspace should resolve");
        let worktree = worktree.to_string_lossy().into_owned();
        let (runtime, workflow_session_id, workflow_agent_id) =
            runtime_with_workflow_prompt(false, true);
        let (session_id, agent_id) = runtime
            .with_app_side_effect(|app| {
                admit_turn_lost_by_a_restart(app, &worktree, "stalled-workflow-launch")
            })
            .await;
        let workflow_session = runtime
            .owned
            .session_store
            .get_session(&workflow_session_id)
            .unwrap();
        let workflow_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&workflow_session, &workflow_agent_id)
            .unwrap();

        let (delivered_while_held, summary) =
            recover_with_a_held_handshake(&runtime, &workflow_agent_id, &session_id, &agent_id)
                .await;

        assert!(
            delivered_while_held,
            "the other agent's turn should reach its provider while the workflow launch is held"
        );
        assert_eq!(summary.accepted_local_redispatched, 2, "{summary:?}");
        assert_eq!(summary.failed_reconciliations, 0, "{summary:?}");
        let run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&workflow_session_id, &workflow_agent_id)
            .expect("the workflow node's provider should launch");
        assert!(
            run.workflow_tools_enabled(),
            "the recovered node needs its workflow tools"
        );
        let workflow_session = runtime
            .owned
            .session_store
            .get_session(&workflow_session_id)
            .unwrap();
        let recovered = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&workflow_session, &workflow_agent_id)
            .unwrap();
        assert_eq!(recovered.id(), workflow_prompt.id());
        assert_eq!(
            recovered.workflow_run_id(),
            workflow_prompt.workflow_run_id()
        );
        assert_eq!(
            recovered.workflow_node_run_id(),
            workflow_prompt.workflow_node_run_id()
        );
    }

    #[tokio::test]
    async fn a_resumed_claude_turn_is_resumed_again_on_every_restart_while_dispatching() {
        a_resumed_turn_is_resumed_again_on_every_restart(
            "claude",
            crate::provider::ProviderResumeState::from_claude_session_id("claude-session-1"),
            "claude-session-1",
            false,
        )
        .await;
    }

    #[tokio::test]
    async fn a_resumed_claude_turn_is_resumed_again_on_every_restart_while_delivered() {
        a_resumed_turn_is_resumed_again_on_every_restart(
            "claude",
            crate::provider::ProviderResumeState::from_claude_session_id("claude-session-1"),
            "claude-session-1",
            true,
        )
        .await;
    }

    #[tokio::test]
    async fn a_resumed_codex_turn_is_resumed_again_on_every_restart_while_dispatching() {
        a_resumed_turn_is_resumed_again_on_every_restart(
            "codex",
            crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-1"),
            "codex-thread-1",
            false,
        )
        .await;
    }

    #[tokio::test]
    async fn a_resumed_codex_turn_is_resumed_again_on_every_restart_while_delivered() {
        a_resumed_turn_is_resumed_again_on_every_restart(
            "codex",
            crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-1"),
            "codex-thread-1",
            true,
        )
        .await;
    }

    #[test]
    fn recovery_operation_reuses_accepted_generation_and_advances_after_delivery() {
        let mut prompt = PromptQueueItem::new(
            "prompt-1",
            "attachment-1",
            "agent-1",
            "recover",
            PromptStatus::Running,
        );

        let first = prompt.begin_durable_recovery_operation();
        assert_eq!(prompt.begin_durable_recovery_operation(), first);
        assert!(prompt.mark_durable_recovery_phase(
            &first,
            crate::session::DurablePromptDeliveryPhase::Delivered,
        ));
        let second = prompt.begin_durable_recovery_operation();

        assert_eq!(first, "chariox-recovery:prompt-1:1");
        assert_eq!(second, "chariox-recovery:prompt-1:2");
        assert_eq!(
            prompt.durable_recovery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );
    }

    #[tokio::test]
    async fn internal_recovery_prompt_is_not_recorded_as_user_terminal_input() {
        let (runtime, session_id, agent_id, prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
        let provider_run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("provider run should exist")
            .id()
            .to_string();
        let operation_id = "chariox-recovery:prompt-hidden:1";
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: session_id.clone(),
            provider_run_id: provider_run_id.clone(),
            agent_id: agent_id.clone(),
            prompt_id,
            target_active_prompt_id: None,
            source_attachment_id: format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}"),
            prompt: provider_restart_continuation_prompt(operation_id),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering: false,
        };

        runtime
            .enqueue_prompt_dispatch(&dispatch)
            .await
            .expect("internal continuation should dispatch");

        assert!(runtime
            .owned
            .terminal_stream
            .input_records()
            .iter()
            .all(|record| !String::from_utf8_lossy(&record.bytes).contains(operation_id)));
    }

    #[tokio::test]
    async fn internal_recovery_prompt_is_not_echoed_to_other_attachments() {
        // The dispatch fanout is the boundary where a recovery envelope would
        // become user-visible terminal output on subscribed attachments. The
        // local dispatch runtime guards its call site, but remote-lease
        // dispatchers also invoke this helper and any future caller could
        // regress the invariant. Assert the fanout helper itself refuses to
        // surface a `kernel-recovery:*` envelope regardless of caller.
        let (runtime, session_id, agent_id, _prompt_id) =
            runtime_with_active_prompt(crate::session::DurablePromptDeliveryPhase::Dispatching);
        let provider_run_id = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("provider run should exist")
            .id()
            .to_string();
        let observer_attachment_id = runtime
            .with_app_side_effect(|app| {
                crate::app::KernelSessionService::new(app)
                    .attach(AttachRequest::new(
                        &session_id,
                        "attachment-restart-recovery-observer",
                        ClientCapabilityLevel::FullTerminal,
                    ))
                    .expect("observer attachment should attach")
                    .id()
                    .to_string()
            })
            .await;
        let operation_id = "chariox-recovery:prompt-hidden:1";
        let recovery_source_attachment =
            format!("{KERNEL_RECOVERY_ATTACHMENT_PREFIX}{operation_id}");
        let recovery_prompt = provider_restart_continuation_prompt(operation_id);

        runtime.owned.echo_prompt_to_other_attachments(
            &session_id,
            &provider_run_id,
            "prompt-hidden",
            &recovery_source_attachment,
            &recovery_prompt,
            &[],
        );

        let leaked_records: Vec<_> = runtime
            .owned
            .terminal_stream
            .output_records()
            .into_iter()
            .filter(|record| {
                record
                    .recipient_attachment_ids
                    .iter()
                    .any(|id| id == &observer_attachment_id)
                    && String::from_utf8_lossy(&record.bytes).contains(operation_id)
            })
            .collect();
        assert!(
            leaked_records.is_empty(),
            "kernel-recovery envelope must never be echoed to other attachments; leaked records = {leaked_records:#?}",
        );
    }

    /// Row 865: an open task blocked on the owner keeps holding its agent's queue across a
    /// kernel restart (so the queued successor does not start and supersede it), while an idle
    /// agent without an open blocked task still resumes its queue. Cancelling the blocked task
    /// as owner releases the held successor.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocked_task_holds_queued_successor_across_restart_until_owner_cancels() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
        use crate::local::UsageLimitStopAction;

        let worktree = crate::test_support::TestWorktree::new("row865-blocked-queue-restart");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let worktree_str = worktree.path().to_string_lossy().into_owned();

        let (
            session_id,
            blocked_agent_id,
            control_agent_id,
            blocked_prompt_id,
            successor_id,
            control_id,
        ) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            let (session, _default_agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new("workspace-r865", &worktree_str))
                .expect("session should create");
            let blocked_agent = KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
                )
                .expect("blocked agent should create");
            let control_agent = KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
                )
                .expect("control agent should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-r865",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let blocked_prompt_id = "prompt-blocked-before-restart".to_string();
            let now = crate::session::unix_epoch_ms();
            app.durable_state_store()
                .agent_lifecycle(Operation::Begin {
                    owner: session.owner_user_id().to_string(),
                    room: session.id().to_string(),
                    agent: blocked_agent.id().to_string(),
                    prompt: blocked_prompt_id.clone(),
                    run: None,
                    now,
                })
                .expect("blocked task should begin");
            app.durable_state_store()
                .agent_lifecycle(Operation::BlockInterrupted {
                    task: blocked_prompt_id.clone(),
                    prompt: blocked_prompt_id.clone(),
                    reason: "Interrupted before restart; waiting for owner".into(),
                })
                .expect("blocked task should enter Blocked");

            let successor = PromptQueueItem::new(
                "pending-r865-successor",
                attachment.id(),
                blocked_agent.id(),
                "queued successor behind blocked task",
                PromptStatus::Queued,
            )
            .with_durable_operation("op-r865-successor", "fp-r865-successor");
            let crate::session::PromptSubmissionOutcome::Queued { prompt: successor } = app
                .prompt_owner_submit_prepared_prompt(session.id(), successor, true)
                .expect("successor prompt should queue")
            else {
                panic!("successor prompt must stay queued");
            };

            let control = PromptQueueItem::new(
                "pending-r865-control",
                attachment.id(),
                control_agent.id(),
                "queued prompt on idle agent without blocked task",
                PromptStatus::Queued,
            )
            .with_durable_operation("op-r865-control", "fp-r865-control");
            let crate::session::PromptSubmissionOutcome::Queued { prompt: control } = app
                .prompt_owner_submit_prepared_prompt(session.id(), control, true)
                .expect("control prompt should queue")
            else {
                panic!("control prompt must stay queued");
            };

            let session_id = session.id().to_string();
            let blocked_agent_id = blocked_agent.id().to_string();
            let control_agent_id = control_agent.id().to_string();
            drop(app);
            (
                session_id,
                blocked_agent_id,
                control_agent_id,
                blocked_prompt_id,
                successor.id().to_string(),
                control.id().to_string(),
            )
        };

        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match DaemonApp::bootstrap(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("kernel should restart cleanly: {error}"),
                }
            }
        })
        .await
        .expect("previous kernel owner lock should release");
        let app = Arc::new(Mutex::new(restarted));
        let runtime =
            crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1)
                .runtime_state();

        let mut recovery = runtime.spawn_durable_restart_recovery();
        recovery.wait().await;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should restore");
            let (_, control_queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, &control_agent_id);
            if control_queued
                .iter()
                .all(|prompt| prompt.id() != control_id)
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "control agent idle queue never resumed after restart: {control_queued:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Let any erroneously spawned local promotion on blocked_agent run before asserting.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let task = runtime
            .owned
            .durable_state_store
            .agent_task(&blocked_prompt_id)
            .expect("task should load")
            .expect("blocked task should persist");
        assert_eq!(
            task.state,
            ExecutionState::Blocked,
            "restart idle-queue resume must not supersede an open blocked task: {task:?}"
        );
        assert_eq!(task.blocked_revision, 2, "blocked once: {task:?}");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &blocked_agent_id)
                .is_none(),
            "blocked agent must not start a turn while blocked"
        );
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &blocked_agent_id);
        assert_eq!(
            queued.iter().map(|prompt| prompt.id()).collect::<Vec<_>>(),
            vec![successor_id.as_str()],
            "queued successor must stay held behind the blocked task across restart"
        );

        let blocked_agent = runtime
            .owned
            .agent_store
            .get_agent(&blocked_agent_id)
            .expect("blocked agent should load");
        runtime
            .resolve_blocked_task_command(&blocked_agent, None, UsageLimitStopAction::Cancel)
            .await
            .expect("owner cancel should settle the blocked task");

        let cancelled = runtime
            .owned
            .durable_state_store
            .agent_task(&blocked_prompt_id)
            .expect("task should load")
            .expect("cancelled task should persist");
        assert_eq!(cancelled.state, ExecutionState::Cancelled);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should load");
            let (_, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, &blocked_agent_id);
            if queued.iter().all(|prompt| prompt.id() != successor_id) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "cancelling the blocked task must release its held queued successor: {queued:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    /// Row 1766: a failed turn holds the queue until the person answers. Stop answers it like
    /// Cancel on its card: the waiting message stays and goes on. Base: Stop threw it away.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_of_a_failed_turn_lets_the_waiting_message_go() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

        let worktree = crate::test_support::TestWorktree::new("row1766-stop-failed-turn");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let worktree_str = worktree.path().to_string_lossy().into_owned();
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-r1766", &worktree_str))
            .expect("session should create");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
            )
            .expect("agent should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-r1766",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let store = app.durable_state_store();
        let begin = |prompt: &str| {
            store
                .agent_lifecycle(Operation::Begin {
                    owner: session.owner_user_id().to_string(),
                    room: session.id().to_string(),
                    agent: agent.id().to_string(),
                    prompt: prompt.to_string(),
                    run: None,
                    now: crate::session::unix_epoch_ms(),
                })
                .expect("task should begin");
        };
        let failed = "prompt-r1766-failed";
        begin(failed);
        store
            .agent_lifecycle(Operation::BlockInterrupted {
                task: failed.into(),
                prompt: failed.into(),
                reason: "could not start; waiting for the person".into(),
            })
            .expect("task should block");
        let waiting = PromptQueueItem::new(
            "pending-r1766",
            attachment.id(),
            agent.id(),
            "message behind the failed turn",
            PromptStatus::Queued,
        )
        .with_durable_operation("op-r1766", "fp-r1766");
        let crate::session::PromptSubmissionOutcome::Queued { prompt: waiting } = app
            .prompt_owner_submit_prepared_prompt(session.id(), waiting, true)
            .expect("message should queue")
        else {
            panic!("message must wait");
        };
        begin(waiting.id());
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            1,
        )
        .runtime_state();

        let answer = runtime
            .cancel_parked_agent_task(
                &crate::local::CancelActivePromptRequest {
                    session_id: session.id().to_string(),
                    attachment_id: attachment.id().to_string(),
                    target_agent_id: Some(agent.id().to_string()),
                    expected_prompt_id: None,
                    expected_stop_ends: None,
                },
                agent.id(),
            )
            .await
            .expect("Stop should end the failed turn");
        assert!(answer.is_some(), "Stop ended nothing");
        let task = |prompt: &str| store.agent_task(prompt).unwrap().expect("task");
        assert_eq!(task(failed).state, ExecutionState::Cancelled);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should load");
            let (_, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, agent.id());
            if queued.iter().all(|prompt| prompt.id() != waiting.id()) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the waiting message never went on: {queued:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_ne!(
            task(waiting.id()).state,
            ExecutionState::Cancelled,
            "Stop threw the waiting message away"
        );
    }

    /// Row 865: when the owner resumes a blocked task that is holding a queued successor after
    /// restart, the resumed task's continuation starts first while the successor stays queued
    /// behind it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocked_task_owner_resume_runs_before_held_queued_successor_after_restart() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
        use crate::local::UsageLimitStopAction;

        let worktree = crate::test_support::TestWorktree::new("row865-blocked-queue-resume");
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let worktree_str = worktree.path().to_string_lossy().into_owned();

        let (session_id, agent_id, blocked_prompt_id, successor_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
            let (session, _default_agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    "workspace-r865-resume",
                    &worktree_str,
                ))
                .expect("session should create");
            let agent = KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(session.id(), "dev-stub").with_worktree(&worktree_str),
                )
                .expect("agent should create");
            let attachment = KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "attachment-r865-resume",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let blocked_prompt_id = "prompt-owner-blocked".to_string();
            let now = crate::session::unix_epoch_ms();
            app.durable_state_store()
                .agent_lifecycle(Operation::Begin {
                    owner: session.owner_user_id().to_string(),
                    room: session.id().to_string(),
                    agent: agent.id().to_string(),
                    prompt: blocked_prompt_id.clone(),
                    run: None,
                    now,
                })
                .expect("task should begin");
            app.durable_state_store()
                .agent_lifecycle(Operation::Block {
                    task: blocked_prompt_id.clone(),
                    prompt: blocked_prompt_id.clone(),
                    reason: "Waiting for owner before continuing".into(),
                })
                .expect("task should block");

            let successor = PromptQueueItem::new(
                "pending-r865-resume-successor",
                attachment.id(),
                agent.id(),
                "queued successor waiting behind resumed task",
                PromptStatus::Queued,
            )
            .with_durable_operation("op-r865-resume-successor", "fp-r865-resume-successor");
            let crate::session::PromptSubmissionOutcome::Queued { prompt: successor } = app
                .prompt_owner_submit_prepared_prompt(session.id(), successor, true)
                .expect("successor prompt should queue")
            else {
                panic!("successor prompt must stay queued");
            };

            let session_id = session.id().to_string();
            let agent_id = agent.id().to_string();
            drop(app);
            (
                session_id,
                agent_id,
                blocked_prompt_id,
                successor.id().to_string(),
            )
        };

        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match DaemonApp::bootstrap(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("kernel should restart cleanly: {error}"),
                }
            }
        })
        .await
        .expect("previous kernel owner lock should release");
        let app = Arc::new(Mutex::new(restarted));
        let runtime =
            crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1)
                .runtime_state();

        let mut recovery = runtime.spawn_durable_restart_recovery();
        recovery.wait().await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let (active_after, queued_after) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(
            active_after.is_none(),
            "blocked task must keep holding the queue across restart"
        );
        assert_eq!(
            queued_after
                .iter()
                .map(|prompt| prompt.id())
                .collect::<Vec<_>>(),
            vec![successor_id.as_str()]
        );

        let agent = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should load");
        runtime
            .resolve_blocked_task_command(&agent, None, UsageLimitStopAction::ResumeWhenBack)
            .await
            .expect("owner resume should start the blocked task continuation");

        let resumed = runtime
            .owned
            .durable_state_store
            .agent_task(&blocked_prompt_id)
            .expect("task should load")
            .expect("task should exist");
        assert_eq!(resumed.state, ExecutionState::Working);
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("resumed continuation must start immediately as the active prompt");
        assert!(
            crate::durable_state::agent_lifecycle::goals::is_owner_resume_prompt_id(active.id()),
            "resumed task continuation must start before the held successor; active was {}",
            active.id()
        );
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert_eq!(
            queued.iter().map(|prompt| prompt.id()).collect::<Vec<_>>(),
            vec![successor_id.as_str()],
            "held successor must remain queued behind the resumed task"
        );
    }
}
