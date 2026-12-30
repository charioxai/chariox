// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Agent command execution once a command has entered an agent lane.

use crate::app::{KernelPreparedPromptSubmission, KernelPromptSubmission};
use crate::error::DaemonError;
use crate::local::LocalDaemonResponse;
use crate::runtime::agent_prompt_service::AgentPromptCommandService;
use crate::runtime::projection::{
    publish_session_runtime_projection, AgentRuntimeProjectionStore, SessionStateProjectionStore,
};
use crate::session::{PromptCompletion, PromptIdAllocator, PromptQueueItem, PromptStatus};

use super::command_lane::PromptSubmitResponseMode;
use super::prompt_attachment_materialization::{
    materialize_inline_prompt_attachments_tracked, StagedPromptAttachmentGuard,
};
use super::AgentCommand;

#[derive(Clone)]
pub struct AgentRuntimeCommandExecutor {
    prompt_commands: AgentPromptCommandService,
    session_projection: SessionStateProjectionStore,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    _prompt_id_allocator: PromptIdAllocator,
}

impl AgentRuntimeCommandExecutor {
    pub fn new(
        prompt_commands: AgentPromptCommandService,
        session_projection: SessionStateProjectionStore,
        agent_runtime_projection: AgentRuntimeProjectionStore,
        prompt_id_allocator: PromptIdAllocator,
    ) -> Self {
        Self {
            prompt_commands,
            session_projection,
            agent_runtime_projection,
            _prompt_id_allocator: prompt_id_allocator,
        }
    }

    pub fn with_agent_user(mut self, agent_user: Option<String>) -> Self {
        self.prompt_commands = self.prompt_commands.with_agent_user(agent_user);
        self
    }

    pub fn sent_by(mut self, from_an_agent: bool, from_a_guest: bool) -> Self {
        self.prompt_commands = self.prompt_commands.sent_by(from_an_agent, from_a_guest);
        self
    }

    pub fn with_external_authority(
        &self,
        grant_id: String,
        request: crate::local::LocalDaemonRequest,
        sudo_binding: Option<(String, String)>,
    ) -> Self {
        let mut executor = self.clone();
        executor.prompt_commands =
            self.prompt_commands
                .with_external_authority(grant_id, request, sudo_binding);
        executor
    }

    // MP-08 / MP-10 / MP-11: select before constructing a handler future.
    // An async match embeds every command's future in the agent lane and can
    // overflow an ordinary thread before the cold-prompt authorization check.
    pub fn execute(
        &self,
        command: AgentCommand,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + '_>,
    > {
        if let Err(error) = self.prompt_commands.authorize_command() {
            return Box::pin(async move { Err(error) });
        }
        match command {
            AgentCommand::SubmitPrompt {
                request,
                skill_selections,
                user_skill_syntax,
                trace_id,
                operation_id,
                operation_fingerprint,
                response_mode,
            } => boxed_agent_handler(|| {
                self.submit_prompt(
                    request,
                    crate::session::SkillIntent {
                        selections: skill_selections,
                        user_syntax: user_skill_syntax,
                        // `submit_prompt` asks who sent it.
                        by_a_guest: false,
                    },
                    trace_id,
                    operation_id,
                    operation_fingerprint,
                    response_mode,
                )
            }),
            AgentCommand::CancelActivePrompt {
                request,
                target_agent_id,
                requester,
            } => boxed_agent_handler(|| {
                self.cancel_active_prompt(request, target_agent_id, requester)
            }),
            AgentCommand::SteerQueuedPrompt { request } => {
                boxed_agent_handler(|| self.steer_queued_prompt(request))
            }
            AgentCommand::SteerActivePrompt {
                request,
                trace_id,
                operation_id,
                operation_fingerprint,
            } => boxed_agent_handler(|| {
                self.steer_active_prompt(request, trace_id, operation_id, operation_fingerprint)
            }),
            AgentCommand::CancelQueuedPrompt { request } => {
                boxed_agent_handler(|| self.cancel_queued_prompt(request))
            }
            AgentCommand::UpdateQueuedPrompt { request } => {
                boxed_agent_handler(|| self.update_queued_prompt(request))
            }
            AgentCommand::CompletePrompt {
                request,
                target_agent_id,
                next_queued_prompt,
            } => boxed_agent_handler(|| {
                self.complete_prompt(request, target_agent_id, next_queued_prompt)
            }),
        }
    }

    async fn submit_prompt(
        &self,
        request: crate::local::SubmitPromptRequest,
        skill_intent: crate::session::SkillIntent,
        trace_id: String,
        operation_id: String,
        operation_fingerprint: String,
        response_mode: PromptSubmitResponseMode,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let crate::session::SkillIntent {
            selections: skill_selections,
            user_syntax: user_skill_syntax,
            by_a_guest: _,
        } = skill_intent;
        let mut timing = crate::runtime::perf_timing::Phases::new();
        let target_agent_id =
            request
                .target_agent_id
                .clone()
                .ok_or_else(|| DaemonError::AgentNotFound {
                    agent_id: "no target agent".to_string(),
                })?;
        // Validate the transport attachment before Meta activation or any other
        // prompt-side effect. A stale browser attachment must fail cleanly
        // instead of leaving an active task with no admitted prompt.
        self.prompt_commands
            .ensure_attachment_in_session(&request.session_id, &request.attachment_id)
            .await?;
        let mut request = request;
        request.prompt =
            crate::prompt_notes::admit(std::mem::take(&mut request.prompt), &request.attachments)?;
        let materialized = materialize_inline_prompt_attachments_tracked(
            &request.session_id,
            &target_agent_id,
            request.attachments,
        )?;
        let materialized_attachments = materialized.attachments;
        let mut attachment_guard = StagedPromptAttachmentGuard::new(materialized.created_files);
        let staged_upload_cache_sources = materialized.staged_upload_cache_sources;
        let meta_slash = crate::runtime::state::parse_meta_slash_command(&request.prompt);
        if let Some(meta_slash) = meta_slash.as_ref() {
            self.prompt_commands
                .record_meta_migration_notice(&request.session_id, &target_agent_id);
            if self
                .prompt_commands
                .session_task_lane_busy(&request.session_id)?
            {
                let (task, session) = self.prompt_commands.enqueue_metaagent_task_with_skills(
                    &request.session_id,
                    &target_agent_id,
                    &request.attachment_id,
                    &meta_slash.task_prompt,
                    materialized_attachments,
                    crate::session::SkillIntent {
                        selections: skill_selections,
                        user_syntax: user_skill_syntax,
                        by_a_guest: self.prompt_commands.is_a_guests(&request.attachment_id),
                    },
                )?;
                attachment_guard.commit();
                self.prompt_commands
                    .cleanup_staged_upload_cache_sources(staged_upload_cache_sources)
                    .await;
                let queued_prompt = PromptQueueItem::new(
                    task.id(),
                    task.source_attachment_id(),
                    task.metaagent_id(),
                    task.task_markdown(),
                    PromptStatus::Queued,
                )
                .with_attachments(task.attachments().to_vec())
                .with_skill_selections(task.skill_selections().to_vec())
                .with_user_skill_syntax(task.user_skill_syntax());
                if response_mode == PromptSubmitResponseMode::Full {
                    publish_session_runtime_projection(
                        &self.session_projection,
                        &self.agent_runtime_projection,
                        &session,
                    );
                }
                return Ok(LocalDaemonResponse::PromptSubmitted {
                    session_id: request.session_id,
                    outcome: crate::session::PromptSubmissionOutcome::Queued {
                        prompt: (&queued_prompt).into(),
                    },
                });
            }
        }
        let consumed_meta_slash = meta_slash.is_some();
        let (provider_prompt, hidden_system_context) = if let Some(meta_slash) = meta_slash {
            self.prompt_commands
                .activate_meta_mode_for_prompt(
                    &request.session_id,
                    &target_agent_id,
                    &meta_slash.task_prompt,
                )
                .await?;
            (
                meta_slash.task_prompt,
                self.prompt_commands.meta_mode_entered_hidden_context()?,
            )
        } else {
            (request.prompt.clone(), String::new())
        };
        let prompt = PromptQueueItem::new(
            format!("pending-draft:{trace_id}"),
            &request.attachment_id,
            &target_agent_id,
            provider_prompt,
            PromptStatus::Queued,
        )
        .with_hidden_system_context(hidden_system_context)
        .with_skill_selections(skill_selections)
        .with_user_skill_syntax(user_skill_syntax)
        .with_durable_operation(operation_id, operation_fingerprint)
        .with_attachments(materialized_attachments);
        timing.mark("prepare");
        let mut prepared = self
            .prompt_commands
            .submit_prepared_prompt(KernelPreparedPromptSubmission {
                session_id: request.session_id.clone(),
                prompt,
                force_queue: false,
                refresh_projection: response_mode == PromptSubmitResponseMode::Full,
            })
            .await?;
        attachment_guard.commit();
        self.prompt_commands
            .cleanup_staged_upload_cache_sources(staged_upload_cache_sources)
            .await;
        timing.mark("admit");
        let mut response_session = prepared.session.clone();
        if !consumed_meta_slash {
            if let Some(updated_session) = self.prompt_commands.start_metaagent_task_for_prompt(
                &request.session_id,
                &target_agent_id,
                &request.prompt,
            )? {
                response_session = updated_session;
            }
        }
        timing.mark("meta_task");
        if response_mode == PromptSubmitResponseMode::Full {
            publish_session_runtime_projection(
                &self.session_projection,
                &self.agent_runtime_projection,
                &response_session,
            );
        }

        timing.mark("publish");
        self.record_submitted_prompt_turn(&prepared, &trace_id);
        timing.mark("active_turn");
        self.spawn_submitted_prompt_dispatches(&mut prepared);

        timing.mark("dispatch_spawn");
        timing.finish("prompt_submit", &trace_id);
        Ok(LocalDaemonResponse::PromptSubmitted {
            session_id: request.session_id,
            outcome: prepared.outcome.into(),
        })
    }

    fn record_submitted_prompt_turn(&self, prepared: &KernelPromptSubmission, trace_id: &str) {
        if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(dispatch)) =
            (&prepared.outcome, prepared.dispatch.as_ref())
        {
            self.prompt_commands.start_active_turn_with_trace_id(
                &dispatch.session_id,
                &dispatch.agent_id,
                prompt.id(),
                &dispatch.provider_run_id,
                trace_id,
            );
        }
    }

    fn spawn_submitted_prompt_dispatches(&self, prepared: &mut KernelPromptSubmission) {
        if let Some(dispatch) = prepared.dispatch.take() {
            self.prompt_commands.spawn_prompt_dispatch(dispatch);
        }
        if let Some(dispatch) = prepared.remote_dispatch.take() {
            self.prompt_commands.spawn_remote_prompt_dispatch(dispatch);
        }
    }

    async fn cancel_active_prompt(
        &self,
        request: crate::local::CancelActivePromptRequest,
        target_agent_id: String,
        requester: String,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Checked first: a Stop past its approved scope cancels nothing, parked or active.
        if let Some(response) =
            self.prompt_commands
                .changed_stop_scope(&request, &target_agent_id, &requester)?
        {
            return Ok(response);
        }
        if let Some(response) = self
            .prompt_commands
            .cancel_parked_agent_task(&request, &target_agent_id)
            .await?
        {
            return Ok(response);
        }
        let prepared = match self
            .prompt_commands
            .cancel_agent_prompt(
                &request.session_id,
                &target_agent_id,
                &request.attachment_id,
                request.expected_prompt_id.as_deref(),
            )
            .await
        {
            Ok(prepared) => prepared,
            // Stop describes the desired idle state; a correlated Stop still
            // reports that its exact prompt is no longer current.
            Err(DaemonError::NoActivePrompt { .. }) if request.expected_prompt_id.is_none() => {
                return Ok(LocalDaemonResponse::NothingToStop {
                    session_id: request.session_id,
                    agent_id: target_agent_id,
                });
            }
            Err(error) => return Err(error),
        };
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &prepared.session,
        );

        if let Some(dispatch) = prepared.dispatch {
            self.prompt_commands.spawn_prompt_abort(dispatch);
        }

        // The turn is stopped and its abort is on its way; what the person approved beside it
        // ends after, so neither a slow nor a failed cancel there keeps the provider running it.
        if let Err(error) = self
            .prompt_commands
            .cancel_listed_parked_agent_tasks(&request, &target_agent_id)
            .await
        {
            tracing::warn!(%error, agent_id = %target_agent_id,
                "a turn's Stop could not end all the work listed with it");
            return Err(crate::durable_state::agent_lifecycle::error(
                "The turn stopped, but some of the work listed with it is still running.",
            ));
        }

        Ok(LocalDaemonResponse::PromptCancelled {
            cancellation: prepared.cancellation.into(),
        })
    }

    async fn steer_queued_prompt(
        &self,
        request: crate::local::SteerQueuedPromptRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let prepared = self
            .prompt_commands
            .steer_queued_prompt(
                &request.session_id,
                &request.target_agent_id,
                &request.attachment_id,
                &request.prompt_id,
            )
            .await?;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &prepared.session,
        );

        Ok(LocalDaemonResponse::QueuedPromptSteered {
            session_id: request.session_id,
            prompt: (&prepared.prompt).into(),
        })
    }

    async fn steer_active_prompt(
        &self,
        mut request: crate::local::SteerActivePromptRequest,
        trace_id: String,
        operation_id: String,
        operation_fingerprint: String,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.prompt_commands
            .ensure_attachment_in_session(&request.session_id, &request.attachment_id)
            .await?;
        request.prompt =
            crate::prompt_notes::admit(std::mem::take(&mut request.prompt), &request.attachments)?;
        let materialized = materialize_inline_prompt_attachments_tracked(
            &request.session_id,
            &request.target_agent_id,
            request.attachments,
        )?;
        request.attachments = materialized.attachments;
        let mut attachment_guard = StagedPromptAttachmentGuard::new(materialized.created_files);
        let staged_upload_cache_sources = materialized.staged_upload_cache_sources;
        let steer = self.prompt_commands.steer_active_prompt(&request).await?;
        if let Some((active_prompt_id, steer)) = steer {
            attachment_guard.commit();
            self.prompt_commands
                .cleanup_staged_upload_cache_sources(staged_upload_cache_sources)
                .await;
            return Ok(LocalDaemonResponse::ActivePromptSteered {
                session_id: request.session_id,
                agent_id: request.target_agent_id,
                active_prompt_id,
                steer_id: steer.id().to_owned(),
                accepted_at_ms: steer.created_at_ms(),
            });
        }

        crate::logging::warn_with_fields(
            "daemon.prompt_steer",
            "steer_active_prompt fell back to queued PromptSubmitted",
            serde_json::json!({
                "session_id": request.session_id,
                "agent_id": request.target_agent_id,
                "expected_active_prompt_id": request.expected_active_prompt_id,
                "trace_id": trace_id,
            }),
        );

        let prompt = PromptQueueItem::new(
            format!("pending-draft:{trace_id}"),
            &request.attachment_id,
            &request.target_agent_id,
            request.prompt,
            PromptStatus::Queued,
        )
        .with_durable_operation(operation_id, operation_fingerprint)
        .with_attachments(request.attachments);
        let mut prepared = self
            .prompt_commands
            .submit_prepared_prompt(KernelPreparedPromptSubmission {
                session_id: request.session_id.clone(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .await?;
        attachment_guard.commit();
        self.prompt_commands
            .cleanup_staged_upload_cache_sources(staged_upload_cache_sources)
            .await;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &prepared.session,
        );
        self.record_submitted_prompt_turn(&prepared, &trace_id);
        self.spawn_submitted_prompt_dispatches(&mut prepared);
        Ok(LocalDaemonResponse::PromptSubmitted {
            session_id: request.session_id,
            outcome: prepared.outcome.into(),
        })
    }

    async fn cancel_queued_prompt(
        &self,
        request: crate::local::CancelQueuedPromptRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let prepared = self
            .prompt_commands
            .cancel_queued_prompt(
                &request.session_id,
                &request.target_agent_id,
                &request.attachment_id,
                &request.prompt_id,
            )
            .await?;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &prepared.session,
        );

        Ok(LocalDaemonResponse::QueuedPromptCancelled {
            session_id: request.session_id,
            prompt: (&prepared.prompt).into(),
        })
    }

    async fn update_queued_prompt(
        &self,
        request: crate::local::UpdateQueuedPromptRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let prepared = self
            .prompt_commands
            .update_queued_prompt(
                &request.session_id,
                &request.target_agent_id,
                &request.attachment_id,
                &request.prompt_id,
                &request.prompt,
            )
            .await?;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &prepared.session,
        );

        Ok(LocalDaemonResponse::QueuedPromptUpdated {
            session_id: request.session_id,
            prompt: (&prepared.prompt).into(),
        })
    }

    async fn complete_prompt(
        &self,
        request: crate::local::CompletePromptRequest,
        target_agent_id: String,
        next_queued_prompt: Option<PromptQueueItem>,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let completion = self
            .prompt_commands
            .complete_agent_prompt(
                &request.session_id,
                &target_agent_id,
                next_queued_prompt.clone(),
            )
            .await?;
        let mut session = self
            .prompt_commands
            .session_snapshot(&request.session_id)
            .await?;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &session,
        );
        debug_assert!(
            completion_started_next_is_compatible(next_queued_prompt.as_ref(), &completion),
            "agent runtime queue-front preview should match compatibility advancement"
        );

        self.prompt_commands
            .inject_metaagent_turn_completion_event(
                &request.session_id,
                &target_agent_id,
                &completion,
            )?;
        session = self
            .prompt_commands
            .session_snapshot(&request.session_id)
            .await?;
        publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            &session,
        );

        Ok(LocalDaemonResponse::PromptCompleted {
            completion: completion.into(),
        })
    }
}

fn completion_started_next_is_compatible(
    next_queued_prompt: Option<&PromptQueueItem>,
    completion: &PromptCompletion,
) -> bool {
    match (next_queued_prompt, completion.started_next.as_ref()) {
        (Some(expected), Some(started)) => {
            // A notification can acquire inbox lines at promotion, after the queue preview.
            let same_input = expected.prompt() == started.prompt()
                || (expected.id() == started.id() && !started.inbox_wakes().is_empty());
            same_input
                && expected.source_attachment_id() == started.source_attachment_id()
                && expected.target_agent_id() == started.target_agent_id()
                && expected.attachments() == started.attachments()
                && started.pending_prompt_id().is_none()
        }
        _ => true,
    }
}

// Keep allocation in a separate frame: unrelated match arms must not reserve
// their stack temporaries in execute or its caller.
#[inline(never)]
fn boxed_agent_handler<'a, F, Fut>(
    factory: F,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + 'a>,
>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + 'a,
{
    Box::pin(factory())
}
