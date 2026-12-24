//! MP-08/MP-10/MP-11: Project-aware queue promotion through normal provider activation.
use super::owned::OwnedPromptCompletion;
use super::*;

impl KernelRuntimeOwnedState {
    pub(super) fn project_prompt_provider_requires_resolution(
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
}

impl KernelRuntimeState {
    pub(super) fn spawn_idle_local_prompt_queue_promotion(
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

    pub(super) async fn complete_local_prompt_with_queued_advance_if_matches(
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

    pub(super) async fn advance_project_queued_prompt_after_settlement(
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
            let result: Result<Option<crate::session::PromptQueueItem>, DaemonError> = async {
                loop {
                    let mut queue_cancels =
                        super::vault_unlock_requests::subscribe_queued_prompt_cancellations(
                            session_id, agent_id,
                        );
                    let session = self.owned.session_store.get_session(session_id)?;
                    let Some(queued) = self
                        .owned
                        .prompt_state_owner
                        .peek_next_queued_prompt(&session, agent_id)
                    else {
                        return Ok(None);
                    };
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
                        Err(error) => return Err(error),
                    };
                    let starting_run_id = started.provider_run_id().to_string();
                    let mut provider_run_id = match self.finish_prompt_provider_start(started).await
                    {
                        Ok(provider_run_id) => provider_run_id,
                        Err(error) => {
                            let Some(by) = self.start_stopped_by(&starting_run_id) else {
                                return Err(error);
                            };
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
                    // Worker workflow context is indexed by the original queued id,
                    // before activation assigned the prompt its fresh mirror id.
                    self.with_app_side_effect(|app| {
                        crate::app::RemoteLeaseRuntime::new(app)
                            .activate_leased_workflow_prompt(queued.id(), &provider_run_id);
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
            #[cfg(test)]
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
                let ended = self
                    .owned
                    .activate_queued_prompt_of_stopped_start(session_id, agent_id, &queue_id)
                    .and_then(|prompt| {
                        let Some(prompt) = prompt else {
                            return Ok(false);
                        };
                        match self.end_local_turn_without_provider(
                            session_id,
                            agent_id,
                            prompt.id(),
                            stopped_by,
                        ) {
                            Ok(_) | Err(DaemonError::NoActivePrompt { .. }) => {}
                            Err(error) => return Err(error),
                        }
                        self.owned.session_snapshot(session_id)?;
                        Ok(true)
                    });
                match ended {
                    Ok(true) => continue,
                    // It left the queue with its cancelled task; the next one gets its turn.
                    Ok(false)
                        if self.owned.session_store.get_session(session_id).is_ok_and(
                            |session| {
                                self.owned
                                    .prompt_state_owner
                                    .peek_next_queued_prompt(&session, agent_id)
                                    .is_some_and(|head| head.id() != queue_id)
                            },
                        ) =>
                    {
                        continue
                    }
                    Ok(false) => return None,
                    Err(error) => {
                        self.owned.record_notice(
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
                            Err(error) => self.owned.record_notice(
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
                        self.owned.record_notice(
                            session_id,
                            None,
                            self.owned
                                .attachment_store
                                .list_session_attachment_ids(session_id),
                            format!("Queued prompt remained pending after its Vault unlock was refused: {error}"),
                        );
                        return None;
                    }
                }
                continue;
            }
            return match result {
                Ok(started) => started,
                Err(error) => {
                    self.owned.record_notice(
                        session_id,
                        None,
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(session_id),
                        format!(
                        "Queued prompt remained pending while preparing Project inputs: {error}"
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
                            self.owned.record_notice(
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
                    self.owned.record_notice(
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
                    self.owned.record_notice(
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
