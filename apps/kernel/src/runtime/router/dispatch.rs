// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::KernelCommand;
use crate::runtime::command_latency::{log_command_completed, log_command_received, CommandTrace};
use crate::runtime::command_response_refresh::{
    refresh_command_response_state, CommandResponseRefreshContext,
};
use crate::runtime::session_membership::{
    authorize_session_membership, request_room_member_user_id,
};
use crate::runtime::session_projection_refresh::{
    focus_projection_refresh, session_projection_refresh,
};

use super::CommandRouter;

impl CommandRouter {
    pub(crate) async fn dispatch(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Boxed: callers hold this future inside their own, which must stay small.
        Box::pin(self.dispatch_inner(command, request, true)).await
    }

    /// Dispatches a read request on behalf of `kernel_resource_feed`.
    /// Feed reads never notify `kernel_resource_changes`, making a self-triggering
    /// `Feed::refresh() -> notify() -> changes.changed() -> Feed::refresh()` loop impossible.
    pub(crate) async fn dispatch_resource_feed_read(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        Box::pin(self.dispatch_inner(command, request, false)).await
    }

    /// Live authority check for serving a cached or waited command result.
    /// Runs before cache lookup and after waiting on an in-flight reservation so
    /// an agent whose access was ended or narrowed never receives an old answer
    /// it may no longer see. Ephemeral attachments (which do not outlive detach
    /// or restart) are not required to exist in order to serve a recorded receipt.
    pub(crate) async fn authorize_cached_replay(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.authorize_external_request_for_replay(command, request)?;
        self.authorize_device_lock(command, request)?;
        crate::runtime::phone_let_in::authorize_let_in_by_phone(&command.caller, request)?;
        if let Err(error) = authorize_session_membership(
            &self.runtime_state,
            &self.session_projection,
            command,
            request,
        )
        .await
        {
            if !matches!(
                error,
                DaemonError::SessionNotFound { .. } | DaemonError::AttachmentNotFound { .. }
            ) {
                return Err(error);
            }
        }
        self.runtime_state
            .authorize_agent_switch_for_cached_replay(command, request)
            .await?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn replace_session_for_test(&self, session: crate::session::RuntimeSession) {
        let stored = self.runtime_state.restore_session_for_test(session);
        self.session_projection.update(stored);
    }

    async fn dispatch_inner(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
        notify_resource_changes: bool,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.authorize_external_request(&command, &request)?;
        self.authorize_device_lock(&command, &request)?;
        crate::runtime::phone_let_in::authorize_let_in_by_phone(&command.caller, &request)?;
        let mut router = self.clone();
        router.runtime_state = self
            .runtime_state
            .with_kernel_command_authority(&command, &request);
        if command.is_sudo_command() {
            router.runtime_state.authorize_current_external_command()?;
        }
        router.capability_runtime =
            crate::runtime::capability_executor::CapabilityRuntimeStore::new(
                router.runtime_state.clone(),
            );
        let may_change_resources =
            crate::transport::kernel_resource_feed::may_change_resources(&command.command_type);
        // MD-4: admission policy remains shared; unrelated branches stay off caller stacks.
        let response_command = command.clone();
        let follow_request = request.clone();
        let mut response = router
            .request_metrics
            .observe(
                command.command_type.clone(),
                Box::pin(router.dispatch_authorized(command, request, notify_resource_changes)),
            )
            .await;
        if let Ok(accepted) = &response {
            router.runtime_state.ui_surfaces().note_prompt_origin(
                &response_command,
                &follow_request,
                accepted,
            );
            if matches!(
                follow_request,
                LocalDaemonRequest::SubmitPrompt(_)
                    | LocalDaemonRequest::SubmitPrompts(_)
                    | LocalDaemonRequest::SteerActivePrompt(_)
            ) {
                router.runtime_state.note_sound_place(&response_command);
            }
        }
        if let (Some(grant_id), Ok(response)) =
            (response_command.external_grant_id(), &mut response)
        {
            if let Some(grant) = router.runtime_state.access_grant_summary(&grant_id) {
                let origin = crate::runtime::kernel_gateway::Origin {
                    grant_id,
                    harness: crate::runtime::kernel_gateway::harness_name(&grant),
                };
                if router
                    .kernel_gateway
                    .follow_created(
                        &origin,
                        &router.config_projection.snapshot().daemon_id,
                        &follow_request,
                        response,
                    )
                    .is_err()
                {
                    response.record_event_subscription_failure();
                }
            }
        }
        if let Ok(LocalDaemonResponse::AgentSpawned {
            agent,
            deadline_ms,
            branch,
            ..
        }) = &mut response
        {
            let facts = router.runtime_state.spawned_agent_facts(agent).await?;
            *deadline_ms = facts.deadline_ms;
            *branch = facts.branch;
        }
        if response.is_ok()
            && matches!(
                follow_request,
                LocalDaemonRequest::DestroyAgent(_)
                    | LocalDaemonRequest::DeleteFinishedAgents(_)
                    | LocalDaemonRequest::DeleteSession(_)
            )
        {
            self.finish_created_peers_in_background();
        }
        if notify_resource_changes
            && (may_change_resources
                || matches!(
                    follow_request,
                    LocalDaemonRequest::Device(crate::local::DeviceRequest {
                        command: crate::local::DeviceCommand::Lock(
                            crate::local::LockCommand::Lock
                                | crate::local::LockCommand::Unlock { .. }
                        )
                    })
                ))
        {
            self.kernel_resource_changes.notify();
        }
        let response = response.map_err(|error| {
            router
                .runtime_state
                .saving_stopped_refusal_for(&response_command.caller, error)
        });
        crate::runtime::external_response::finish_response(&response_command, response)
    }

    /// True when `caller` comes from this device's own screen (loopback/local direct transport or
    /// a persisted screen browser thumbprint).
    pub(crate) fn is_device_screen_caller(
        &self,
        caller: &crate::runtime::command::KernelCaller,
        same_computer: bool,
    ) -> bool {
        self.runtime_state
            .is_device_screen_caller(caller, same_computer)
    }

    /// True when `caller` comes from this device's own screen (loopback/local direct transport or
    /// a persisted screen browser thumbprint) and the device screen lock is currently engaged.
    pub(crate) fn is_device_screen_locked(
        &self,
        caller: &crate::runtime::command::KernelCaller,
        same_computer: bool,
    ) -> bool {
        self.runtime_state.device_services().is_locked()
            && self.is_device_screen_caller(caller, same_computer)
    }

    fn authorize_device_lock(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !self.is_device_screen_locked(&command.caller, command.same_computer) {
            return Ok(());
        }
        let allowed_while_locked = match request {
            LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command:
                    crate::local::DeviceCommand::Areas
                    | crate::local::DeviceCommand::Lock(
                        crate::local::LockCommand::Status
                        | crate::local::LockCommand::Lock
                        | crate::local::LockCommand::Unlock { .. }
                        | crate::local::LockCommand::PauseSound
                        | crate::local::LockCommand::ResumeSound
                        | crate::local::LockCommand::Talk { .. },
                    )
                    | crate::local::DeviceCommand::Power(crate::local::PowerCommand::Status)
                    | crate::local::DeviceCommand::Mobile(crate::local::MobileCommand::Status)
                    | crate::local::DeviceCommand::Airplane(crate::local::AirplaneCommand::Status)
                    | crate::local::DeviceCommand::Notifications(
                        crate::local::NotificationsCommand::Status,
                    ),
            })
            | LocalDaemonRequest::RelayStatus(_)
            | LocalDaemonRequest::GetDaemonHealth(_)
            | LocalDaemonRequest::WatchKernelResources(_) => true,
            LocalDaemonRequest::Call(crate::local::CallRequest {
                command: call_command,
            }) => match call_command {
                crate::local::CallCommand::Status
                | crate::local::CallCommand::Answer {
                    handler: crate::local::CallHandlerChoice::Person,
                    ..
                }
                | crate::local::CallCommand::Decline { .. }
                | crate::local::CallCommand::Hangup { .. }
                | crate::local::CallCommand::SendDtmf { .. }
                | crate::local::CallCommand::SetAudioRoute { .. } => true,
                crate::local::CallCommand::Answer {
                    handler: crate::local::CallHandlerChoice::Agent { instruction },
                    ..
                }
                | crate::local::CallCommand::HandToAgent { instruction, .. } => {
                    instruction.trim().is_empty()
                }
                // Whoever hands the call over on the locked phone can take it back there.
                crate::local::CallCommand::TakeOver { .. } => true,
                crate::local::CallCommand::Place {
                    number,
                    handler: crate::local::CallHandlerChoice::Person,
                } => crate::calls::emergency::normalize_dial_number(number)
                    .is_ok_and(|dial| self.runtime_state.is_emergency_call_number(&dial)),
                _ => false,
            },
            LocalDaemonRequest::RespondToInteraction(respond) => {
                crate::runtime::state::calls_runtime::answerable_while_locked(
                    &respond.interaction_id,
                    &respond.choice_id,
                ) && respond
                    .custom_reply
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            }
            _ => false,
        };
        if allowed_while_locked {
            return Ok(());
        }
        Err(DaemonError::MachineRequest {
            code: "device_locked".into(),
            message: self.runtime_state.device_services().locked_message().into(),
        })
    }

    async fn dispatch_authorized(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
        notify_resource_changes: bool,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if let LocalDaemonRequest::RequestKernelSudo(sudo_request) = &request {
            crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
                &self.config_projection.snapshot(),
                &request,
            )?;
            if command.caller.connection_class
                != Some(crate::local::KernelConnectionClass::ExternalAgent)
            {
                return Err(crate::runtime::kernel_access::error(format!(
                    "only a grant holder over ws+unix://{} can request sudo",
                    self.kernel_local_socket_path().display()
                )));
            }
            return Box::pin(
                self.runtime_state
                    .request_kernel_sudo(&command.caller.caller_id, sudo_request.clone()),
            )
            .await;
        }
        if let LocalDaemonRequest::RequestVaultSecret(_)
        | LocalDaemonRequest::GetVaultSecretStatus(_) = &request
        {
            crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
                &self.config_projection.snapshot(),
                &request,
            )?;
            if command.caller.connection_class
                != Some(crate::local::KernelConnectionClass::ExternalAgent)
            {
                return Err(crate::runtime::kernel_access::error(
                    "only a local grant holder can ask for a Vault value",
                ));
            }
            return match request {
                LocalDaemonRequest::RequestVaultSecret(secret) => {
                    self.runtime_state
                        .request_vault_secret(&command.caller.caller_id, secret)
                        .await
                }
                LocalDaemonRequest::GetVaultSecretStatus(status) => self
                    .runtime_state
                    .vault_secret_status(&command.caller.caller_id, status),
                _ => unreachable!("matched above"),
            };
        }
        if crate::runtime::state::is_outside_event_request(&request) {
            crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
                &self.config_projection.snapshot(),
                &request,
            )?;
            // Row 1162: an owner's agent follows other Rooms' agents from its shell as an external
            // agent does (subscribe, then wait), under its run's reach identity.
            let origin = if let Some(reach) = command
                .reach_caller_id()
                .and_then(|id| self.runtime_state.reach_for_id(&id))
            {
                reach.origin()
            } else if command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::ExternalAgent)
            {
                let grant = self
                    .runtime_state
                    .access_grant_summary(&command.caller.caller_id)
                    .ok_or_else(|| {
                        crate::runtime::kernel_access::error("grant revoked or expired")
                    })?;
                crate::runtime::kernel_gateway::Origin {
                    grant_id: grant.grant_id.clone(),
                    harness: crate::runtime::kernel_gateway::harness_name(&grant),
                }
            } else {
                return Err(crate::runtime::kernel_access::error(
                    "outside event subscriptions need a local external access grant or an agent of the kernel's owner",
                ));
            };
            return self
                .kernel_gateway
                .event_request(&origin, &request, command.terminal_lifetime.as_ref())
                .await;
        }
        if let LocalDaemonRequest::CloudAccountKernels(account) = &request {
            crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
                &self.config_projection.snapshot(),
                &request,
            )?;
            return self.account_kernels(&command, account).await;
        }
        if let LocalDaemonRequest::GetGatewayCommandStatus(_) = &request {
            return Err(DaemonError::LocalTransport {
                operation: "read command status",
                message: "Choose the kernel the request was sent to through the gateway.".into(),
            });
        }
        if let LocalDaemonRequest::ListGatewayKernels(_) = &request {
            return self.list_gateway_machines(&command).await;
        }
        if let Some(response) = self.dispatch_machine_request(&command, &request).await {
            return response;
        }
        if let Some(response) = self.dispatch_kernel_access(&command, &request)? {
            return Ok(response);
        }
        if !self.admits_local_page_sign_in(&command, &request)? {
            crate::runtime::cloud_relay_authorization::authorize_kernel_cloud_request(
                &self.config_projection.snapshot(),
                &command,
                &request,
            )?;
        }
        self.audit_access_terminal_attempt(&command, &request)?;
        if let LocalDaemonRequest::RespondToInteraction(answer) = &request {
            if answer.session_id == crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE {
                // Row 2248: the owner's own agent may answer a Bluetooth device's own PIN or
                // passkey confirmation card, while access/passkey/Vault/payment cards and
                // outside-agent or guest callers stay terminal-only.
                let owners_agent_bluetooth_pair = answer
                    .interaction_id
                    .starts_with(crate::runtime::state::device_runtime::BLUETOOTH_PAIR_CARD_PREFIX)
                    && (command.reach_caller_id().is_some()
                        || matches!(
                            command.forwarded_for_agent,
                            Some(crate::runtime::command::ForwardedAgent::InChariox { .. })
                        ))
                    && self.runtime_state.carries_owners_consent(&command)
                    && !self.runtime_state.reach_answer_person_only(answer);
                if command.caller.connection_class
                    != Some(crate::local::KernelConnectionClass::Terminal)
                    && !owners_agent_bluetooth_pair
                {
                    return Err(crate::runtime::kernel_access::error(
                        "only a terminal can answer access decisions",
                    ));
                }
                crate::runtime::state::calls_runtime::note_call_card_answer_origin(
                    self.runtime_state.calls(),
                    self.runtime_state.device_services(),
                    &command,
                    &answer.interaction_id,
                    &answer.choice_id,
                );
                self.runtime_state
                    .with_interaction_answerer(&command.caller)
                    .answer_terminal_runtime_interaction(
                        &answer.session_id,
                        &answer.interaction_id,
                        &answer.choice_id,
                        answer.custom_reply.as_deref(),
                        Some(&crate::runtime::command::command_caller_user_id(&command)),
                        answer.passkey.as_ref(),
                        answer.passkey_remember_minutes,
                        command.caller.connection_class,
                    )
                    .await?;
                return Ok(LocalDaemonResponse::KernelAccessDecisionResponded {
                    interaction_id: answer.interaction_id.clone(),
                });
            }
        }
        let command_trace = CommandTrace::from_command(&command);
        log_command_received(&command_trace);
        if let Err(error) =
            crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
                &self.config_projection.snapshot(),
                &request,
            )
        {
            let result = Err(error);
            log_command_completed(&command_trace, &result);
            return result;
        }
        let focus_refresh = focus_projection_refresh(&request);
        let caller_user_id = match authorize_session_membership(
            &self.runtime_state,
            &self.session_projection,
            &command,
            &request,
        )
        .await
        {
            Ok(caller_user_id) => caller_user_id,
            Err(error) => {
                let result = Err(error);
                log_command_completed(&command_trace, &result);
                return result;
            }
        };
        if let Err(error) = self.authorize_slice_request(&command, &request) {
            let result = Err(error);
            log_command_completed(&command_trace, &result);
            return result;
        }
        let view_user_id =
            request_room_member_user_id(&self.runtime_state, &command, &request, &caller_user_id);
        if !notify_resource_changes
            && matches!(
                &request,
                LocalDaemonRequest::SyncPersonDoc(sync)
                    if sync.after == u64::MAX && sync.entries.is_empty()
            )
        {
            let result = self.person_doc_feed_sequence(&command);
            log_command_completed(&command_trace, &result);
            return result;
        }
        if command.caller.connection_class == Some(crate::local::KernelConnectionClass::Terminal) {
            if let LocalDaemonRequest::RespondToInteraction(answer) = &request {
                if self
                    .runtime_state
                    .sudo_entry_pending(&answer.session_id, &answer.interaction_id)
                {
                    return Box::pin(self.runtime_state.answer_sudo_entry_from_terminal(
                        &crate::runtime::command::command_caller_user_id(&command),
                        &command.caller.caller_id,
                        answer,
                    ))
                    .await;
                }
            }
        }
        // MP-08 / MP-10 / MP-11 A04: approvals belong to the user, including
        // when the requesting agent is elevated. The one exception is an agent driving
        // another room through reach: like an external agent it answers the person's cards
        // for them, except the ones the person keeps and machine acquisitions.
        if command.caller.connection_class == Some(crate::local::KernelConnectionClass::KernelAgent)
            && matches!(&request, LocalDaemonRequest::RespondToInteraction(answer)
                if command.reach_caller_id().is_none()
                    || self.runtime_state.reach_answer_person_only_for(answer, command.reach_caller_id().as_deref()))
        {
            return Err(crate::runtime::kernel_access::error(
                "agents cannot answer approvals; the user answers in a Chariox terminal",
            ));
        }
        if let Err(error) = self
            .runtime_state
            .ensure_kernel_restart_allowed(&command, &request)
        {
            let result = Err(error);
            log_command_completed(&command_trace, &result);
            return result;
        }
        if let Err(error) = self
            .runtime_state
            .ensure_vault_change_allowed(&command, &request)
        {
            let result = Err(error);
            log_command_completed(&command_trace, &result);
            return result;
        }
        if matches!(&request, LocalDaemonRequest::RenewKernelSudoRequester(_)) {
            return Err(crate::runtime::kernel_access::error(
                "only another kernel's gateway renews a sudo requester, and it names its origin",
            ));
        }
        if let LocalDaemonRequest::ExtendKernelSudo(extend) = &request {
            if command.caller.connection_class
                != Some(crate::local::KernelConnectionClass::Terminal)
            {
                return Err(crate::runtime::kernel_access::error(
                    "only a Chariox terminal can extend sudo",
                ));
            }
            return self
                .runtime_state
                .extend_sudo_window(
                    extend.clone(),
                    &crate::runtime::command::command_caller_user_id(&command),
                )
                .await;
        }
        if let LocalDaemonRequest::SubmitPrompt(prompt) = &request {
            if prompt.prompt.trim() == "/goal" || prompt.prompt.trim_start().starts_with("/goal ") {
                if !matches!(
                    command.caller.connection_class,
                    Some(
                        crate::local::KernelConnectionClass::Terminal
                            | crate::local::KernelConnectionClass::ExternalAgent
                            | crate::local::KernelConnectionClass::KernelAgent
                    )
                ) {
                    return Err(crate::runtime::kernel_access::error(
                        "only the room owner terminal or an owner-authorized agent can start or control a goal",
                    ));
                }
                if let Some(response) = Box::pin(self.runtime_state.control_goal_prompt(
                    prompt,
                    &crate::runtime::command::command_caller_user_id(&command),
                ))
                .await?
                {
                    return Ok(response);
                }
            }
            if crate::runtime::state::is_sudo_control(&prompt.prompt) {
                return Err(crate::runtime::kernel_access::error(
                    "use the terminal's sudo controls for status, extend or revoke",
                ));
            }
            if crate::runtime::state::is_sudo_prompt(&prompt.prompt) {
                if command.caller.connection_class
                    == Some(crate::local::KernelConnectionClass::ExternalAgent)
                {
                    return self
                        .runtime_state
                        .submit_external_sudo_prompt(&command.caller.caller_id, prompt.clone())
                        .await;
                }
                if command.caller.connection_class
                    != Some(crate::local::KernelConnectionClass::Terminal)
                {
                    return Err(crate::runtime::kernel_access::error(
                        "only a Chariox terminal can authorize sudo",
                    ));
                }
                return Box::pin(self.runtime_state.submit_sudo_prompt(
                    prompt.clone(),
                    &crate::runtime::command::command_caller_user_id(&command),
                    &command.caller.caller_id,
                ))
                .await;
            }
        }
        if matches!(&request, LocalDaemonRequest::SubmitPrompts(batch) if batch.prompts.iter().any(|prompt| crate::runtime::state::is_sudo_prompt(&prompt.prompt) || crate::runtime::state::is_sudo_control(&prompt.prompt)))
        {
            return Err(crate::runtime::kernel_access::error(
                "submit /sudo individually so each entry has its own popup",
            ));
        }
        // MD-4: keep transport callers independent of unrelated pre-lane futures.
        match Box::pin(self.dispatch_pre_lane(&command, &request, &caller_user_id, &view_user_id))
            .await
        {
            Ok(Some(response)) => {
                if let Some((session_id, attachment_id)) =
                    projected_terminal_output_attachment(&request)
                {
                    if let Err(error) = self
                        .record_terminal_attachment_heartbeat(
                            session_id,
                            attachment_id,
                            crate::session::unix_epoch_ms(),
                        )
                        .await
                    {
                        let result = Err(error);
                        log_command_completed(&command_trace, &result);
                        return result;
                    }
                }
                let result = Ok(response);
                log_command_completed(&command_trace, &result);
                return result;
            }
            Ok(None) => {}
            Err(error) => {
                let result = Err(error);
                log_command_completed(&command_trace, &result);
                return result;
            }
        }

        let session_refresh = session_projection_refresh(&request);
        let reader = self.answer_reader(&command);
        let result = self.dispatch_refresh_tracked(command, request).await;
        refresh_command_response_state(
            CommandResponseRefreshContext {
                app: &self.app,
                session_projection: &self.session_projection,
                agent_runtime_projection: &self.agent_runtime_projection,
                focus_projection: &self.focus_projection,
                provider_process_projection: &self.provider_process_projection,
                provider_launch_pending: &self.provider_launch_pending,
                provider_run_projection: &self.provider_run_projection,
                agent_runtime: &self.agent_runtime,
                workflow_runtime: &self.workflow_runtime,
            },
            session_refresh,
            focus_refresh,
            &result,
        )
        .await;
        let result = self.redact_result_for_user(result, &view_user_id, &caller_user_id, reader);
        log_command_completed(&command_trace, &result);
        result
    }
}

fn projected_terminal_output_attachment(request: &LocalDaemonRequest) -> Option<(&str, &str)> {
    match request {
        LocalDaemonRequest::PumpTerminalOutput(request) => {
            Some((&request.session_id, &request.attachment_id))
        }
        _ => None,
    }
}
