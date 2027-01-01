// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11: bounded cancellation and physical provider settlement.
use super::owned::OwnedPromptCancellation;
use super::*;
const PROMPT_ABORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// Physical cleanup still pending this long is reported in the Room as slow, once.
const CLEANUP_PENDING_NOTICE_AFTER: std::time::Duration = std::time::Duration::from_secs(2);
enum PromptAbortDispatchOutcome {
    Done,
    Retry,
}
/// Temporary cleanup states that resolve on a later retry rather than representing a failure.
pub(crate) fn prompt_abort_cleanup_pending(error: &DaemonError) -> bool {
    crate::pty::cleanup_retained_for_retry(error)
        || matches!(
            error,
            DaemonError::PtyCleanup { message, .. }
                if matches!(
                    message.as_str(),
                    "cancelled Claude readers have not handed off their final output"
                        | "cancelled Claude actor output is still leased"
                        | "received provider output is still awaiting history publication"
                )
        )
}
type PromptAbortNoticeKey = (String, String, String);
#[derive(Clone, Copy, Debug, Default)]
struct PromptAbortCleanupNoticeFlags {
    slow_reported: bool,
    failure_reported: bool,
}
/// Deduplicates slow/failure cleanup notices across concurrent abort finishers for one prompt.
#[derive(Clone, Debug, Default)]
pub struct PromptAbortCleanupNotices {
    entries: Arc<std::sync::Mutex<BTreeMap<PromptAbortNoticeKey, PromptAbortCleanupNoticeFlags>>>,
}
impl PromptAbortCleanupNotices {
    fn key(dispatch: &crate::app::KernelPromptAbortDispatch) -> PromptAbortNoticeKey {
        (
            dispatch.session_id.clone(),
            dispatch.provider_run_id.clone(),
            dispatch.prompt_id.clone(),
        )
    }

    fn claim_slow(&self, dispatch: &crate::app::KernelPromptAbortDispatch) -> bool {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let flags = guard.entry(Self::key(dispatch)).or_default();
        if flags.slow_reported {
            return false;
        }
        flags.slow_reported = true;
        true
    }

    fn claim_failure(&self, dispatch: &crate::app::KernelPromptAbortDispatch) -> bool {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let flags = guard.entry(Self::key(dispatch)).or_default();
        if flags.failure_reported {
            return false;
        }
        flags.failure_reported = true;
        true
    }

    fn clear(&self, dispatch: &crate::app::KernelPromptAbortDispatch) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&Self::key(dispatch));
    }
}
/// What the settlement of one aborted turn did with its provider run.
#[derive(PartialEq)]
enum AbortedRun {
    /// A newer run already serves the agent.
    Superseded,
    Kept,
    Ended,
}
#[cfg(any(test, feature = "test-support"))]
pub struct PromptAbortFlushProbe {
    pub reached: tokio::sync::Notify,
    pub resume: Arc<tokio::sync::Notify>,
    pub enabled: std::sync::atomic::AtomicBool,
}
impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_prompt_abort_flush_for_test(&mut self) -> Arc<PromptAbortFlushProbe> {
        let probe = Arc::new(PromptAbortFlushProbe {
            reached: tokio::sync::Notify::new(),
            resume: Arc::new(tokio::sync::Notify::new()),
            enabled: std::sync::atomic::AtomicBool::new(true),
        });
        self.prompt_abort_flush_probe = Some(probe.clone());
        probe
    }
    async fn capture_owned_prompt_abort(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
    ) -> Result<(), DaemonError> {
        let state = self.clone();
        let dispatch = dispatch.clone();
        self.with_app_side_effect_blocking(move |app| {
            let owned = &state.owned;
            let session = owned.session_store.get_session(&dispatch.session_id)?;
            let run = owned.provider_store.get_run(&dispatch.provider_run_id)?;
            let agent =
                run.agent_instance_id()
                    .ok_or_else(|| DaemonError::NoActiveProviderRun {
                        session_id: dispatch.session_id.clone(),
                    })?;
            owned
                .prompt_state_owner
                .with_cancelling_prompt_if_matches(&session, agent, &dispatch.prompt_id, || {
                    app.pty_mut()
                        .capture_prompt_abort_processes(&dispatch.provider_run_id)?;
                    let captured = owned.provider_store.capture_claude_prompt_abort(&dispatch.provider_run_id, &dispatch.prompt_id);
                    #[cfg(any(test, feature = "test-support"))]
                    if captured.is_ok() {
                        let leased = !owned.provider_store.structured_runtime_state_bound_for_tests(&dispatch.provider_run_id);
                        for process in owned.provider_store.read().claude_owned_processes(&dispatch.provider_run_id) {
                            eprintln!("actual Stop supervisor capture: run={}, state_leased={}, retired={}, exact_context={}",
                                dispatch.provider_run_id, leased, process.retiring_for_test(),
                                process.prompt_abort_context().as_deref() == Some(dispatch.prompt_id.as_str()));
                        }
                    }
                    captured
                })
                .map(|_| ())
        })
        .await
    }

    async fn drain_received_prompt_abort_output(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        // Stop scheduling another poll, while retaining the identity of the
        // already-received poll until its exact prompt has been checked.
        owned
            .structured_output_records
            .stop_polling(&dispatch.provider_run_id);
        let mut received = owned
            .provider_store
            .drain_finished_structured_output_poll_jobs_for_run(&dispatch.provider_run_id)
            .into_iter();
        while let Some(finished) = received.next() {
            let mut publication = finished.publication;
            let prompt_identity = finished.prompt_identity;
            let prompt = match &prompt_identity {
                crate::provider::ProviderOutputPromptIdentity::InFlightPoll => owned
                    .structured_output_records
                    .take_in_flight_prompt_id(&dispatch.provider_run_id),
                crate::provider::ProviderOutputPromptIdentity::Captured(prompt_id) => {
                    Some(prompt_id.clone())
                }
            };
            if prompt.as_deref() != Some(dispatch.prompt_id.as_str()) {
                continue;
            }
            let batch = match finished.result {
                Ok(Some(batch)) => batch,
                Ok(None) => continue,
                Err(error) => {
                    self.record_prompt_abort_failure(dispatch, &error);
                    continue;
                }
            };
            if owned
                .cancelling_prompt_for_abort(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.prompt_id,
                )
                .is_none()
            {
                return Ok(());
            }
            // Use the normal batch path, including resume persistence and
            // durable tool history. This finisher owns cancellation completion.
            let retry = batch.clone();
            let applied = async {
                let batch = self.prepare_owned_structured_output_batch(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    batch,
                )?;
                Box::pin(
                    self.publish_prepared_owned_structured_output_batch(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        owned
                            .attachment_store
                            .list_session_attachment_ids(&dispatch.session_id),
                        batch,
                        &mut publication,
                        false,
                    ),
                )
                .await
            }
            .await;
            if let Err(error) = applied {
                // Keep the failed batch and every unvisited batch owned through
                // retry, including their exact prompt and publication claims.
                if matches!(
                    prompt_identity,
                    crate::provider::ProviderOutputPromptIdentity::InFlightPoll
                ) {
                    owned.structured_output_records.mark_poll_enqueued(
                        &dispatch.provider_run_id,
                        Some(dispatch.prompt_id.clone()),
                    );
                }
                owned
                    .provider_store
                    .schedule_finished_structured_output_poll_retry(
                        crate::provider::FinishedProviderOutputPollJob {
                            prompt_identity,
                            provider_run_id: dispatch.provider_run_id.clone(),
                            result: Ok(Some(retry)),
                            publication,
                            settlement_retry_attempt: finished.settlement_retry_attempt,
                        },
                    );
                for pending in received {
                    owned
                        .provider_store
                        .schedule_finished_structured_output_poll_retry(pending);
                }
                return Err(error);
            }
        }
        owned
            .structured_output_records
            .stop_polling(&dispatch.provider_run_id);
        Ok(())
    }
    pub async fn wait_for_structured_prompt_abort_settlement(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        completion_signal: &crate::provider::ProviderRunActorCompletionSignal,
        mut completion_sequence: u64,
    ) {
        loop {
            if self
                .owned
                .cancelling_prompt_for_abort(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.prompt_id,
                )
                .is_none()
            {
                return;
            }
            // MP-08/MP-10/MP-11: another output pump may settle the owner after
            // its actor completion was already observed. Recheck that exact
            // prompt even when there is no further provider event. This delay
            // never acknowledges an abort or settles a still-cancelling turn.
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(25),
                completion_signal.wait_for_change_after(completion_sequence),
            )
            .await;
            completion_sequence = completion_signal.sequence();
            self.reap_structured_prompt_jobs_and_dispatch();
            let prompt_is_still_cancelling = self
                .owned
                .cancelling_prompt_for_abort(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.prompt_id,
                )
                .is_some();
            if !prompt_is_still_cancelling {
                self.spawn_workflow_prompt_dispatches(self.owned.workflow_retry_blocked_claims());
                let _ = self.owned.session_snapshot(&dispatch.session_id);
                return;
            }
        }
    }

    pub fn spawn_prompt_abort(
        &self,
        dispatch: crate::app::KernelPromptAbortDispatch,
        provider_runtime_lanes: ProviderRunOperationLanes,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            // Capture before lane admission or provider I/O can deliver an interrupt.
            // The manager retains these births through exit polling and cleanup retries.
            let mut reported_capture_failure = false;
            loop {
                if state
                    .owned
                    .cancelling_prompt_for_abort(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        &dispatch.prompt_id,
                    )
                    .is_none()
                {
                    return;
                }
                match state.capture_owned_prompt_abort(&dispatch).await {
                    Ok(()) => break,
                    Err(error) => {
                        if !reported_capture_failure {
                            state.record_prompt_abort_failure(&dispatch, &error);
                            reported_capture_failure = true;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
            let attempt = async {
                let _permit = provider_runtime_lanes
                    .acquire(&dispatch.provider_run_id)
                    .await;
                let structured = state
                    .owned
                    .provider_store
                    .get_run(&dispatch.provider_run_id)
                    .is_ok_and(|run| {
                        state
                            .owned
                            .provider_store
                            .run_uses_structured_prompt_io(&run)
                    });
                loop {
                    let completion_signal = structured
                        .then(|| state.owned.provider_store.run_actor_completion_signal());
                    let completion_sequence = completion_signal
                        .as_ref()
                        .map(|signal| signal.sequence())
                        .unwrap_or_default();
                    // Lane admission may have waited while more tools started.
                    if let Err(error) = state.capture_owned_prompt_abort(&dispatch).await {
                        state.record_prompt_abort_failure(&dispatch, &error);
                        return true;
                    }
                    let outcome = match state.enqueue_prompt_abort(&dispatch).await {
                        Ok(()) if !structured => PromptAbortDispatchOutcome::Done,
                        Ok(()) => {
                            state
                                .wait_for_structured_prompt_abort_settlement(
                                    &dispatch,
                                    completion_signal
                                        .as_ref()
                                        .expect("structured abort should have a completion signal"),
                                    completion_sequence,
                                )
                                .await;
                            PromptAbortDispatchOutcome::Done
                        }
                        Err(_)
                            if state
                                .structured_prompt_io_in_flight(&dispatch.provider_run_id)
                                .await =>
                        {
                            PromptAbortDispatchOutcome::Retry
                        }
                        Err(error) => {
                            state.record_prompt_abort_failure(&dispatch, &error);
                            return true;
                        }
                    };
                    match outcome {
                        PromptAbortDispatchOutcome::Done => break,
                        PromptAbortDispatchOutcome::Retry => {
                            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        }
                    }
                }
                false
            };
            // The deadline covers provider I/O and lane admission, never physical cleanup.
            let replace_run = tokio::time::timeout(PROMPT_ABORT_TIMEOUT, attempt)
                .await
                .unwrap_or(true);
            // Interrupt admission is not physical settlement. The exact
            // finisher retains every owned native turn until cleanup completes.
            state
                .finish_owned_prompt_abort_until_cleaned(&dispatch, replace_run)
                .await;
        });
    }

    pub(crate) async fn finish_owned_prompt_abort_until_cleaned(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        replace_run: bool,
    ) {
        let mut storage_delay = Duration::from_secs(1);
        let cleanup_started = std::time::Instant::now();
        loop {
            match self.finish_owned_prompt_abort(dispatch, replace_run).await {
                Ok(()) => {
                    self.prompt_abort_cleanup_notices.clear(dispatch);
                    break;
                }
                Err(error) => {
                    if self
                        .owned
                        .cancelling_prompt_for_abort(
                            &dispatch.session_id,
                            &dispatch.provider_run_id,
                            &dispatch.prompt_id,
                        )
                        .is_none()
                    {
                        self.prompt_abort_cleanup_notices.clear(dispatch);
                        break;
                    }
                    if matches!(error, DaemonError::StorageFull { .. }) {
                        tokio::time::sleep(storage_delay).await;
                        storage_delay = (storage_delay * 2).min(Duration::from_secs(60));
                        continue;
                    }
                    // A stop, reap, or output handoff still in progress retries quietly and, once
                    // slow, says so once; a real failure is reported once, whenever it comes.
                    if !prompt_abort_cleanup_pending(&error) {
                        if self.prompt_abort_cleanup_notices.claim_failure(dispatch) {
                            self.record_prompt_abort_failure(dispatch, &error);
                        }
                    } else if cleanup_started.elapsed() >= CLEANUP_PENDING_NOTICE_AFTER
                        && self.prompt_abort_cleanup_notices.claim_slow(dispatch)
                    {
                        self.record_prompt_abort_slow_cleanup(dispatch, &error);
                    }
                    // A pending reap retains the turn and its workspace claim.
                    // Yield between attempts without repeating the same notice.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }
    fn record_prompt_abort_slow_cleanup(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        error: &DaemonError,
    ) {
        self.owned.record_internal_notice(
            &dispatch.session_id,
            Some(&dispatch.provider_run_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&dispatch.session_id),
            "Stopping the provider is taking longer than usual.",
        );
        crate::logging::info_with_fields(
            "daemon.prompt_cancellation",
            "provider cancellation cleanup is still pending",
            serde_json::json!({"session_id":dispatch.session_id,"provider_run_id":dispatch.provider_run_id,"prompt_id":dispatch.prompt_id,"error":error.to_string()}),
        );
    }

    pub fn record_prompt_abort_failure(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        error: &DaemonError,
    ) {
        self.owned.record_error_notice(
            &dispatch.session_id,
            Some(&dispatch.provider_run_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&dispatch.session_id),
            format!(
                "Could not finish stopping the provider: {}",
                crate::error::person_error_message(error)
            ),
        );
        crate::logging::warn_with_fields(
            "daemon.prompt_cancellation",
            "provider cancellation cleanup failed",
            serde_json::json!({"session_id":dispatch.session_id,"provider_run_id":dispatch.provider_run_id,"prompt_id":dispatch.prompt_id,"error":error.to_string()}),
        );
    }

    pub async fn finish_owned_prompt_abort(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        replace_run: bool,
    ) -> Result<(), DaemonError> {
        let follow_ups =
            Box::pin(self.finish_owned_prompt_abort_follow_ups(dispatch, replace_run)).await?;
        self.spawn_workflow_prompt_dispatches(follow_ups);
        Ok(())
    }

    // Physical settlement owns the turn until it can return the shared dispatcher's actions.
    pub async fn finish_owned_prompt_abort_follow_ups(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
        replace_run: bool,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        if self
            .owned
            .cancelling_prompt_for_abort(
                &dispatch.session_id,
                &dispatch.provider_run_id,
                &dispatch.prompt_id,
            )
            .is_none()
        {
            return Ok(WorkflowPromptDispatches::default());
        }
        self.owned
            .provider_store
            .close_prompt_abort_output_admission(&dispatch.provider_run_id);
        Box::pin(self.drain_received_prompt_abort_output(dispatch)).await?;
        // The protocol ACK can precede tool exit. Retire the owned process group
        // before releasing the turn; its persisted provider identity resumes on the next prompt.
        let finished = {
            let state = self.clone();
            let dispatch = dispatch.clone();
            self.with_app_side_effect_blocking(move |app| {
                let owned = &state.owned;
                let session = owned.session_store.get_session(&dispatch.session_id)?;
                let run = owned.provider_store.get_run(&dispatch.provider_run_id)?;
                let agent = run.agent_instance_id().ok_or_else(|| DaemonError::NoActiveProviderRun {
                    session_id: dispatch.session_id.clone(),
                })?;
                // A prompt to any agent takes the sessions before the prompts, so the Room lets go
                // of the ended run only after the prompts are free again.
                let settled = owned.prompt_state_owner.with_cancelling_prompt_if_matches(
                    &session, agent, &dispatch.prompt_id, || {
                        if owned.provider_store.get_latest_run_for_agent(&dispatch.session_id, agent)
                            .is_none_or(|run| run.id() != dispatch.provider_run_id) {
                            return Ok(AbortedRun::Superseded);
                        }
                        let process_key = app.pty().process_key(&dispatch.provider_run_id).ok()
                            .or_else(|| owned.provider_process_tracking.read().run_processes.get(&dispatch.provider_run_id).cloned());
                        let shared_alias = app.pty().process_is_shared(&dispatch.provider_run_id);
                        let claude_retired = owned.provider_store.settle_claude_prompt_abort(
                            &dispatch.provider_run_id, replace_run,
                        )?;
                        app.pty_mut().terminate_owned_processes(&dispatch.provider_run_id)?;
                        let (_, removed_key) = crate::app::ProviderLaunchProcessRuntime::new(app)
                            .remove_run(&dispatch.provider_run_id)?;
                        if app.pty().has_process(&dispatch.provider_run_id)
                            || (!shared_alias && process_key.as_ref().is_some_and(|key| app.pty().has_process_key(key))) {
                            return Err(DaemonError::PtyCleanup {
                                provider_run_id: dispatch.provider_run_id.clone(),
                                message: "the provider process is still shared; cancellation has not physically settled".into(),
                            });
                        }
                        owned.remove_provider_process_tracking_for_run(&dispatch.provider_run_id, removed_key);
                        // Borrowed endpoints keep their documented interrupt semantics.
                        // Replace timed-out runs even if launch has not materialized their PTY yet.
                        if process_key.is_some() || replace_run || claude_retired == Some(true) {
                            let ended = owned.provider_store.mark_run_ended_provider_only(
                                &dispatch.session_id, &dispatch.provider_run_id,
                            )?;
                            owned.provider_run_projection.update(ended.into_run());
                            return Ok(AbortedRun::Ended);
                        }
                        Ok(AbortedRun::Kept)
                    },
                )?;
                if settled == Some(AbortedRun::Ended) {
                    owned.clear_active_provider_run_session_pointer(
                        &dispatch.session_id, &dispatch.provider_run_id,
                    )?;
                }
                Ok(settled)
            }).await?
        };
        if !matches!(finished, Some(AbortedRun::Ended | AbortedRun::Kept)) {
            return Ok(WorkflowPromptDispatches::default());
        }
        // Reader teardown and actor leases must hand off their old prompt's
        // final batches before the publication fence can be considered empty.
        self.owned
            .provider_store
            .queue_cancelled_claude_output(&dispatch.provider_run_id, &dispatch.prompt_id)?;
        Box::pin(self.drain_received_prompt_abort_output(dispatch)).await?;
        if self
            .owned
            .provider_store
            .output_publication_pending(&dispatch.provider_run_id)
        {
            return Err(DaemonError::PtyCleanup {
                provider_run_id: dispatch.provider_run_id.clone(),
                message: "received provider output is still awaiting history publication".into(),
            });
        }
        // Admission was closed before interrupt, and admitted polls retain their
        // publication claims from enqueue through handoff. No old batch can enter
        // history after this final flush has selected its tail.
        {
            #[cfg(any(test, feature = "test-support"))]
            let _observed_pump = self.observe_pump_abort_flush(dispatch);
            self.flush_provider_history(&dispatch.provider_run_id)
                .await?;
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.prompt_abort_flush_probe {
            if probe
                .enabled
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                probe.reached.notify_one();
                probe.resume.notified().await;
            }
        }
        let Some((agent_id, prompt)) = self.owned.cancelling_prompt_for_abort(
            &dispatch.session_id,
            &dispatch.provider_run_id,
            &dispatch.prompt_id,
        ) else {
            return Ok(WorkflowPromptDispatches::default());
        };
        // Output already received during cleanup has now reached history. Use
        // its final activity, not the IDs from before the cleanup await.
        let tool_ids = self
            .owned
            .prompt_activity
            .read()
            .get(&dispatch.provider_run_id)
            .map(|state| state.active_tools.keys().cloned().collect())
            .unwrap_or_default();
        self.owned.record_cancelled_tool_transcripts(
            &dispatch.session_id,
            &agent_id,
            &prompt,
            &dispatch.provider_run_id,
            tool_ids,
        );
        let settlement_guard = self
            .owned
            .durable_state_store
            .agent_turn_task(&dispatch.session_id, &agent_id, prompt.id())
            .ok()
            .flatten()
            .and_then(|task| self.hold_task_settlement(&task.task_id));
        let settlement = self.owned.settle_agent_task(
            &dispatch.session_id,
            &agent_id,
            &prompt,
            &dispatch.provider_run_id,
            true,
        )?;
        let cancellation = match self
            .finalize_cancelled_prompt(
                &dispatch.session_id,
                &agent_id,
                &dispatch.prompt_id,
                Some(&dispatch.provider_run_id),
            )
            .await
        {
            Ok(cancellation) => cancellation,
            Err(DaemonError::NoActivePrompt { .. }) => {
                // A concurrent completion already released this exact cancelled turn.
                Box::pin(self.finish_agent_task_settlement_outside_lanes_with_guard(
                    settlement,
                    &prompt,
                    settlement_guard,
                ))
                .await?;
                return Ok(WorkflowPromptDispatches::default());
            }
            Err(error) => return Err(error),
        };
        if let Some((task, _)) = &settlement {
            self.owned.agent_wakes.task_settled(&task.task_id);
        }
        if let Err(error) = Box::pin(self.finish_agent_task_settlement_outside_lanes_with_guard(
            settlement,
            &prompt,
            settlement_guard,
        ))
        .await
        {
            self.record_prompt_abort_failure(dispatch, &error);
        }
        let mut follow_ups = if cancellation.released_claim {
            self.owned.workflow_retry_blocked_claims()
        } else {
            WorkflowPromptDispatches::default()
        };
        if let Some(next) = cancellation.dispatch {
            follow_ups.local.push(next);
        } else {
            self.retire_stale_local_run_after_turn_end(&dispatch.session_id, &agent_id)
                .await;
        }
        if cancellation.queue_head_deferred {
            follow_ups
                .project_queue_promotions
                .push((dispatch.session_id.clone(), agent_id));
        }
        Ok(follow_ups)
    }
}

impl KernelRuntimeState {
    pub async fn settle_stopped_native_prompt(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
    ) {
        let Some((agent_id, prompt)) = self.owned.cancelling_prompt_for_abort(
            &dispatch.session_id,
            &dispatch.provider_run_id,
            &dispatch.prompt_id,
        ) else {
            return;
        };
        if let Err(error) = self
            .with_app_side_effect(|app| {
                app.settle_cancelled_claude_compaction_for_runtime(
                    &dispatch.provider_run_id,
                    prompt.id(),
                )
            })
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.claude_native",
                "could not settle compaction for the cancelled prompt",
                serde_json::json!({ "provider_run_id": dispatch.provider_run_id, "error": error.to_string() }),
            );
        }
        let settlement_guard = self
            .owned
            .durable_state_store
            .agent_turn_task(&dispatch.session_id, &agent_id, prompt.id())
            .ok()
            .flatten()
            .and_then(|task| self.hold_task_settlement(&task.task_id));
        let settlement = self.owned.settle_stopped_agent_task(
            &dispatch.session_id,
            &agent_id,
            &prompt,
            &dispatch.provider_run_id,
        );
        let cancellation = self
            .finalize_cancelled_prompt(
                &dispatch.session_id,
                &agent_id,
                &dispatch.prompt_id,
                Some(&dispatch.provider_run_id),
            )
            .await;
        // The abort holds this run's lane, and cancelling the task's owned work takes
        // every run lane in the Room: finish it outside the lane, as a structured Stop does.
        if let Some(settlement) = settlement {
            self.owned.agent_wakes.task_settled(&settlement.0.task_id);
            self.spawn_stopped_task_settlement(settlement, prompt, settlement_guard);
        }
        // A prompt the person sent while the Stop settled is promoted here; without its dispatch
        // it would stay active and never reach the provider.
        if let Ok(cancellation) = cancellation {
            self.start_queue_head_after_cancellation(&dispatch.session_id, &agent_id, cancellation)
                .await;
        }
    }

    async fn queue_head_is_workflow_turn(&self, session_id: &str, agent_id: &str) -> bool {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return false;
        };
        let Some(head) = self
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
        else {
            return false;
        };
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        self.with_app_side_effect(move |app| {
            crate::app::KernelAgentService::new(app).queued_prompt_is_workflow_turn(
                &session_id,
                &agent_id,
                &head,
            )
        })
        .await
    }

    pub async fn finalize_cancelled_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        let head_is_workflow_turn = self.queue_head_is_workflow_turn(session_id, agent_id).await;
        if head_is_workflow_turn {
            self.owned
                .finalize_local_prompt_cancellation_deferring_queue_head(
                    session_id,
                    agent_id,
                    prompt_id,
                    provider_run_id,
                )
        } else {
            self.owned
                .finalize_local_prompt_cancellation_with_queued_advance(
                    session_id,
                    agent_id,
                    prompt_id,
                    provider_run_id,
                )
        }
    }

    pub async fn start_queue_head_after_cancellation(
        &self,
        session_id: &str,
        agent_id: &str,
        cancellation: OwnedPromptCancellation,
    ) {
        if let Some(next) = cancellation.dispatch {
            self.spawn_prompt_dispatch(next, self.provider_runtime_lanes.clone());
        } else {
            self.retire_stale_local_run_after_turn_end(session_id, agent_id)
                .await;
        }
        if cancellation.queue_head_deferred {
            Box::pin(self.advance_project_queued_prompt_after_settlement(session_id, agent_id))
                .await;
        }
    }
}
