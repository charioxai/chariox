use crate::app::{
    KernelPreparedPromptSubmission, KernelPromptAbortDispatch, KernelPromptCancellation,
    KernelPromptDispatch, KernelPromptSubmission, KernelQueuedPromptCancellation,
    KernelQueuedPromptSteer, KernelQueuedPromptUpdate, KernelRemotePromptDispatch,
};
use crate::error::DaemonError;
use crate::provider::ProviderRunOperationLanes;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{PromptCompletion, PromptQueueItem, PromptWriter};

#[derive(Clone)]
pub struct AgentPromptCommandService {
    state: KernelRuntimeState,
    external_authority: Option<(String, crate::local::LocalDaemonRequest)>,
    /// Whom the agent acts for that sent this command; `None` for a terminal and for the kernel.
    agent_user: Option<String>,
    /// The commands come from an agent: their words are not the person's (row 1936).
    from_an_agent: bool,
    /// The commands come from the login of a guest of the Room, or of an agent of theirs.
    from_a_guest: bool,
    provider_runtime_lanes: ProviderRunOperationLanes,
}

#[derive(Clone)]
struct AgentPromptDispatchContext {
    state: KernelRuntimeState,
    provider_runtime_lanes: ProviderRunOperationLanes,
}

impl AgentPromptDispatchContext {
    fn new(state: KernelRuntimeState, provider_runtime_lanes: ProviderRunOperationLanes) -> Self {
        Self {
            state,
            provider_runtime_lanes,
        }
    }

    fn spawn_prompt_dispatch(&self, dispatch: KernelPromptDispatch) {
        self.state
            .spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
    }

    fn spawn_remote_prompt_dispatch(&self, dispatch: KernelRemotePromptDispatch) {
        self.state.spawn_remote_prompt_dispatch(dispatch);
    }

    fn spawn_prompt_abort(&self, dispatch: KernelPromptAbortDispatch) {
        self.state
            .spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
    }
}

impl AgentPromptCommandService {
    pub fn record_meta_migration_notice(&self, session_id: &str, agent_id: &str) {
        self.state
            .record_meta_migration_notice(session_id, agent_id);
    }

    pub fn new(
        state: KernelRuntimeState,
        provider_runtime_lanes: ProviderRunOperationLanes,
    ) -> Self {
        Self {
            state,
            external_authority: None,
            agent_user: None,
            from_an_agent: false,
            from_a_guest: false,
            provider_runtime_lanes,
        }
    }

    pub fn sent_by(mut self, from_an_agent: bool, from_a_guest: bool) -> Self {
        self.from_an_agent = from_an_agent;
        self.from_a_guest = from_a_guest;
        self
    }

    /// Whose words these are: the person's whose phone it is, or those of a guest who may write to the owner's agents
    /// in this Room. The login that sent them decides first: a request can name the owner's client. `None`: the
    /// kernel's own seat.
    fn writer(&self, attachment_id: &str) -> Option<PromptWriter> {
        if self.is_a_guests(attachment_id) {
            Some(PromptWriter::Guest)
        } else if self.from_an_agent {
            Some(PromptWriter::Agent)
        } else {
            self.state
                .is_the_phone_owners_client(attachment_id)
                .then_some(PromptWriter::Person)
        }
    }

    /// Whether a guest of the Room, or an agent of theirs, sent this.
    pub fn is_a_guests(&self, attachment_id: &str) -> bool {
        self.from_a_guest || self.state.is_a_guests_client(attachment_id)
    }

    pub fn with_external_authority(
        &self,
        grant_id: String,
        request: crate::local::LocalDaemonRequest,
        sudo_binding: Option<(String, String)>,
    ) -> Self {
        let mut service = self.clone();
        service.state = self
            .state
            .with_external_command_authority(Some((&grant_id, &request)))
            .with_sudo_binding(sudo_binding);
        service.external_authority = Some((grant_id, request));
        service
    }

    pub fn with_agent_user(mut self, agent_user: Option<String>) -> Self {
        self.agent_user = agent_user;
        self
    }

    pub fn authorize_command(&self) -> Result<(), DaemonError> {
        self.state.authorize_current_external_command()
    }

    fn request_authority(&self) -> Option<(&str, &crate::local::LocalDaemonRequest)> {
        self.external_authority
            .as_ref()
            .map(|(id, request)| (id.as_str(), request))
    }

    pub async fn submit_prepared_prompt(
        &self,
        mut prepared: KernelPreparedPromptSubmission,
    ) -> Result<KernelPromptSubmission, DaemonError> {
        let writer = self.writer(prepared.prompt.source_attachment_id());
        if writer != Some(PromptWriter::Person) {
            prepared.prompt.mark_not_the_persons();
            if let Some(writer) = writer {
                let now = crate::session::unix_epoch_ms();
                prepared.prompt.mark_written_by(writer, now);
            }
        }
        let session_id = prepared.session_id.clone();
        let target_agent_id = prepared.prompt.target_agent_id().to_string();
        let prompt_id = prepared.prompt.id().to_string();
        match self
            .state
            .submit_prepared_prompt_with_external_authority(
                prepared,
                self.request_authority(),
                self.agent_user.as_deref(),
            )
            .await
        {
            Ok(submission) => Ok(submission),
            Err(error) => {
                self.state.record_sub_agent_prompt_admission_failure(
                    &session_id,
                    &target_agent_id,
                    &prompt_id,
                    &error,
                );
                Err(error)
            }
        }
    }

    pub async fn ensure_attachment_in_session(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<(), DaemonError> {
        self.state
            .ensure_attachment_in_session(session_id, attachment_id)
            .await
    }

    pub async fn cancel_agent_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<KernelPromptCancellation, DaemonError> {
        self.ensure_attachment_in_session(session_id, attachment_id)
            .await?;
        self.state
            .cancel_agent_prompt_if_matches_with_external_authority(
                session_id,
                target_agent_id,
                attachment_id,
                expected_prompt_id,
                self.request_authority(),
            )
            .await
    }

    pub fn changed_stop_scope(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
        requester: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.authorize_command()?;
        self.state.changed_stop_scope(request, agent, requester)
    }

    pub async fn cancel_parked_agent_task(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.authorize_command()?;
        self.state.cancel_parked_agent_task(request, agent).await
    }

    pub async fn cancel_listed_parked_agent_tasks(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<(), DaemonError> {
        self.state
            .cancel_listed_parked_agent_tasks(request, agent)
            .await
    }

    pub async fn steer_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<KernelQueuedPromptSteer, DaemonError> {
        let session = self.state.owned.session_store.get_session(session_id).ok();
        let owner_turn_running = session.as_ref().is_some_and(|session| {
            self.state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, target_agent_id)
                .is_some()
                && !self
                    .state
                    .a_guest_wrote_in_the_turn(session, target_agent_id)
        });
        let queued_guest_event = crate::session::QueuedAgentMessage::sequence_of(prompt_id)
            .and_then(|seq| {
                self.state
                    .owned
                    .durable_state_store
                    .agent_inbox_event(seq)
                    .ok()
                    .flatten()
                    .map(|(event, _)| event)
            });
        let queued_prompt = session.as_ref().and_then(|session| {
            session
                .queued_prompts_for_agent(target_agent_id)
                .and_then(|queue| queue.iter().find(|item| item.id() == prompt_id))
                .cloned()
        });
        let is_guest_steer = self.is_a_guests(attachment_id)
            || queued_guest_event
                .as_ref()
                .is_some_and(|event| self.state.is_from_a_guests_agent(event))
            || queued_prompt
                .as_ref()
                .is_some_and(|item| self.state.is_a_guests_message(item));

        // A guest's words never steer a running owner turn: keep the queued item waiting so it
        // starts its own guest turn after the owner turn finishes.
        if owner_turn_running && is_guest_steer {
            self.state
                .with_external_command_authority(self.request_authority())
                .authorize_prompt_command(self.request_authority())?;
            self.state
                .owned
                .ensure_attachment_in_session(session_id, attachment_id)?;
            if let Some(seq) = crate::session::QueuedAgentMessage::sequence_of(prompt_id) {
                return self.state.keep_queued_agent_message_for_next_turn(
                    session_id,
                    target_agent_id,
                    seq,
                );
            }
            if let Some(prompt) = queued_prompt {
                return Ok(KernelQueuedPromptSteer {
                    prompt,
                    session: self.state.owned.session_snapshot(session_id)?,
                });
            }
        }

        let wrote = (!is_guest_steer)
            .then(|| {
                self.state
                    .note_someone_writes(session_id, target_agent_id, Err(prompt_id))
            })
            .flatten();
        let steered = self
            .state
            .send_queued_prompt_now(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                self.request_authority(),
            )
            .await;
        let arrived = steered.as_ref().map(|_| true);
        self.state
            .note_how_it_ended(session_id, target_agent_id, wrote, arrived);
        steered
    }

    pub async fn steer_active_prompt(
        &self,
        request: &crate::local::SteerActivePromptRequest,
    ) -> Result<Option<(String, PromptQueueItem)>, DaemonError> {
        let writer = self.writer(&request.attachment_id);
        // A guest's words never steer a running owner turn: returning `Ok(None)` lets the caller
        // queue the guest's message as its own turn after the owner turn finishes.
        if writer == Some(PromptWriter::Guest) {
            let owner_turn_running = self
                .state
                .owned
                .session_store
                .get_session(&request.session_id)
                .ok()
                .is_some_and(|session| {
                    self.state
                        .owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, &request.target_agent_id)
                        .is_some()
                        && !self
                            .state
                            .a_guest_wrote_in_the_turn(&session, &request.target_agent_id)
                });
            if owner_turn_running {
                return Ok(None);
            }
        }
        // Before the delivery: the agent may act on the words before the provider confirms them.
        // Running turns are never re-marked as guest turns mid-flight.
        let turn = request
            .require_exact_turn
            .then_some(request.expected_active_prompt_id.as_str());
        let wrote = writer
            .filter(|writer| *writer != PromptWriter::Guest)
            .and_then(|writer| {
                self.state.note_someone_writes(
                    &request.session_id,
                    &request.target_agent_id,
                    Ok((writer, turn)),
                )
            });
        let steered = self
            .state
            .with_external_command_authority(self.request_authority())
            .steer_active_prompt(request)
            .await;
        self.state.note_how_it_ended(
            &request.session_id,
            &request.target_agent_id,
            wrote,
            steered.as_ref().map(Option::is_some),
        );
        steered
    }

    pub async fn cancel_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<KernelQueuedPromptCancellation, DaemonError> {
        self.state
            .cancel_queued_prompt(session_id, target_agent_id, attachment_id, prompt_id)
            .await
    }

    pub async fn update_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        prompt: &str,
    ) -> Result<KernelQueuedPromptUpdate, DaemonError> {
        // Before the edit: these words must not start a turn as the person's in between.
        let writer = self.writer(attachment_id);
        if writer != Some(PromptWriter::Person) {
            self.state
                .note_another_edits(session_id, target_agent_id, prompt_id, writer);
        }
        self.state
            .update_queued_prompt(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                prompt,
                self.agent_user.as_deref(),
            )
            .await
    }

    pub async fn complete_agent_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        next_queued_prompt: Option<PromptQueueItem>,
    ) -> Result<PromptCompletion, DaemonError> {
        self.state
            .complete_agent_prompt_with_external_authority(
                session_id,
                target_agent_id,
                next_queued_prompt.as_ref(),
                self.request_authority(),
            )
            .await
    }

    pub async fn session_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.state.session_snapshot(session_id).await
    }

    pub fn start_metaagent_task_for_prompt(
        &self,
        session_id: &str,
        metaagent_id: &str,
        prompt: &str,
    ) -> Result<Option<crate::session::RuntimeSession>, DaemonError> {
        self.state
            .start_metaagent_task_for_prompt(session_id, metaagent_id, prompt)
    }

    pub async fn activate_meta_mode_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        task_prompt: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.state
            .with_external_command_authority(self.request_authority())
            .activate_meta_mode_for_prompt(session_id, agent_id, task_prompt)
            .await
    }

    pub fn session_task_lane_busy(&self, session_id: &str) -> Result<bool, DaemonError> {
        self.state.session_task_lane_busy(session_id)
    }

    // MP-08 / MP-10 / MP-11: carry admitted user selections through ordinary Meta queueing.
    pub fn enqueue_metaagent_task_with_skills(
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
        self.state.enqueue_metaagent_task_with_skills(
            session_id,
            metaagent_id,
            source_attachment_id,
            task_markdown,
            attachments,
            skill_intent,
        )
    }

    pub fn meta_mode_entered_hidden_context(&self) -> Result<String, DaemonError> {
        crate::runtime::state::KernelRuntimeState::meta_mode_entered_hidden_context()
    }

    pub fn start_active_turn_with_trace_id(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        trace_id: &str,
    ) {
        self.state.start_active_turn_with_trace_id(
            session_id,
            agent_id,
            prompt_id,
            provider_run_id,
            trace_id,
        );
    }

    pub fn inject_metaagent_turn_completion_event(
        &self,
        session_id: &str,
        completed_agent_id: &str,
        completion: &PromptCompletion,
    ) -> Result<(), DaemonError> {
        self.state.inject_metaagent_turn_completion_event(
            session_id,
            completed_agent_id,
            completion,
        )
    }

    pub fn spawn_prompt_dispatch(&self, dispatch: KernelPromptDispatch) {
        self.dispatch_context().spawn_prompt_dispatch(dispatch);
    }

    pub fn spawn_remote_prompt_dispatch(&self, dispatch: KernelRemotePromptDispatch) {
        self.dispatch_context()
            .spawn_remote_prompt_dispatch(dispatch);
    }

    pub fn spawn_prompt_abort(&self, dispatch: KernelPromptAbortDispatch) {
        self.dispatch_context().spawn_prompt_abort(dispatch);
    }

    fn dispatch_context(&self) -> AgentPromptDispatchContext {
        AgentPromptDispatchContext::new(self.state.clone(), self.provider_runtime_lanes.clone())
    }
}
