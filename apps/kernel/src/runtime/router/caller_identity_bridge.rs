// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::LocalDaemonRequest;
use crate::local::{KernelConnectionClass, LocalDaemonResponse};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::response_redaction::{redact_response_for_caller, AnswerReader};
use crate::runtime::session_membership::may_be_the_enrolled_owner;

impl CommandRouter {
    pub(crate) fn active_agent_cli_run(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::RuntimeProviderRun> {
        let run = self.provider_run_projection.get(run_id);
        #[cfg(unix)]
        let run = run.or_else(|| crate::hot_reload::unclaimed_run(run_id));
        let run = run?;
        (run.state() != crate::provider::ProviderRunState::Ended).then_some(run)
    }

    pub(crate) fn local_popup_owner_user_id(&self) -> String {
        self.config_projection.local_owner_user_id()
    }

    pub(crate) async fn local_command_caller(
        &self,
        source: KernelCommandSource,
        connection_class: KernelConnectionClass,
    ) -> KernelCaller {
        let mut caller = KernelCaller::for_source(&source).with_connection_class(connection_class);
        let config = self.config_projection.snapshot();
        caller.user_id = config.owner_user_id().map(str::to_owned).or(caller.user_id);
        if let Some(profile) = config.cloud_relay {
            caller.client_id = profile.client_id;
            caller.machine_id = profile.machine_id;
            caller.realm_id = Some(profile.realm_id);
        }
        caller
    }

    /// MD-3: transport-owned identity, never a request payload field.
    pub(crate) async fn local_terminal_caller(
        &self,
        source: KernelCommandSource,
        connection_id: &str,
    ) -> KernelCaller {
        let mut caller = self
            .local_command_caller(source, KernelConnectionClass::Terminal)
            .await;
        caller.caller_id = format!("local-terminal:{connection_id}");
        caller
    }

    pub(super) fn answer_reader(&self, command: &KernelCommand) -> AnswerReader<'_> {
        let for_agent = command.is_from_an_agent();
        let guest_room_scope = self.runtime_state.command_guest_room_scope(command);
        AnswerReader {
            for_agent,
            room_members: may_be_the_enrolled_owner(command).then_some(&self.config_projection),
            guest_room_scope,
        }
    }

    pub(super) fn redact_result_for_user(
        &self,
        result: Result<LocalDaemonResponse, DaemonError>,
        caller_user_id: &str,
        authenticated_user_id: &str,
        reader: AnswerReader<'_>,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        result.and_then(|response| {
            redact_response_for_caller(
                response,
                caller_user_id,
                authenticated_user_id,
                reader,
                &self.provider_run_projection,
                None,
                Some(self.runtime_state.durable_state_store()),
            )
        })
    }

    pub(super) fn redact_workflow_result_for_user(
        &self,
        result: Result<LocalDaemonResponse, DaemonError>,
        caller_user_id: &str,
        authenticated_user_id: &str,
        reader: AnswerReader<'_>,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let session_id = match request {
            LocalDaemonRequest::ListWorkflowRuns(request) => Some(request.session_id.as_str()),
            LocalDaemonRequest::GetWorkflowRun(request) => Some(request.session_id.as_str()),
            _ => None,
        };
        let workflow_run_context =
            session_id.and_then(|session_id| self.session_projection.get_shared(session_id));
        result.and_then(|response| {
            redact_response_for_caller(
                response,
                caller_user_id,
                authenticated_user_id,
                reader,
                &self.provider_run_projection,
                workflow_run_context.as_deref(),
                Some(self.runtime_state.durable_state_store()),
            )
        })
    }
}
