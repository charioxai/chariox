// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-10/MP-11: Project-aware queue promotion through normal provider activation.
use super::owned::OwnedPromptCompletion;
use super::*;

#[derive(Default)]
pub struct QueuedStartTimeoutState {
    noticed_prompts: BTreeMap<(String, String), String>,
    retry_scheduled: BTreeSet<(String, String)>,
}

impl QueuedStartTimeoutState {
    fn mark_noticed(&mut self, session_id: &str, agent_id: &str, prompt_id: &str) -> bool {
        let key = (session_id.to_string(), agent_id.to_string());
        if self
            .noticed_prompts
            .get(&key)
            .is_some_and(|seen| seen == prompt_id)
        {
            return false;
        }
        self.noticed_prompts.insert(key, prompt_id.to_string());
        true
    }

    fn clear_agent(&mut self, session_id: &str, agent_id: &str) {
        self.noticed_prompts
            .remove(&(session_id.to_string(), agent_id.to_string()));
    }

    fn schedule_retry(&mut self, session_id: &str, agent_id: &str) -> bool {
        self.retry_scheduled
            .insert((session_id.to_string(), agent_id.to_string()))
    }

    fn finish_retry(&mut self, session_id: &str, agent_id: &str) {
        self.retry_scheduled
            .remove(&(session_id.to_string(), agent_id.to_string()));
    }
}

impl KernelRuntimeOwnedState {
    pub fn project_prompt_provider_requires_resolution(
        &self,
        session: &crate::session::RuntimeSession,
        run: &crate::provider::RuntimeProviderRun,
    ) -> bool {
        if run.project_environment_revision().is_some() {
            return true;
        }
        // A failed manifest read must defer rather than reuse stale inputs.
        let Some(project) = self.session_store.environment_project(session) else {
            return false;
        };
        let config = self.config_projection.snapshot();
        !matches!(
            crate::project_environment::ProjectEnvironmentStore::new(
                &config.private_runtime_state_root(),
            )
            .load(project.id()),
            Ok(None)
        )
    }

    /// A run that becomes ready looks into its agent's queue once. The record says what it saw
    /// there, so a prompt queued just afterwards can be told from one that was waiting.
    pub fn log_ready_run_queue_look(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        agent_id: &str,
    ) {
        let Ok(session) = self.session_store.get_session(run.session_id()) else {
            return;
        };
        crate::logging::info_with_fields(
            "daemon.provider",
            "ready provider run looks into its agent's queue",
            serde_json::json!({
                "session_id": run.session_id(),
                "agent_id": agent_id,
                "provider_run_id": run.id(),
                "queued_prompts": self
                    .prompt_state_owner
                    .queued_prompt_count_for_agent(&session, agent_id),
                "turn_active": self
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .is_some(),
            }),
        );
    }
}

impl KernelRuntimeState {
    pub fn spawn_idle_local_prompt_queue_promotion(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if self
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
            .is_some()
            && self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_none()
        {
            let state = self.clone();
            let session_id = session_id.to_string();
            let agent_id = agent_id.to_string();
            tokio::spawn(async move {
                state
                    .advance_project_queued_prompt_after_settlement(&session_id, &agent_id)
                    .await;
            });
        }
        Ok(())
    }

    pub async fn complete_local_prompt_with_queued_advance_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        next: &crate::session::PromptQueueItem,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        let completion = self
            .owned
            .complete_local_prompt_with_queued_advance_if_matches(
                session_id,
                agent_id,
                provider_run_id,
                next,
                expected_prompt_id,
            )?;
        let Some(mut completion) = completion else {
            return Ok(None);
        };
        if completion.completion.started_next.is_none() {
            let session = self.owned.session_store.get_session(session_id)?;
            let run_stale = self
                .owned
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .is_some_and(|run| {
                    self.owned.agent_store.get_agent(agent_id).ok().map_or_else(
                        || run.settings_stale(),
                        |agent| {
                            super::agent_settings_change::run_profile_is_stale_for_agent(
                                &run, &agent,
                            )
                        },
                    )
                });
            let needs_resolution = self
                .owned
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .is_some_and(|run| {
                    self.owned
                        .project_prompt_provider_requires_resolution(&session, &run)
                });
            if run_stale {
                self.retire_stale_local_run_after_turn_end(session_id, agent_id)
                    .await;
            }
            if run_stale || needs_resolution {
                completion.completion.started_next = self
                    .advance_project_queued_prompt_after_settlement(session_id, agent_id)
                    .await;
            }
        }
        Ok(Some(completion))
    }

    pub async fn advance_project_queued_prompt_after_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::session::PromptQueueItem> {
        self.owned
            .expire_queued_agent_notifications(
                session_id,
                agent_id,
                crate::session::unix_epoch_ms(),
            )
            .ok()?;
        loop {
            let session = self.owned.session_store.get_session(session_id).ok()?;
            // Settlement, profile completion and ordinary backlog retries share
            // this guard. Failed/cancelled preparation drops it without losing work.
            let promotion = self
                .owned
                .prompt_state_owner
                .try_claim_idle_queue_promotion(&session, agent_id)?;
            let mut waiting_for_launch = false;
            let mut activated_head = false;
            let mut vault_refused_head = None;
            let mut stopped_head = None;
            let mut head_prompt_id = None;
            let result: Result<Option<crate::session::PromptQueueItem>, DaemonError> = async {
                loop {
                    let mut queue_cancels =
                        super::vault_unlock_requests::subscribe_queued_prompt_cancellations(
                            session_id, agent_id,
                        );
                    self.owned
                        .prune_non_runnable_queued_workflow_prompts(session_id, agent_id)?;
                    let session = self.owned.session_store.get_session(session_id)?;
                    let Some(queued) = self
                        .owned
                        .prompt_state_owner
                        .peek_next_queued_prompt(&session, agent_id)
                    else {
                        self.owned
                            .queued_start_timeouts
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .clear_agent(session_id, agent_id);
                        return Ok(None);
                    };
                    head_prompt_id = Some(queued.id().to_string());
                    if self
                        .owned
                        .hold_queued_provider_turn(&session, agent_id, &queued)?
                    {
                        return Ok(None);
                    }
                    // Retire any stale idle run cleanly (and finish process reaping) before
                    // launching the replacement provider run for this queued prompt.
                    self.retire_stale_local_run_for_next_turn(session_id, agent_id, false)
                        .await?;
                    let (started, fresh_context) = match self
                        .with_project_prompt_environment_until_cancelled(
                            session_id,
                            agent_id,
                            super::runtime_vault_unlock_state::VAULT_START_QUEUED_PROMPT,
                            super::runtime_vault_unlock_state::QueuedPromptVaultWait {
                                prompt_id: queued.id(),
                                cancellations: &mut queue_cancels,
                            },
                            |app| {
                                crate::app::KernelAgentService::new(app)
                                    .start_queued_prompt_provider_run(session_id, agent_id, &queued)
                            },
                        )
                        .await
                    {
                        Ok(started) => started,
                        Err(
                            refusal @ DaemonError::VaultUnlock {
                                code: "vault_unlock_declined",
                                ..
                            },
                        ) => {
                            vault_refused_head = Some((queued.id().to_string(), refusal));
                            return Ok(None);
                        }
                        Err(DaemonError::VaultUnlock {
                            code: super::runtime_vault_unlock_state::VAULT_UNLOCK_WITHDRAWN,
                            ..
                        }) => {
                            continue;
                        }
                        Err(DaemonError::WorkflowRunNotFound { .. })
                            if self.owned.prune_non_runnable_queued_workflow_prompts(
                                session_id, agent_id,
                            )? > 0 =>
                        {
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    let _starting_guard =
                        started.starting_target().map(|(session_id, agent_id)| {
                            self.owned
                                .session_projection
                                .begin_starting_prompt_run(session_id, agent_id)
                        });
                    let mut provider_run_id =
                        match self.finish_prompt_provider_start(started).await? {
                            PromptProviderStart::Live(provider_run_id) => provider_run_id,
                            PromptProviderStart::Stopped(by) => {
                                stopped_head = Some((queued.id().to_string(), by));
                                return Ok(None);
                            }
                        };
                    if fresh_context {
                        provider_run_id = self
                            .with_app_side_effect(|app| {
                                crate::app::workflow_runtime::bind_workflow_prompt_provider_run(
                                    app,
                                    session_id,
                                    agent_id,
                                    &queued,
                                    fresh_context,
                                    provider_run_id,
                                )
                            })
                            .await?;
                    }
                    let run = self.owned.provider_store.get_run(&provider_run_id)?;
                    if run.state() == crate::provider::ProviderRunState::Starting {
                        waiting_for_launch = true;
                        return Ok(None);
                    }
                    let Some(dispatch) = self.owned.advance_queued_prompt_dispatch_for_head(
                        session_id,
                        agent_id,
                        &provider_run_id,
                        Some(queued.id()),
                    )?
                    else {
                        let current = self.owned.session_store.get_session(session_id)?;
                        let changed = self
                            .owned
                            .prompt_state_owner
                            .peek_next_queued_prompt(&current, agent_id)
                            .is_some_and(|head| head.id() != queued.id());
                        let idle = self
                            .owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&current, agent_id)
                            .is_none();
                        if changed && idle {
                            continue;
                        }
                        return Ok(None);
                    };
                    activated_head = true;
                    self.owned
                        .queued_start_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clear_agent(session_id, agent_id);
                    // Worker workflow context is indexed by the original queued id,
                    // before activation assigned the prompt its fresh mirror id.
                    self.with_app_side_effect(|app| {
                        crate::app::RemoteLeaseRuntime::new(app).activate_leased_workflow_prompt(
                            queued.id(),
                            queued.created_at_ms(),
                            &provider_run_id,
                        );
                    })
                    .await;
                    let started = self.owned.prompt_state_owner.active_prompt_for_agent(
                        &self.owned.session_store.get_session(session_id)?,
                        agent_id,
                    );
                    if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                        let _ = self.fail_prompt_dispatch(dispatch, error).await;
                        return Ok(None);
                    }
                    return Ok(started);
                }
            }
            .await;
            #[cfg(any(test, feature = "test-support"))]
            if waiting_for_launch {
                if let Some((entered, release)) = &self.queue_promotion_exit_probe {
                    entered.notify_one();
                    release.notified().await;
                }
            }
            // Readiness may have skipped its advance while this claim was held.
            // Drop first: later readiness owns the normal path; an already-ready
            // run is retried here under a fresh claim, closing both sides of the race.
            drop(promotion);
            // A Stop during the start ends this prompt's turn; the prompts behind it still run.
            if let Some((queue_id, stopped_by)) = stopped_head {
                let _ = self
                    .with_app_side_effect(|app| {
                        crate::app::RemoteLeaseRuntime::new(app)
                            .settle_queued_leased_prompt_steers(&queue_id, false)
                    })
                    .await;
                match self.settle_queued_prompt_of_stopped_start(
                    session_id, agent_id, &queue_id, stopped_by,
                ) {
                    Ok(true) => continue,
                    Ok(false) => return None,
                    Err(error) => {
                        self.owned.record_internal_notice(
                            session_id,
                            None,
                            self.owned
                                .attachment_store
                                .list_session_attachment_ids(session_id),
                            format!("The stopped prompt could not be ended: {error}"),
                        );
                        return None;
                    }
                }
            }
            // Cancellation can settle the activated turn while dispatch awaits and
            // lose its wake against this claim. Hand its idle successor off now.
            if activated_head
                && self
                    .owned
                    .session_store
                    .get_session(session_id)
                    .is_ok_and(|session| {
                        self.owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, agent_id)
                            .is_none()
                            && self
                                .owned
                                .prompt_state_owner
                                .peek_next_queued_prompt(&session, agent_id)
                                .is_some()
                    })
            {
                continue;
            }
            if waiting_for_launch
                && self
                    .owned
                    .provider_store
                    .get_run_for_agent(session_id, agent_id)
                    .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                continue;
            }
            if let Some((prompt_id, refusal)) = vault_refused_head {
                let _ = self
                    .with_app_side_effect(|app| {
                        crate::app::RemoteLeaseRuntime::new(app)
                            .settle_queued_leased_prompt_steers(&prompt_id, false)
                    })
                    .await;
                match self
                    .owned
                    .end_queued_prompt_without_vault(session_id, agent_id, &prompt_id, &refusal)
                {
                    // End any admitted task (or catalog continuation) bound to the prompt, and fail
                    // any workflow step waiting on it, with the Vault refusal reason.
                    Ok(Some(ended)) => {
                        self.end_queued_prompt_task_without_vault(
                            session_id, agent_id, &ended, &refusal,
                        )
                        .await;
                        match self.owned.workflow_fail_prompt_needing_help(
                            session_id,
                            &ended,
                            &refusal.to_string(),
                        ) {
                            Ok(dispatches) => self.spawn_workflow_prompt_dispatches(dispatches),
                            Err(error) => self.owned.record_internal_notice(
                                session_id,
                                None,
                                self.owned
                                    .attachment_store
                                    .list_session_attachment_ids(session_id),
                                format!("The workflow step of an ended queued prompt was not settled: {error}"),
                            ),
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.owned.record_error_notice(
                            session_id,
                            None,
                            self.owned
                                .attachment_store
                                .list_session_attachment_ids(session_id),
                            format!(
                                "Your message is still waiting after Vault unlock was refused: {}",
                                crate::error::person_error_message(&error)
                            ),
                        );
                        return None;
                    }
                }
                continue;
            }
            return match result {
                Ok(started) => started,
                Err(error) => {
                    if let Some(notice) =
                        super::prompt_dispatch::queued_pre_start_timeout_notice(&error)
                    {
                        crate::logging::warn_with_fields(
                            "daemon.prompt_queue",
                            "queued prompt start waited past pre-start limit; keeping queued",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "prompt_id": head_prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                        let should_notice = head_prompt_id.as_deref().is_some_and(|prompt_id| {
                            self.owned
                                .queued_start_timeouts
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .mark_noticed(session_id, agent_id, prompt_id)
                        });
                        if should_notice {
                            if let Some(handle) =
                                self.owned.record_notice_for_agent_nonblocking_history(
                                    session_id,
                                    None,
                                    Some(agent_id),
                                    self.owned
                                        .attachment_store
                                        .list_session_attachment_ids(session_id),
                                    notice,
                                )
                            {
                                let _ =
                                    tokio::time::timeout(Duration::from_millis(200), handle).await;
                            }
                        }
                        if !self.is_shutting_down()
                            && self
                                .owned
                                .queued_start_timeouts
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .schedule_retry(session_id, agent_id)
                        {
                            let state = self.clone();
                            let session_id = session_id.to_string();
                            let agent_id = agent_id.to_string();
                            let delay = super::prompt_dispatch::pre_start_app_lock_timeout()
                                .min(super::prompt_dispatch::pre_start_history_flush_timeout())
                                .min(Duration::from_secs(2));
                            tokio::spawn(async move {
                                tokio::time::sleep(delay).await;
                                state
                                    .owned
                                    .queued_start_timeouts
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .finish_retry(&session_id, &agent_id);
                                if !state.is_shutting_down() {
                                    let _ = state.spawn_idle_local_prompt_queue_promotion(
                                        &session_id,
                                        &agent_id,
                                    );
                                }
                            });
                        }
                        return None;
                    }
                    self.owned.record_error_notice(
                        session_id,
                        None,
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(session_id),
                        format!(
                            "Your message is still waiting while preparing Project files: {}",
                            crate::error::person_error_message(&error)
                        ),
                    );
                    None
                }
            };
        }
    }

    async fn end_queued_prompt_task_without_vault(
        &self,
        session_id: &str,
        agent_id: &str,
        ended: &crate::session::PromptQueueItem,
        refusal: &DaemonError,
    ) {
        if self.owned.config_projection.snapshot().room_agent_tools {
            let reason = crate::secret_redaction::redact_secrets(&refusal.to_string()).into_owned();
            let settlement = match self
                .owned
                .durable_state_store
                .agent_turn_or_continuation_task(session_id, agent_id, ended.id())
            {
                Ok(Some(task)) => {
                    match crate::durable_state::agent_lifecycle::end_failed_prompt_turn(
                        &self.owned.durable_state_store,
                        &task,
                        ended.id(),
                        reason.clone(),
                    ) {
                        Ok(Some(failed)) => Some((failed, false)),
                        Ok(None) => None,
                        Err(error) => {
                            self.owned.record_internal_notice(
                                session_id,
                                None,
                                self.owned
                                    .attachment_store
                                    .list_session_attachment_ids(session_id),
                                format!(
                                    "The task of an ended queued prompt was not settled: {error}"
                                ),
                            );
                            None
                        }
                    }
                }
                Ok(None) => None,
                Err(error) => {
                    self.owned.record_internal_notice(
                        session_id,
                        None,
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(session_id),
                        format!("The task of an ended queued prompt was not found: {error}"),
                    );
                    None
                }
            };
            if let Some(settlement) = settlement {
                let failure = crate::provider::TurnOutcome::new(
                    crate::provider::TurnOutcomeKind::Other,
                    false,
                    &reason,
                );
                if let Err(error) = Box::pin(self.finish_failed_agent_task_settlement(
                    Some(settlement),
                    ended,
                    Some(&failure),
                ))
                .await
                {
                    self.owned.record_internal_notice(
                        session_id,
                        None,
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(session_id),
                        format!(
                            "The task settlement of an ended queued prompt did not finish: {error}"
                        ),
                    );
                }
            }
        }
        self.owned
            .release_unsent_agent_events(session_id, std::slice::from_ref(ended));
    }
}
