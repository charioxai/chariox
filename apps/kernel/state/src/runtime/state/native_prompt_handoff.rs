//! MP-08 / MP-10 / MP-11: shared conversation handoff for directly typed native turns.
use super::*;

impl crate::app::NativePromptHandoffPolicy for KernelRuntimeOwnedState {
    fn prepare_context(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt_id: &str,
        steering: bool,
        base: String,
        handoff_room: Option<usize>,
    ) -> Result<String, DaemonError> {
        self.prepare_context_with_reserve(crate::app::NativeContextRequest {
            session_id,
            agent_id,
            run_id,
            prompt_id,
            steering,
            base,
            handoff_room,
            reserved_bytes: 0,
        })
    }

    fn prepare_context_with_reserve(
        &self,
        request: crate::app::NativeContextRequest<'_>,
    ) -> Result<String, DaemonError> {
        let crate::app::NativeContextRequest {
            session_id,
            agent_id,
            run_id,
            prompt_id,
            steering,
            base,
            handoff_room,
            reserved_bytes,
        } = request;
        self.room_secret_observations.require(session_id, false)?;
        // SessionStart updates the store before UserPromptSubmit; the pump's
        // earlier run snapshot may still describe the previous native session.
        let run = self.ensure_provider_run_in_session(session_id, run_id)?;
        if run.agent_instance_id() != Some(agent_id) {
            return Err(DaemonError::LocalTransport {
                operation: "claude_native_handoff",
                message: "Native context run does not own this agent".into(),
            });
        }
        let base = self.room_secret_observations.scrub(session_id, base)?;
        let handoff =
            self.context_handoff_for_dispatch(session_id, agent_id, &run, prompt_id, steering)?;
        let hidden = match handoff {
            Some(handoff) => {
                let handoff =
                    self.revalidate_context_handoff(handoff, session_id, agent_id, prompt_id)?;
                let room = crate::provider::claude_native_hidden_context_room(&base)
                    .saturating_sub(reserved_bytes);
                let rendered = match handoff_room {
                    Some(prepared) => handoff.render_switch_hidden(room.min(prepared)),
                    None => handoff.render_hidden(room),
                };
                if rendered.is_empty() {
                    return Err(DaemonError::ProviderProtocol {
                        provider_run_id: run_id.into(),
                        operation: "claude_hidden_context_size",
                        message:
                            "Native hidden context leaves no room for the conversation handoff"
                                .into(),
                    });
                }
                rendered
            }
            None => String::new(),
        };
        let context = [base.trim(), hidden.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        self.room_secret_observations.scrub(session_id, context)
    }

    fn scrub_context(&self, session_id: &str, context: String) -> Result<String, DaemonError> {
        self.room_secret_observations.scrub(session_id, context)
    }

    fn protect_inputs(
        &self,
        session_id: &str,
        prompt: String,
        hidden: String,
        attachments: Vec<crate::session::PromptAttachment>,
    ) -> Result<(String, String, Vec<crate::session::PromptAttachment>), DaemonError> {
        let (hidden, attachments) = self
            .room_secret_observations
            .scrub_prompt_inputs(session_id, (hidden, attachments))?;
        Ok((prompt, hidden, attachments))
    }

    fn rejected(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let run = self.ensure_provider_run_in_session(session_id, run_id)?;
        let session = self.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(None);
        };
        if run.agent_instance_id() != Some(agent_id)
            || prompt.id() != prompt_id
            || prompt.is_external()
        {
            return Ok(None);
        }
        let message = crate::app::CLAUDE_NATIVE_CONTEXT_REJECTION_MESSAGE;
        if prompt.workflow_run_id().is_some() {
            self.workflow_fail_provider_prompt_without_queue_advance(
                session_id,
                &prompt,
                Some(run_id),
                message,
            )?;
        }
        let failure = crate::provider::TurnOutcome::classify(run.adapter_key(), message);
        if let Some(failed) = self.fail_local_prompt_without_advance_with_termination_if_matches(
            session_id,
            agent_id,
            Some(run_id),
            Some(prompt_id),
            None,
            failure.clone(),
        )? {
            self.record_provider_failure_output(session_id, run_id, agent_id, message);
            self.record_failed_request(session_id, run_id, agent_id, &prompt, Some(&failure));
            self.agent_store.clear_local_prompt_error(agent_id)?;
            self.agent_store
                .set_agent_state(agent_id, crate::agent::AgentState::Idle)?;
            let _ = self.session_snapshot(session_id)?;
            return Ok(Some(failed.completion.completed));
        }
        Ok(None)
    }

    fn accepted(&self, session_id: &str, agent_id: &str, run_id: &str) -> Result<(), DaemonError> {
        let run = self.ensure_provider_run_in_session(session_id, run_id)?;
        self.consume_pending_context_handoff(session_id, agent_id, &run);
        Ok(())
    }

    fn note_turn_work(&self, run_id: &str, active_prompt: Option<&str>) {
        self.background_holds
            .note_output_of_run(run_id, active_prompt);
    }

    fn turn_ends_at_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) {
        // The task settles only after the prompt is complete; a kernel that stops in between
        // must still find the continuation the loader turn was promised.
        if !self.config_projection.snapshot().room_agent_tools
            || self.provider_run_projection.is_leased_provider_run(run_id)
        {
            return;
        }
        let bound = self
            .ensure_agent_task(session_id, agent_id, prompt, Some(run_id))
            .and_then(|()| {
                self.bind_owed_catalog_continuation(session_id, agent_id, prompt.id(), run_id)
            });
        if let Err(error) = bound {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "the continuation a stopped loader turn was promised is not durable yet",
                serde_json::json!({"session_id": session_id, "agent_id": agent_id,
                    "prompt_id": prompt.id(), "error": error.to_string()}),
            );
        }
    }
}

impl KernelRuntimeOwnedState {
    /// MP-08 / MP-10 / MP-11: protect all native dispatch fields under the Room barrier.
    pub fn protect_native_dispatch(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        handoff: Option<PendingAgentContextHandoff>,
    ) -> Result<
        (
            crate::app::KernelPromptDispatch,
            Option<PendingAgentContextHandoff>,
        ),
        DaemonError,
    > {
        let mut protected = dispatch.clone();
        let (hidden, attachments) = self.room_secret_observations.scrub_prompt_inputs(
            &dispatch.session_id,
            (protected.hidden_system_context, protected.attachments),
        )?;
        protected.hidden_system_context = hidden;
        protected.attachments = attachments;
        let handoff = handoff
            .map(|handoff| {
                self.revalidate_context_handoff(
                    handoff,
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                )
            })
            .transpose()?;
        Ok((protected, handoff))
    }
}
