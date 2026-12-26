//! Provider launch failure recovery.
//!
//! Owns notices, failed run cleanup, and remote leased workflow failure forwarding after a
//! provider run fails before it becomes ready.

use super::*;

/// How long the retry of a failed launch waits for the lane of its run.
const PROVIDER_LANE_WAIT: Duration = Duration::from_secs(30);

impl KernelRuntimeState {
    pub async fn fail_provider_launch(
        &self,
        started: &crate::app::StartedProviderLaunch,
        error: &DaemonError,
    ) {
        let _permit = self.provider_runtime_lanes.acquire(started.run.id()).await;
        self.fail_provider_launch_in_lane(started, error).await;
    }

    pub async fn fail_provider_launch_in_lane(
        &self,
        started: &crate::app::StartedProviderLaunch,
        error: &DaemonError,
    ) {
        if self
            .try_provider_launch_auth_recovery(started, &error.to_string())
            .await
            .unwrap_or(false)
        {
            return;
        }
        self.settle_provider_launch_failure_in_lane(started, error, None)
            .await;
    }

    /// Starts the cleanup of every launch failure whose retry is due, each as work of its own for
    /// its run, so a run whose lane is held holds neither the pump nor the retry of another run.
    pub fn schedule_due_provider_launch_failure_retries(&self, now_ms: u64) {
        for provider_run_id in self
            .owned
            .provider_launch_failure_retries
            .due_provider_run_ids(now_ms)
        {
            self.spawn_task_work(
                format!("provider-launch-retry:{provider_run_id}"),
                move |state| async move {
                    state
                        .retry_provider_launch_failure(&provider_run_id, now_ms)
                        .await
                },
            );
        }
    }

    async fn retry_provider_launch_failure(
        &self,
        provider_run_id: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        // The retry is taken only once the lane is held, so a run whose lane stays busy keeps
        // its retry for the next pump.
        let Ok(permit) = tokio::time::timeout(
            PROVIDER_LANE_WAIT,
            self.provider_runtime_lanes.acquire(provider_run_id),
        )
        .await
        else {
            return Err(DaemonError::LocalTransport {
                operation: "retry provider launch failure",
                message: format!(
                    "the lane of provider run `{provider_run_id}` stayed busy for {} s; the retry stays scheduled",
                    PROVIDER_LANE_WAIT.as_secs()
                ),
            });
        };
        let Some(retry) = self
            .owned
            .provider_launch_failure_retries
            .take_due_for(provider_run_id, now_ms)
        else {
            return Ok(());
        };
        let started = retry.started.clone();
        let error = retry.error();
        // The retry is out of the store now: its cleanup runs to its end, whatever the time limit
        // of the work that started it.
        let state = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            state
                .settle_provider_launch_failure_in_lane(&started, &error, Some(retry))
                .await;
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "retry provider launch failure",
            message: error.to_string(),
        })
    }

    async fn settle_provider_launch_failure_in_lane(
        &self,
        started: &crate::app::StartedProviderLaunch,
        error: &DaemonError,
        retry: Option<crate::app::ProviderLaunchFailureRetry>,
    ) {
        let mut advance_workflow_queue = false;
        let pty_tail = self
            .with_app_side_effect(|app| app.pty_mut().early_exit_diagnostic(started.run.id()))
            .await;
        {
            let owned = &self.owned;
            let diagnostic = crate::provider::provider_launch_failure_diagnostic(
                started.run.id(),
                error,
                pty_tail.as_deref(),
            );
            if retry.is_none() {
                crate::logging::error_with_fields(
                    "daemon.app",
                    "provider runtime initialization failed",
                    serde_json::json!({
                        "provider_run_id": started.run.id(),
                        "session_id": started.run.session_id(),
                        "error": error.to_string(),
                        "managed_pty_early_exit_output": pty_tail,
                    }),
                );
                let recipients = owned
                    .attachment_store
                    .list_session_attachment_ids(started.run.session_id());
                owned.record_error_notice(
                    started.run.session_id(),
                    Some(started.run.id()),
                    recipients,
                    diagnostic.clone(),
                );
                if let Ok(run) = owned
                    .provider_store
                    .record_terminal_diagnostic(started.run.id(), diagnostic.clone())
                {
                    owned.provider_run_projection.update(run);
                }
            }
            match clear_failed_provider_resume_state_for_runtime(owned, started, error) {
                Ok(true) => {
                    owned
                        .provider_launch_failure_retries
                        .clear(started.run.id());
                }
                Ok(false) => {
                    crate::logging::warn_with_fields(
                        "durable_state.recovery",
                        "provider launch failure was superseded by a newer durable resume",
                        serde_json::json!({
                            "provider_run_id": started.run.id(),
                            "session_id": started.run.session_id(),
                        }),
                    );
                    owned
                        .provider_launch_failure_retries
                        .clear(started.run.id());
                }
                Err(clear_error) => {
                    crate::logging::error_with_fields(
                        "durable_state.recovery",
                        "failed to durably clear invalid provider resume",
                        serde_json::json!({
                            "provider_run_id": started.run.id(),
                            "session_id": started.run.session_id(),
                            "error": clear_error.to_string(),
                        }),
                    );
                    if crate::durable_state::is_retryable_durable_write_error(&clear_error) {
                        let retry_attempt = retry.as_ref().map(|retry| retry.attempt());
                        let outcome = if let Some(retry) = retry {
                            owned
                                .provider_launch_failure_retries
                                .reschedule(retry, crate::session::unix_epoch_ms())
                        } else if owned.provider_launch_failure_retries.schedule_initial(
                            started,
                            error,
                            crate::session::unix_epoch_ms(),
                        ) {
                            crate::app::ProviderLaunchFailureRetryScheduleOutcome::Scheduled
                        } else {
                            crate::app::ProviderLaunchFailureRetryScheduleOutcome::AlreadyScheduled
                        };
                        match outcome {
                            crate::app::ProviderLaunchFailureRetryScheduleOutcome::Scheduled => {
                                owned.runtime_projection_changes.record_change();
                            }
                            crate::app::ProviderLaunchFailureRetryScheduleOutcome::AlreadyScheduled => {}
                            crate::app::ProviderLaunchFailureRetryScheduleOutcome::Exhausted => {
                                let diagnostic = format!(
                                    "Provider launch `{}` cleanup exhausted {} durable-write attempts; operator intervention is required",
                                    started.run.id(),
                                    retry_attempt.unwrap_or_default(),
                                );
                                crate::logging::error_with_fields(
                                    "durable_state.recovery",
                                    "provider launch failure cleanup retry budget exhausted",
                                    serde_json::json!({
                                        "provider_run_id": started.run.id(),
                                        "session_id": started.run.session_id(),
                                        "attempts": retry_attempt,
                                    }),
                                );
                                let recipients = owned
                                    .attachment_store
                                    .list_session_attachment_ids(started.run.session_id());
                                owned.record_error_notice(
                                    started.run.session_id(),
                                    Some(started.run.id()),
                                    recipients,
                                    diagnostic.clone(),
                                );
                                if let Ok(run) = owned
                                    .provider_store
                                    .record_terminal_diagnostic(started.run.id(), diagnostic)
                                {
                                    owned.provider_run_projection.update(run);
                                }
                            }
                        }
                    }
                    return;
                }
            }
            let durable_active_prompt = started.run.agent_instance_id().and_then(|agent_id| {
                let session = owned
                    .session_store
                    .get_session(started.run.session_id())
                    .ok()?;
                owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .filter(|prompt| prompt.durable_delivery_phase().is_some())
            });
            let leased_context = self
                .with_app_side_effect(|app| {
                    crate::app::RemoteLeaseRuntime::new(app)
                        .leased_workflow_turn_context_for_provider_run(started.run.id())
                })
                .await;
            if leased_context.is_some() {
                if let Some(agent_id) = started.run.agent_instance_id() {
                    if let Err(error) = self
                        .settle_leased_workflow_provider_failure(
                            started.run.session_id(),
                            agent_id,
                            &started.run,
                            &diagnostic,
                            None,
                            crate::provider::TurnOutcome::classify(
                                started.run.adapter_key(),
                                &diagnostic,
                            ),
                        )
                        .await
                    {
                        crate::logging::warn_with_fields(
                            "daemon.provider",
                            "leased provider launch failure settlement failed",
                            serde_json::json!({
                                "provider_run_id": started.run.id(),
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            } else if durable_active_prompt.is_some() {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "preserving durable prompt after provider launch failure",
                    serde_json::json!({
                        "session_id": started.run.session_id(),
                        "agent_id": started.run.agent_instance_id(),
                        "provider_run_id": started.run.id(),
                    }),
                );
            } else if let Some(agent_id) = started.run.agent_instance_id() {
                if let Ok(session) = owned.session_store.get_session(started.run.session_id()) {
                    if let Some(active_prompt) = owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, agent_id)
                    {
                        let _ = self.inject_metaagent_turn_failure_event(
                            started.run.session_id(),
                            agent_id,
                            &active_prompt,
                            Some(started.run.id()),
                            &diagnostic,
                        );
                        if active_prompt.workflow_run_id().is_some()
                            && owned
                                .workflow_fail_provider_prompt_without_queue_advance(
                                    started.run.session_id(),
                                    &active_prompt,
                                    Some(started.run.id()),
                                    &diagnostic,
                                )
                                .is_ok()
                        {
                            advance_workflow_queue = true;
                        }
                        let _ = owned.complete_local_prompt_without_advance(
                            started.run.session_id(),
                            agent_id,
                            Some(started.run.id()),
                        );
                    } else if let Ok(queued_workflow_prompts) = owned
                        .take_queued_workflow_prompts_for_agent(started.run.session_id(), agent_id)
                    {
                        for prompt in queued_workflow_prompts {
                            let _ = self.inject_metaagent_turn_failure_event(
                                started.run.session_id(),
                                agent_id,
                                &prompt,
                                Some(started.run.id()),
                                &diagnostic,
                            );
                            if owned
                                .workflow_fail_provider_prompt_without_queue_advance(
                                    started.run.session_id(),
                                    &prompt,
                                    Some(started.run.id()),
                                    &diagnostic,
                                )
                                .is_ok()
                            {
                                advance_workflow_queue = true;
                            }
                        }
                    }
                }
            }
            let _ = self.retire_provider_run_process(started.run.id()).await;
            owned.provider_store.clear_runtime(started.run.id());
            if let Ok(outcome) = owned
                .provider_store
                .terminate_run_provider_only(started.run.session_id(), started.run.id())
            {
                owned.provider_run_projection.update(outcome.into_run());
            }
            // After the run ended: an admission that queues its prompt only now sees that itself.
            self.drop_leased_prompt_of_failed_start(&started.run, None)
                .await;
            // Only a launch that still holds the Room's active run hands it back to its
            // predecessor: a later launch in the Room (another agent's recovery) has taken it
            // over and keeps it, with its process.
            let previous = started.previous_active_run_id.as_deref().and_then(|id| {
                owned
                    .resumable_provider_run(started.run.session_id(), id)
                    .ok()
            });
            #[cfg(any(test, feature = "test-support"))]
            pause_before_hand_back(started.run.session_id(), started.run.id()).await;
            let _ = owned.hand_back_failed_launch(&started.run, previous);
            if advance_workflow_queue {
                self.spawn_workflow_prompt_dispatches(
                    owned.workflow_maybe_start_next_queued_prompt(started.run.session_id()),
                );
            }
            let _ = owned.session_snapshot(started.run.session_id());
        }
    }
}

/// Test hook: the cleanup of a failed run (named by its Room and run) waits here, after it checked
/// the Room's previous run and before it hands the Room back, until the test lets it go.
#[cfg(any(test, feature = "test-support"))]
type HandBackPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(any(test, feature = "test-support"))]
static HAND_BACK_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), HandBackPause>>,
> = std::sync::LazyLock::new(Default::default);

#[cfg(any(test, feature = "test-support"))]
pub struct HandBackPauseGuard {
    key: (String, String),
    release: Option<tokio::sync::oneshot::Sender<()>>,
}

#[cfg(any(test, feature = "test-support"))]
impl HandBackPauseGuard {
    pub fn release(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for HandBackPauseGuard {
    fn drop(&mut self) {
        HAND_BACK_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
        self.release();
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn pause_hand_back_for_test(
    session_id: impl Into<String>,
    failed_run: impl Into<String>,
) -> (HandBackPauseGuard, tokio::sync::oneshot::Receiver<()>) {
    let key = (session_id.into(), failed_run.into());
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let replaced = HAND_BACK_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key.clone(), (reached_tx, release_rx));
    assert!(
        replaced.is_none(),
        "hand-back pause already registered for {key:?}"
    );
    (
        HandBackPauseGuard {
            key,
            release: Some(release_tx),
        },
        reached_rx,
    )
}

#[cfg(any(test, feature = "test-support"))]
async fn pause_before_hand_back(session_id: &str, failed_run: &str) {
    let pause = HAND_BACK_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&(session_id.to_owned(), failed_run.to_owned()));
    if let Some((reached, release)) = pause {
        let _ = reached.send(());
        let _ = release.await;
    }
}

fn clear_failed_provider_resume_state_for_runtime(
    owned: &KernelRuntimeOwnedState,
    started: &crate::app::StartedProviderLaunch,
    error: &DaemonError,
) -> Result<bool, DaemonError> {
    if crate::app::failed_provider_resume_state_replacement(&started.run, error).is_none() {
        return Ok(true);
    }
    let Some(agent_id) = started.run.agent_instance_id() else {
        return Ok(true);
    };
    let provider = started.run.adapter_key();
    let Some(stale_provider_session_id) = started
        .run
        .resume_state()
        .provider_session_id(provider)
        .map(str::to_string)
    else {
        return Ok(true);
    };
    match owned
        .agent_store
        .clear_provider_resume_state_durably_if_matches(
            &owned.durable_state_store,
            agent_id,
            provider,
            &stale_provider_session_id,
            started.run.id(),
            "failed_provider_resume_state_cleared",
        )? {
        crate::agent::ProviderResumeClearOutcome::Cleared => {}
        crate::agent::ProviderResumeClearOutcome::AlreadyAbsent => return Ok(true),
        crate::agent::ProviderResumeClearOutcome::Superseded { .. }
        | crate::agent::ProviderResumeClearOutcome::Required => return Ok(false),
    }
    owned.record_notice(
        started.run.session_id(),
        Some(started.run.id()),
        owned
            .attachment_store
            .list_session_attachment_ids(started.run.session_id()),
        crate::provider::provider_resume_failure_notice(provider, &stale_provider_session_id)
            .unwrap_or_else(|| {
                format!(
                    "Provider session `{stale_provider_session_id}` is no longer available. Chariox cleared it from the agent profile so the next prompt can start a new durable provider session."
                )
            }),
    );
    Ok(true)
}
