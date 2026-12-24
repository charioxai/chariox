use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::session::MetaagentTaskStatus;

use super::managed_activity_runtime_state::ManagedActivityMutation;
use super::KernelRuntimeState;

pub(crate) struct MetaSlashCommand {
    pub(crate) task_prompt: String,
}

pub(crate) fn parse_meta_slash_command(prompt: &str) -> Option<MetaSlashCommand> {
    let trimmed = prompt.trim_start();
    let rest = trimmed.strip_prefix("/meta")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let task_prompt = rest.trim_start().to_string();
    if task_prompt.is_empty() {
        return None;
    }
    Some(MetaSlashCommand { task_prompt })
}

/// A turn marked as stopping, and what is left to do for its stop. `window` sent the turn.
enum ControlledStop {
    Local(crate::app::KernelPromptAbortDispatch),
    WithoutProvider { prompt_id: String, window: String },
    Leased { prompt_id: String, window: String },
}

/// How often a led agent's turn may slip away while its stop is being marked. Each time means that
/// it ended by itself just then.
const CONTROLLED_STOP_ATTEMPTS: usize = 8;

impl KernelRuntimeState {
    /// Keep rejected task mutations invisible to session readers and activity sampling.
    pub(super) fn mutate_metaagent_task_session(
        &self,
        session_id: &str,
        reason: &str,
        mutate: impl FnOnce(
            &mut crate::session::SessionService,
        ) -> Result<crate::session::RuntimeSession, DaemonError>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let (_, session) = self
            .mutate_metaagent_task_session_with_result(session_id, reason, |sessions| {
                mutate(sessions).map(Some)
            })?
            .expect("required metaagent task mutation must produce a result");
        Ok(session)
    }

    /// Commit an optional task mutation and return caller-owned output with its projection.
    /// `None` is a no-op and therefore must not mutate the session.
    fn mutate_metaagent_task_session_with_result<T>(
        &self,
        session_id: &str,
        reason: &str,
        mutate: impl FnOnce(&mut crate::session::SessionService) -> Result<Option<T>, DaemonError>,
    ) -> Result<Option<(T, crate::session::RuntimeSession)>, DaemonError> {
        self.authorize_current_external_command()?;
        let activity_mutation = self.owned.begin_managed_activity_mutation();
        let committed = self
            .owned
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                self.authorize_current_external_command()?;
                let mut sessions = self.owned.session_store.write();
                let before = sessions.get_session(session_id)?;
                let result = (|| {
                    let Some(result) = mutate(&mut sessions)? else {
                        return Ok(None);
                    };
                    let mut session = sessions.get_session(session_id)?;
                    session.set_agents(self.owned.agent_store.get_session_agents(session_id));
                    self.owned.project_session_runtime_view(&mut session);
                    self.owned.durable_state_store.append_event(
                        "session.updated",
                        Some(session_id.to_string()),
                        serde_json::json!({"session": &session, "reason": reason, "prompt_private_states": session.durable_prompt_private_states()}),
                    )?;
                    Ok(Some((result, session)))
                })();
                if result.is_err() {
                    // Restore under the same write guard, before unrelated writers can intervene.
                    sessions.restore_session(before);
                }
                result
            })?;
        let Some((result, committed)) = committed else {
            return Ok(None);
        };
        activity_mutation.record();
        Ok(Some((
            result,
            self.owned.publish_session_after_durable_mutation(committed),
        )))
    }

    #[cfg(test)]
    pub(super) fn persist_metaagent_task_session_update(
        &self,
        session_id: &str,
        reason: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let activity_mutation = self.owned.begin_managed_activity_mutation();
        self.persist_metaagent_task_session_update_with_activity_mutation(
            session_id,
            reason,
            activity_mutation,
        )
    }

    pub(super) fn persist_metaagent_task_session_update_with_activity_mutation(
        &self,
        session_id: &str,
        reason: &str,
        activity_mutation: ManagedActivityMutation<'_>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session = self
            .owned
            .session_snapshot_without_projection_update(session_id)?;
        self.owned.durable_state_store.append_event(
            "session.updated",
            Some(session_id.to_string()),
            serde_json::json!({
                "session": &session,
                "reason": reason,
                "prompt_private_states": session.durable_prompt_private_states(),
            }),
        )?;
        activity_mutation.record();
        Ok(self.owned.publish_session_after_durable_mutation(session))
    }

    pub(crate) fn session_task_lane_busy(&self, session_id: &str) -> Result<bool, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(session.has_active_session_task() || session.has_pending_session_task())
    }

    #[cfg(test)]
    pub(crate) fn enqueue_metaagent_task(
        &self,
        session_id: &str,
        metaagent_id: &str,
        source_attachment_id: &str,
        task_markdown: &str,
        attachments: Vec<crate::session::PromptAttachment>,
    ) -> Result<
        (
            crate::session::QueuedMetaagentTask,
            crate::session::RuntimeSession,
        ),
        DaemonError,
    > {
        self.enqueue_metaagent_task_with_skills(
            session_id,
            metaagent_id,
            source_attachment_id,
            task_markdown,
            attachments,
            crate::session::SkillIntent {
                selections: vec![],
                user_syntax: false,
                by_a_guest: false,
            },
        )
    }

    // MP-08 / MP-10 / MP-11: preserve Terminal intent without minting model authority.
    pub(crate) fn enqueue_metaagent_task_with_skills(
        &self,
        session_id: &str,
        metaagent_id: &str,
        source_attachment_id: &str,
        task_markdown: &str,
        attachments: Vec<crate::session::PromptAttachment>,
        skill_intent: crate::session::SkillIntent,
    ) -> Result<
        (
            crate::session::QueuedMetaagentTask,
            crate::session::RuntimeSession,
        ),
        DaemonError,
    > {
        let _admission = self.owned.begin_managed_activity_admission()?;
        let (task, session) = self
            .mutate_metaagent_task_session_with_result(
                session_id,
                "metaagent_task_queued",
                |sessions| {
                    sessions
                        .enqueue_metaagent_task_with_skills(
                            session_id,
                            metaagent_id,
                            source_attachment_id,
                            task_markdown,
                            attachments,
                            skill_intent,
                        )
                        .map(Some)
                },
            )?
            .expect("enqueueing a metaagent task must mutate the session");
        Ok((task, session))
    }

    pub(crate) async fn activate_meta_mode_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        task_prompt: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.authorize_current_external_command()?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::LocalTransport {
                operation: "meta_mode.activate",
                message: format!("agent `{agent_id}` is not in session `{session_id}`"),
            });
        }
        self.owned
            .agent_store
            .activate_agent_meta_mode(agent_id, None)?;
        if let Err(error) = self
            .sync_remote_leased_agent_meta_mode(session_id, agent_id, true)
            .await
        {
            self.rollback_meta_prompt_activation(&agent).await;
            return Err(error);
        }
        if let Err(error) = self.authorize_current_external_command() {
            self.rollback_meta_prompt_activation(&agent).await;
            return Err(error);
        }
        if let Err(error) = self
            .reload_agent_provider_for_policy(session_id, agent_id, "meta mode activation")
            .await
        {
            self.rollback_meta_prompt_activation(&agent).await;
            return Err(error);
        }
        if let Err(error) = self.authorize_current_external_command() {
            self.rollback_meta_prompt_activation(&agent).await;
            return Err(error);
        }
        let _admission = self.owned.begin_managed_activity_admission()?;
        let activity_mutation = self.owned.begin_managed_activity_mutation();
        let session_result = {
            let mut sessions = self.owned.session_store.write();
            sessions.start_or_update_metaagent_task(session_id, agent_id, task_prompt)
        };
        let session = match session_result {
            Ok(session) => session,
            Err(error) => {
                drop(activity_mutation);
                drop(_admission);
                let rollback = self.with_external_command_authority(None);
                let _ = rollback
                    .sync_remote_leased_agent_meta_mode(session_id, agent_id, false)
                    .await;
                let _ = self.owned.agent_store.deactivate_agent_meta_mode(agent_id);
                let _ = rollback
                    .reload_agent_provider_for_policy(
                        session_id,
                        agent_id,
                        "meta mode activation rollback",
                    )
                    .await;
                return Err(error);
            }
        };
        let task_id = session
            .metaagent_task(agent_id)
            .map(|task| task.task_id().to_string());
        if let Err(error) = self
            .owned
            .agent_store
            .activate_agent_meta_mode(agent_id, task_id)
        {
            drop(activity_mutation);
            drop(_admission);
            let rollback = self.with_external_command_authority(None);
            let _ = rollback
                .sync_remote_leased_agent_meta_mode(session_id, agent_id, false)
                .await;
            let _ = self.owned.agent_store.deactivate_agent_meta_mode(agent_id);
            let _ = rollback
                .reload_agent_provider_for_policy(
                    session_id,
                    agent_id,
                    "meta mode activation rollback",
                )
                .await;
            return Err(error);
        }
        let session = self.persist_metaagent_task_session_update_with_activity_mutation(
            session_id,
            "metaagent_task_started",
            activity_mutation,
        )?;
        Ok(self.project_metaagent_task_session(session))
    }

    async fn rollback_meta_prompt_activation(&self, original: &crate::agent::AgentInstance) {
        // Compensate only the provisional activation. An expired external
        // grant cannot prevent kernel-owned restoration of the previous mode.
        let rollback = self.with_external_command_authority(None);
        let _ = rollback
            .sync_remote_leased_agent_meta_mode(
                original.session_id(),
                original.id(),
                original.is_metaagent(),
            )
            .await;
        if let Some(mode) = original.meta_mode() {
            let _ = self
                .owned
                .agent_store
                .activate_agent_meta_mode(original.id(), mode.task_id().map(str::to_owned));
        } else {
            let _ = self
                .owned
                .agent_store
                .deactivate_agent_meta_mode(original.id());
        }
        let mut pending = self.owned.pending_provider_reloads.write();
        if pending
            .get(original.id())
            .is_some_and(|reload| reload.provisional_meta_activation)
        {
            pending.remove(original.id());
        }
    }

    pub(crate) async fn deactivate_meta_mode_for_terminal_task(
        &self,
        session_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.authorize_current_external_command()?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id || !agent.is_metaagent() {
            return self.owned.session_store.get_session(session_id);
        }
        let task_attachment_id = self.ensure_metaagent_task_attachment(session_id, &agent)?;
        let _ = self.owned.remove_queued_metaagent_event_prompts_for_agent(
            session_id,
            agent_id,
            &task_attachment_id,
        )?;
        let session = self.owned.session_store.get_session(session_id)?;
        if session
            .queued_metaagent_tasks()
            .iter()
            .any(|task| task.metaagent_id() == agent_id)
        {
            return Ok(session);
        }
        self.sync_remote_leased_agent_meta_mode(session_id, agent_id, false)
            .await?;
        self.authorize_current_external_command()?;
        self.owned
            .agent_store
            .deactivate_agent_meta_mode(agent_id)?;
        let _ = self
            .reload_agent_provider_for_policy(session_id, agent_id, reason)
            .await?;
        self.owned.session_store.get_session(session_id)
    }

    pub(crate) fn meta_mode_entered_hidden_context() -> Result<String, DaemonError> {
        let (context, _manifest) = crate::prompt_assembly::PromptAssemblyService::from_env()?
            .assemble_meta_mode_entered_context()?;
        Ok(context)
    }

    async fn sync_remote_leased_agent_meta_mode(
        &self,
        session_id: &str,
        agent_id: &str,
        active: bool,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::LocalTransport {
                operation: "sync remote leased agent meta mode",
                message: format!("agent `{agent_id}` is not in session `{session_id}`"),
            });
        }
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Ok(());
        };
        let mut config = self.config_snapshot().await;
        if let (Some(relay_url), Some(relay_token)) = (
            remote_execution.relay_url.clone(),
            remote_execution.relay_token.clone(),
        ) {
            config.apply_remote_relay_override(relay_url, relay_token);
        }
        self.authorize_current_external_command()?;
        match tokio::time::timeout(std::time::Duration::from_secs(5), async {
            self.enqueue_leased_worker_request_authorized(
                &config,
                chariox_relay::protocol::ClientTarget {
                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                    daemon_alias: None,
                },
                crate::transport::relay_peer::RelayPeerRequest::UpdateLeasedAgentMetaMode {
                    leased_agent_id: remote_execution.leased_agent_id.clone(),
                    active,
                },
                std::time::Duration::from_secs(5),
                || self.authorize_current_external_command(),
            )
            .await?
            .wait()
            .await
        })
        .await
        {
            Ok(Ok(
                crate::transport::relay_peer::RelayPeerResponse::LeasedAgentMetaModeUpdated {
                    ..
                },
            )) => Ok(()),
            Ok(Ok(other)) => Err(DaemonError::LocalTransport {
                operation: "sync remote leased agent meta mode",
                message: format!("unexpected remote meta mode response: {other:?}"),
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(DaemonError::LocalTransport {
                operation: "sync remote leased agent meta mode",
                message: "timed out waiting for remote worker meta mode update".to_string(),
            }),
        }
    }

    pub(crate) fn start_metaagent_task_for_prompt(
        &self,
        session_id: &str,
        metaagent_id: &str,
        prompt: &str,
    ) -> Result<Option<crate::session::RuntimeSession>, DaemonError> {
        let agent = self.owned.agent_store.get_agent(metaagent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::LocalTransport {
                operation: "metaagent_task_request",
                message: format!("agent `{metaagent_id}` is not in this session"),
            });
        }
        if !agent.is_metaagent() {
            return Ok(None);
        }
        let Some(((), session)) = self.mutate_metaagent_task_session_with_result(
            session_id,
            "metaagent_task_started",
            |sessions| {
                sessions
                    .start_metaagent_task_if_needed(session_id, metaagent_id, prompt)
                    .map(|session| session.map(|_| ()))
            },
        )?
        else {
            return Ok(None);
        };
        Ok(Some(self.project_metaagent_task_session(session)))
    }

    pub(crate) fn inject_orphaned_metaagent_task_event_after_turn(
        &self,
        session_id: &str,
        metaagent_id: &str,
        completion: &crate::session::PromptCompletion,
    ) -> Result<(), DaemonError> {
        let metaagent = self.owned.agent_store.get_agent(metaagent_id)?;
        if metaagent.session_id() != session_id || !metaagent.is_metaagent() {
            return Ok(());
        }
        if completion.started_next.is_some() {
            return Ok(());
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(task) = session.metaagent_task(metaagent.id()) else {
            return Ok(());
        };
        if task.status() != MetaagentTaskStatus::Active {
            return Ok(());
        }
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, metaagent.id())
            .is_some()
        {
            return Ok(());
        }
        if self.metaagent_has_unfinished_controlled_work(&session, &metaagent) {
            return Ok(());
        }
        if self
            .owned
            .metaagent_events
            .has_orphaned_task_event_for_revision(metaagent.id(), task.task_id(), task.revision())
        {
            return Ok(());
        }

        let source_attachment_id =
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(&format!(
                "metaagent-task-orphaned-{}-{}",
                metaagent.id(),
                task.revision()
            ));
        let title = "Metaagent task needs a final decision".to_string();
        let summary = format!(
            "Your last turn ended while task `{}` is still active and no controlled regular agents have active or queued work. Decide the task state now: if it is done, call `chariox.meta.complete_task`; if it cannot be completed after exhausting options, call `chariox.meta.mark_blocked`; otherwise update your plan and continue/delegate the remaining work. Do not answer only in natural language; update the kernel-managed task state through the metaagent runtime tools.",
            task.task_id()
        );
        let dispatches = self.owned.metaagent_event_prompt_for_metaagent(
            session_id,
            &metaagent,
            "metaagent.task.orphaned",
            None,
            &source_attachment_id,
            title,
            summary,
            serde_json::json!({
                "metaagent_id": metaagent.id(),
                "task_id": task.task_id(),
                "task_revision": task.revision(),
                "completed_prompt_id": completion.completed.id(),
                "completed_prompt_source_attachment_id": completion.completed.source_attachment_id(),
            }),
            "runtime".to_string(),
        );
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(())
    }

    pub(crate) fn metaagent_has_unfinished_controlled_work(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
    ) -> bool {
        let activity = self.agent_activity_for_session(session);
        let active_agent_work = self
            .owned
            .agent_store
            .get_session_agents(session.id())
            .into_iter()
            .filter(|agent| !agent.is_metaagent())
            .filter(|agent| agent.parent_agent_id() == Some(metaagent.id()))
            .any(|agent| {
                activity
                    .get(agent.id())
                    .is_some_and(|agent_activity| agent_activity.busy)
                    || self
                        .owned
                        .prompt_state_owner
                        .active_prompt_for_agent(session, agent.id())
                        .is_some()
                    || self
                        .owned
                        .prompt_state_owner
                        .queued_prompt_count_for_agent(session, agent.id())
                        > 0
            });
        active_agent_work
            || session.workflow_runs().iter().any(|run| {
                matches!(
                    run.status(),
                    crate::session::WorkflowRunStatus::Created
                        | crate::session::WorkflowRunStatus::Running
                        | crate::session::WorkflowRunStatus::Waiting
                        | crate::session::WorkflowRunStatus::Completing
                        | crate::session::WorkflowRunStatus::Paused
                ) && session.workflow(run.workflow_id()).is_some_and(|workflow| {
                    workflow.controlled_by_metaagent_id() == Some(metaagent.id())
                })
            })
    }

    pub(crate) async fn execute_metaagent_task_request(
        &self,
        caller_user_id: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.authorize_current_external_command()?;
        match request {
            LocalDaemonRequest::UpdateMetaagentTask(request) => {
                let metaagent = self.ensure_session_metaagent(
                    &request.session_id,
                    &request.metaagent_id,
                    caller_user_id,
                )?;
                if request.task_markdown.is_none() && request.plan_markdown.is_none() {
                    return Err(DaemonError::LocalTransport {
                        operation: "update_metaagent_task",
                        message: "task_markdown or plan_markdown is required".to_string(),
                    });
                }
                let session_id = request.session_id;
                let metaagent_id = request.metaagent_id;
                let task_updated = request.task_markdown.is_some();
                let plan_updated = request.plan_markdown.is_some();
                self.mutate_metaagent_task_session(
                    &session_id,
                    "metaagent_task_updated",
                    |sessions| {
                        if let Some(task_markdown) = request.task_markdown {
                            sessions.update_metaagent_task_markdown(
                                &session_id,
                                &metaagent_id,
                                task_markdown,
                            )?;
                        }
                        if let Some(plan_markdown) = request.plan_markdown {
                            sessions.update_metaagent_plan_markdown(
                                &session_id,
                                &metaagent_id,
                                plan_markdown,
                            )?;
                        }
                        sessions.get_session(&session_id)
                    },
                )?;
                let notification = {
                    let session = self.owned.session_store.get_session(&session_id)?;
                    metaagent_task_update_notification(
                        task_updated,
                        plan_updated,
                        session.metaagent_task(&metaagent_id),
                    )
                };
                self.notify_metaagent_task_changed(&session_id, &metaagent, &notification, true)
                    .await;
                let session = self.owned.session_store.get_session(&session_id)?;
                let session = self.project_metaagent_task_session(session);
                Ok(metaagent_task_response(session, &metaagent_id))
            }
            LocalDaemonRequest::PauseMetaagentTask(request) => {
                let metaagent = self.ensure_session_metaagent(
                    &request.session_id,
                    &request.metaagent_id,
                    caller_user_id,
                )?;
                self.mutate_metaagent_task_session(
                    &request.session_id,
                    "metaagent_task_paused",
                    |sessions| {
                        sessions.set_metaagent_task_status(
                            &request.session_id,
                            &request.metaagent_id,
                            MetaagentTaskStatus::Paused,
                        )
                    },
                )?;
                // The durable task transition has committed. Settle its cancellation
                // under kernel authority even if the initiating grant is revoked.
                let settlement = self.with_external_command_authority(None);
                settlement
                    .cancel_active_metaagent_prompt_if_any(
                        &request.session_id,
                        &metaagent,
                        "pause_metaagent_task",
                    )
                    .await?;
                let session = self.owned.session_store.get_session(&request.session_id)?;
                let session = self.project_metaagent_task_session(session);
                Ok(metaagent_task_response(session, &request.metaagent_id))
            }
            LocalDaemonRequest::ResumeMetaagentTask(request) => {
                let metaagent = self.ensure_session_metaagent(
                    &request.session_id,
                    &request.metaagent_id,
                    caller_user_id,
                )?;
                self.mutate_metaagent_task_session(
                    &request.session_id,
                    "metaagent_task_resumed",
                    |sessions| {
                        sessions.set_metaagent_task_status(
                            &request.session_id,
                            &request.metaagent_id,
                            MetaagentTaskStatus::Active,
                        )
                    },
                )?;
                let queued_prompt = self.owned.prompt_state_owner.peek_next_queued_prompt(
                    &self.owned.session_store.get_session(&request.session_id)?,
                    &request.metaagent_id,
                );
                let queued_task_notification = queued_prompt.as_ref().is_some_and(|prompt| {
                    prompt.prompt()
                        == crate::scheduler::prompt_injection::METAAGENT_EVENT_VISIBLE_PROMPT
                });
                let has_active_prompt = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(
                        &self.owned.session_store.get_session(&request.session_id)?,
                        &request.metaagent_id,
                    )
                    .is_some();
                if queued_prompt.is_some() && !has_active_prompt {
                    if metaagent.remote_execution().is_some() {
                        self.spawn_next_queued_remote_prompt(
                            &request.session_id,
                            &request.metaagent_id,
                        )
                        .await?;
                    } else {
                        let provider_run_id = self
                            .owned
                            .provider_store
                            .get_run_for_agent(&request.session_id, &request.metaagent_id)
                            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                                session_id: request.session_id.clone(),
                            })?
                            .id()
                            .to_string();
                        if let Some(dispatch) = self.owned.advance_next_queued_prompt_dispatch(
                            &request.session_id,
                            &request.metaagent_id,
                            &provider_run_id,
                        )? {
                            self.spawn_prompt_dispatch(
                                dispatch,
                                self.provider_runtime_lanes.clone(),
                            );
                        }
                    }
                }
                if !queued_task_notification {
                    self.notify_metaagent_task_changed(
                        &request.session_id,
                        &metaagent,
                        "The user resumed your task. Re-read the task and plan, then continue from the current state.",
                        false,
                    )
                    .await;
                }
                let session = self.owned.session_store.get_session(&request.session_id)?;
                let session = self.project_metaagent_task_session(session);
                Ok(metaagent_task_response(session, &request.metaagent_id))
            }
            LocalDaemonRequest::AbortMetaagentTask(request) => {
                let metaagent = self.ensure_session_metaagent(
                    &request.session_id,
                    &request.metaagent_id,
                    caller_user_id,
                )?;
                self.mutate_metaagent_task_session(
                    &request.session_id,
                    "metaagent_task_aborted",
                    |sessions| {
                        sessions.abort_metaagent_task(
                            &request.session_id,
                            &request.metaagent_id,
                            request.reason,
                        )
                    },
                )?;
                // The durable task transition has committed. Settle its cancellation
                // under kernel authority even if the initiating grant is revoked.
                let settlement = self.with_external_command_authority(None);
                let own_turn = settlement
                    .cancel_active_metaagent_prompt_if_any(
                        &request.session_id,
                        &metaagent,
                        "abort_metaagent_task",
                    )
                    .await;
                // The agents it leads are stopped although its own stop failed.
                settlement
                    .cancel_controlled_regular_agent_work(
                        &request.session_id,
                        &metaagent,
                        "abort_metaagent_task",
                    )
                    .await?;
                own_turn?;
                let session = settlement
                    .deactivate_meta_mode_for_terminal_task(
                        &request.session_id,
                        &request.metaagent_id,
                        "meta task abort",
                    )
                    .await?;
                self.spawn_workflow_prompt_dispatches(
                    self.owned
                        .workflow_maybe_start_next_queued_prompt(&request.session_id),
                );
                let session = self.project_metaagent_task_session(session);
                Ok(metaagent_task_response(session, &request.metaagent_id))
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "metaagent_task_request",
                message: "unsupported metaagent task request".to_string(),
            }),
        }
    }

    /// Only who acts for the metaagent's owner steers its task; another user's reads as unknown.
    fn ensure_session_metaagent(
        &self,
        session_id: &str,
        metaagent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.owned.agent_store.get_agent(metaagent_id)?;
        if agent.session_id() != session_id
            || !agent.is_metaagent()
            || !self.acts_for_owner(session_id, caller_user_id, agent.owner_user_id())
        {
            return Err(DaemonError::LocalTransport {
                operation: "metaagent_task_request",
                message: format!("agent `{metaagent_id}` is not a metaagent in this session"),
            });
        }
        Ok(agent)
    }

    async fn cancel_controlled_regular_agent_work(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let controlled_agents = self
            .owned
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter(|agent| !agent.is_metaagent())
            .filter(|agent| agent.parent_agent_id() == Some(metaagent.id()))
            .collect::<Vec<_>>();
        // An agent whose stop fails leaves the others to be stopped all the same.
        let mut first_error = None;
        for agent in controlled_agents {
            self.authorize_current_external_command()?;
            if let Err(error) = self.stop_controlled_agent(session_id, agent.id()).await {
                crate::logging::warn_with_fields(
                    "metaagent.task",
                    "failed to cancel controlled worker prompt",
                    serde_json::json!({
                        "operation": operation,
                        "session_id": session_id,
                        "metaagent_id": metaagent.id(),
                        "worker_agent_id": agent.id(),
                        "error": error.to_string(),
                    }),
                );
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Stops the agent's turn and drops what waits behind it. The stop is taken first, so a stop
    /// that fails leaves the waiting messages; they go before the turn ends, so none of them
    /// starts in its place.
    async fn stop_controlled_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let mut stopping = Vec::new();
        let mut result = self.take_controlled_stops(session_id, agent_id, &mut stopping);
        for stop in stopping {
            let finished = self
                .finish_controlled_stop(session_id, agent_id, stop)
                .await;
            result = result.and(finished);
        }
        result
    }

    /// Marks the agent's turn as stopping, then drops the waiting messages. The turn may end by
    /// itself and start a waiting message at any time before: that one is stopped as well.
    fn take_controlled_stops(
        &self,
        session_id: &str,
        agent_id: &str,
        stopping: &mut Vec<ControlledStop>,
    ) -> Result<(), DaemonError> {
        for _ in 0..CONTROLLED_STOP_ATTEMPTS {
            if let Some(turn) = self.running_controlled_prompt(session_id, agent_id)? {
                let Some(stop) = self.begin_controlled_stop(session_id, agent_id, &turn)? else {
                    continue;
                };
                stopping.push(stop);
            }
            self.owned
                .remove_queued_prompts_for_agent(session_id, agent_id)?;
            if self
                .running_controlled_prompt(session_id, agent_id)?
                .is_none()
            {
                return Ok(());
            }
        }
        Err(DaemonError::LocalTransport {
            operation: "stop led agent",
            message: "the agent's turn could not be stopped; try again".to_string(),
        })
    }

    /// The agent's turn, unless it is being stopped already.
    fn running_controlled_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| prompt.status() != crate::session::PromptStatus::Cancelling))
    }

    /// Marks exactly this turn as stopping. The window that sent it may be gone. `None`: it has
    /// ended by itself, or someone else stops it.
    fn begin_controlled_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        turn: &crate::session::PromptQueueItem,
    ) -> Result<Option<ControlledStop>, DaemonError> {
        // Read after the turn: an agent moves only between turns, so while this one goes on it
        // runs where the agent is now.
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let begun = if agent.remote_execution().is_some() {
            self.owned
                .begin_remote_prompt_cancellation_if_matches(
                    session_id,
                    agent.id(),
                    turn.source_attachment_id(),
                    Some(turn.id()),
                )
                .map(|begun| {
                    begun.map(|_| {
                        self.end_stopped_remote_prompt_after_grace(
                            session_id,
                            agent.id(),
                            turn.id(),
                        );
                        ControlledStop::Leased {
                            prompt_id: turn.id().to_string(),
                            window: turn.source_attachment_id().to_string(),
                        }
                    })
                })
        } else {
            match self.owned.cancel_local_prompt_if_matches(
                session_id,
                agent.id(),
                turn.source_attachment_id(),
                Some(turn.id()),
            ) {
                Ok(cancellation) => Ok(cancellation
                    .and_then(|cancellation| cancellation.dispatch)
                    .map(ControlledStop::Local)),
                Err(DaemonError::NoActiveProviderRun { .. }) => {
                    let session = self.owned.session_store.get_session(session_id)?;
                    let begun = self
                        .owned
                        .prompt_state_owner
                        .begin_cancelling_prompt_if_matches(&session, agent.id(), Some(turn.id()));
                    self.owned
                        .store_begun_cancellation(session_id, agent.id(), turn)?;
                    Ok(begun.map(|_| ControlledStop::WithoutProvider {
                        prompt_id: turn.id().to_string(),
                        window: turn.source_attachment_id().to_string(),
                    }))
                }
                Err(error) => Err(error),
            }
        };
        match begun {
            Err(DaemonError::NoActivePrompt { .. }) => Ok(None),
            begun => begun,
        }
    }

    async fn finish_controlled_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        stop: ControlledStop,
    ) -> Result<(), DaemonError> {
        let finished = match stop {
            ControlledStop::Local(dispatch) => {
                self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
                return Ok(());
            }
            ControlledStop::WithoutProvider { prompt_id, window } => self
                .cancel_local_prompt_without_provider(
                    session_id,
                    agent_id,
                    &prompt_id,
                    self.owned.cancel_initiator(&window),
                )
                .await
                .map(|_| ()),
            ControlledStop::Leased { prompt_id, window } => self
                .cancel_remote_agent_prompt_if_matches(
                    session_id,
                    agent_id,
                    &window,
                    Some(&prompt_id),
                    self.external_command_authority.as_ref().map(
                        super::external_command_authority::ExternalCommandAuthority::as_request,
                    ),
                )
                .await
                .map(|_| ()),
        };
        match finished {
            // It ended meanwhile.
            Err(DaemonError::NoActivePrompt { .. }) => Ok(()),
            finished => finished,
        }
    }

    pub(crate) async fn cancel_active_metaagent_prompt_if_any(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, metaagent.id())
        else {
            return Ok(());
        };
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            return Ok(());
        }
        let attachment_id = self.ensure_metaagent_task_attachment(session_id, metaagent)?;
        match self
            .cancel_agent_prompt_if_matches_with_external_authority(
                session_id,
                metaagent.id(),
                &attachment_id,
                Some(active_prompt.id()),
                self.external_command_authority
                    .as_ref()
                    .map(super::external_command_authority::ExternalCommandAuthority::as_request),
            )
            .await
        {
            Ok(cancellation) => {
                if let Some(dispatch) = cancellation.dispatch {
                    self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
                }
                Ok(())
            }
            Err(DaemonError::NoActivePrompt { .. }) => Ok(()),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "metaagent.task",
                    "failed to cancel active metaagent prompt",
                    serde_json::json!({
                        "operation": operation,
                        "session_id": session_id,
                        "metaagent_id": metaagent.id(),
                        "error": error.to_string(),
                    }),
                );
                Err(error)
            }
        }
    }

    async fn notify_metaagent_task_changed(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        prompt_text: &str,
        allow_steer: bool,
    ) {
        let attachment_id = match self.ensure_metaagent_task_attachment(session_id, metaagent) {
            Ok(attachment_id) => attachment_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "metaagent.task",
                    "failed to attach metaagent task notifier",
                    serde_json::json!({
                        "session_id": session_id,
                        "metaagent_id": metaagent.id(),
                        "error": error.to_string(),
                    }),
                );
                return;
            }
        };
        let paused = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| session.metaagent_task(metaagent.id()).cloned())
            .is_some_and(|task| task.status() == MetaagentTaskStatus::Paused);
        let result = self
            .submit_metaagent_task_notification(
                session_id,
                metaagent,
                &attachment_id,
                prompt_text.to_string(),
                allow_steer && !paused,
                paused,
            )
            .await;
        if let Err(error) = result {
            crate::logging::warn_with_fields(
                "metaagent.task",
                "failed to notify metaagent about task change",
                serde_json::json!({
                    "session_id": session_id,
                    "metaagent_id": metaagent.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub(super) fn ensure_metaagent_task_attachment(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
    ) -> Result<String, DaemonError> {
        let client_id = format!("metaagent:{}:task", metaagent.id());
        if let Some(attachment) = self
            .owned
            .attachment_store
            .list_client_attachments(&client_id)
            .into_iter()
            .find(|attachment| attachment.session_id() == session_id)
        {
            return Ok(attachment.id().to_string());
        }
        let attachment = self
            .owned
            .attach(crate::attachment::AttachRequest::for_user(
                session_id,
                client_id,
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
                metaagent.owner_user_id(),
            ))?;
        Ok(attachment.id().to_string())
    }

    fn project_metaagent_task_session(
        &self,
        mut session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        let agents = self.owned.agent_store.get_session_agents(session.id());
        session.set_agents(agents);
        self.owned.update_session_projection(session)
    }
}

fn metaagent_task_response(
    session: crate::session::RuntimeSession,
    metaagent_id: &str,
) -> LocalDaemonResponse {
    let task = session.metaagent_task(metaagent_id).cloned();
    LocalDaemonResponse::MetaagentTaskUpdated { session, task }
}

fn metaagent_task_update_notification(
    task_updated: bool,
    plan_updated: bool,
    task: Option<&crate::session::MetaagentTask>,
) -> String {
    let lead = match (task_updated, plan_updated) {
        (true, true) => {
            "The user edited your task and plan. Re-read both, revise your approach as needed, and continue."
        }
        (true, false) => {
            "The user edited your task. Re-read it, revise your plan as needed, and continue."
        }
        (false, true) => {
            "The user edited your plan. Re-read it and continue from the updated plan."
        }
        (false, false) => "The user edited your task state. Re-read it and continue.",
    };
    let Some(task) = task else {
        return lead.to_string();
    };
    format!(
        "{lead}\n\nUpdated task:\n{}\n\nUpdated plan:\n{}",
        task.task_markdown(),
        task.plan_markdown(),
    )
}

#[cfg(test)]
mod task_notification_tests {
    use super::metaagent_task_update_notification;
    use crate::session::MetaagentTask;

    #[test]
    fn task_edit_notification_carries_the_authoritative_task_and_plan() {
        let mut task = MetaagentTask::new("task-1", "meta-1", "Build the viewer");
        task.update_plan_markdown("1. Inspect\n2. Fix");
        let notification = metaagent_task_update_notification(true, false, Some(&task));

        assert!(notification.contains("Updated task:\nBuild the viewer"));
        assert!(notification.contains("Updated plan:\n1. Inspect\n2. Fix"));
    }
}

#[cfg(test)]
#[path = "metaagent_task_durability_tests.rs"]
mod durability_tests;

#[cfg(test)]
mod tests {
    use super::parse_meta_slash_command;

    #[test]
    fn parse_meta_slash_command_only_matches_first_command_token() {
        let parsed = parse_meta_slash_command("  /meta Build the thing")
            .expect("/meta with task should parse");
        assert_eq!(parsed.task_prompt, "Build the thing");

        assert!(parse_meta_slash_command("/metadata should stay normal").is_none());
        assert!(parse_meta_slash_command("please /meta do this").is_none());
        assert!(parse_meta_slash_command("/meta").is_none());
        assert!(parse_meta_slash_command("/meta\tTabbed task").is_some());
    }
}

#[cfg(test)]
#[path = "metaagent_task_runtime_state/route_tests.rs"]
mod route_tests;
