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
pub(crate) struct AgentPromptCommandService {
    state: KernelRuntimeState,
    external_authority: Option<(String, crate::local::LocalDaemonRequest)>,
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
    pub(crate) fn record_meta_migration_notice(&self, session_id: &str, agent_id: &str) {
        self.state
            .record_meta_migration_notice(session_id, agent_id);
    }

    pub(crate) fn new(
        state: KernelRuntimeState,
        provider_runtime_lanes: ProviderRunOperationLanes,
    ) -> Self {
        Self {
            state,
            external_authority: None,
            from_an_agent: false,
            from_a_guest: false,
            provider_runtime_lanes,
        }
    }

    pub(crate) fn sent_by(mut self, from_an_agent: bool, from_a_guest: bool) -> Self {
        self.from_an_agent = from_an_agent;
        self.from_a_guest = from_a_guest;
        self
    }

    /// Whose words these are: the person's whose phone it is, or those of a guest who may write to the owner's agents
    /// in this Room. The login that sent them decides first: a request can name the owner's client. `None`: an agent
    /// of the owner.
    fn writer(&self, attachment_id: &str) -> Option<PromptWriter> {
        if self.from_a_guest || self.state.is_a_guests_client(attachment_id) {
            Some(PromptWriter::Guest)
        } else {
            (!self.from_an_agent && self.state.is_the_phone_owners_client(attachment_id))
                .then_some(PromptWriter::Person)
        }
    }

    pub(crate) fn with_external_authority(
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

    pub(crate) fn authorize_command(&self) -> Result<(), DaemonError> {
        self.state.authorize_current_external_command()
    }

    fn request_authority(&self) -> Option<(&str, &crate::local::LocalDaemonRequest)> {
        self.external_authority
            .as_ref()
            .map(|(id, request)| (id.as_str(), request))
    }

    pub(crate) async fn submit_prepared_prompt(
        &self,
        mut prepared: KernelPreparedPromptSubmission,
    ) -> Result<KernelPromptSubmission, DaemonError> {
        let writer = self.writer(prepared.prompt.source_attachment_id());
        if writer != Some(PromptWriter::Person) {
            prepared.prompt.mark_not_the_persons();
        }
        if writer == Some(PromptWriter::Guest) {
            prepared
                .prompt
                .mark_written_by(PromptWriter::Guest, crate::session::unix_epoch_ms());
        }
        let session_id = prepared.session_id.clone();
        let target_agent_id = prepared.prompt.target_agent_id().to_string();
        let prompt_id = prepared.prompt.id().to_string();
        match self
            .state
            .submit_prepared_prompt_with_external_authority(prepared, self.request_authority())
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

    pub(crate) async fn ensure_attachment_in_session(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<(), DaemonError> {
        self.state
            .ensure_attachment_in_session(session_id, attachment_id)
            .await
    }

    pub(crate) async fn cancel_agent_prompt(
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

    pub(crate) fn changed_stop_scope(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
        requester: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.authorize_command()?;
        self.state.changed_stop_scope(request, agent, requester)
    }

    pub(crate) async fn cancel_parked_agent_task(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.authorize_command()?;
        self.state.cancel_parked_agent_task(request, agent).await
    }

    pub(crate) async fn cancel_listed_parked_agent_tasks(
        &self,
        request: &crate::local::CancelActivePromptRequest,
        agent: &str,
    ) -> Result<(), DaemonError> {
        self.state
            .cancel_listed_parked_agent_tasks(request, agent)
            .await
    }

    pub(crate) async fn steer_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<KernelQueuedPromptSteer, DaemonError> {
        let wrote = self
            .state
            .note_someone_writes(session_id, target_agent_id, Err(prompt_id));
        let steered = self
            .state
            .steer_queued_prompt_with_external_authority(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                self.request_authority(),
            )
            .await;
        if steered
            .as_ref()
            .is_err_and(|error| !error.steer_may_have_arrived())
        {
            self.state
                .note_it_did_not_arrive(session_id, target_agent_id, wrote);
        }
        steered
    }

    pub(crate) async fn steer_active_prompt(
        &self,
        request: &crate::local::SteerActivePromptRequest,
    ) -> Result<Option<(String, PromptQueueItem)>, DaemonError> {
        // Before the delivery: the agent may act on the words before the provider confirms them.
        let turn = request
            .require_exact_turn
            .then_some(request.expected_active_prompt_id.as_str());
        let wrote = self.writer(&request.attachment_id).and_then(|writer| {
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
        if !may_have_reached_the_turn(&steered) {
            self.state
                .note_it_did_not_arrive(&request.session_id, &request.target_agent_id, wrote);
        }
        steered
    }

    pub(crate) async fn cancel_queued_prompt(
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

    pub(crate) async fn update_queued_prompt(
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
            )
            .await
    }

    pub(crate) async fn complete_agent_prompt(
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

    pub(crate) async fn session_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.state.session_snapshot(session_id).await
    }

    pub(crate) fn start_metaagent_task_for_prompt(
        &self,
        session_id: &str,
        metaagent_id: &str,
        prompt: &str,
    ) -> Result<Option<crate::session::RuntimeSession>, DaemonError> {
        self.state
            .start_metaagent_task_for_prompt(session_id, metaagent_id, prompt)
    }

    pub(crate) async fn activate_meta_mode_for_prompt(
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

    pub(crate) fn session_task_lane_busy(&self, session_id: &str) -> Result<bool, DaemonError> {
        self.state.session_task_lane_busy(session_id)
    }

    // MP-08 / MP-10 / MP-11: carry admitted user selections through ordinary Meta queueing.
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
        self.state.enqueue_metaagent_task_with_skills(
            session_id,
            metaagent_id,
            source_attachment_id,
            task_markdown,
            attachments,
            skill_intent,
        )
    }

    pub(crate) fn meta_mode_entered_hidden_context(&self) -> Result<String, DaemonError> {
        crate::runtime::state::KernelRuntimeState::meta_mode_entered_hidden_context()
    }

    pub(crate) fn start_active_turn_with_trace_id(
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

    pub(crate) fn inject_metaagent_turn_completion_event(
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

    pub(crate) fn spawn_prompt_dispatch(&self, dispatch: KernelPromptDispatch) {
        self.dispatch_context().spawn_prompt_dispatch(dispatch);
    }

    pub(crate) fn spawn_remote_prompt_dispatch(&self, dispatch: KernelRemotePromptDispatch) {
        self.dispatch_context()
            .spawn_remote_prompt_dispatch(dispatch);
    }

    pub(crate) fn spawn_prompt_abort(&self, dispatch: KernelPromptAbortDispatch) {
        self.dispatch_context().spawn_prompt_abort(dispatch);
    }

    fn dispatch_context(&self) -> AgentPromptDispatchContext {
        AgentPromptDispatchContext::new(self.state.clone(), self.provider_runtime_lanes.clone())
    }
}

/// Whether the person's message is in the running turn, or may be. Not so when it was refused, or waits as the next
/// prompt instead.
fn may_have_reached_the_turn<T>(steered: &Result<Option<T>, DaemonError>) -> bool {
    match steered {
        Ok(delivered) => delivered.is_some(),
        Err(error) => error.steer_may_have_arrived(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Row 1936: the agent may be working on the person's question already, so it may read the call.
    #[test]
    fn row_1936_a_message_without_its_confirmation_still_counts_as_the_person_asking() {
        let unconfirmed = || DaemonError::ProviderPromptSteerUnconfirmed {
            provider_run_id: "run".into(),
        };
        let unrecorded = || DaemonError::SteerDeliveredEventUnrecorded {
            steer_id: "steer".into(),
        };
        for reached in [Ok(Some(())), Err(unconfirmed()), Err(unrecorded())] {
            assert!(may_have_reached_the_turn(&reached), "{reached:?}");
        }
        let refused = DaemonError::LocalTransport {
            operation: "steer active prompt",
            message: "refused".into(),
        };
        for not_reached in [Ok(None), Err(refused.steer_not_submitted(true))] {
            assert!(
                !may_have_reached_the_turn::<()>(&not_reached),
                "{not_reached:?}"
            );
        }
    }
}
