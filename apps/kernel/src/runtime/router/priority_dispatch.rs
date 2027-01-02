// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;

use crate::error::DaemonError;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::agent_utility_executor::execute_agent_utility_request;
use crate::runtime::capability_executor::execute_required_capability_request;
use crate::runtime::capability_registry::execute_capability_registry_request;
use crate::runtime::cloud_relay_executor::execute_cloud_relay_request;
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::runtime::credential_enrollment_control::{
    execute_arm_credential_enrollment, execute_credential_enrollment_interaction,
};
use crate::runtime::daemon_health_projection::execute_daemon_health_request;
use crate::runtime::debug_bundle_control::{
    execute_export_debug_bundle_request_with_scrubbers, in_export_turn,
};
use crate::runtime::external_provider_session_control::execute_external_provider_session_request;
use crate::runtime::history_executor::{
    authorize_history_request, execute_history_request, execute_prompt_input_request,
};
use crate::runtime::interactive_command_dispatcher::{
    dispatch_interactive_command, is_interactive_command,
};
use crate::runtime::kernel_lifecycle_executor::execute_kernel_lifecycle_request;
use crate::runtime::metaagent_event_control::execute_metaagent_event_request;
use crate::runtime::native_interaction_bridge::execute_native_provider_interaction_request;
use crate::runtime::pairing_invite_executor::execute_pairing_request;
use crate::runtime::prompt_settings_executor::execute_prompt_settings_request;
use crate::runtime::provider_account_control::execute_provider_account_request;
use crate::runtime::provider_auth_control::execute_provider_auth_request;
use crate::runtime::provider_catalog_control::execute_provider_catalog_request;
use crate::runtime::provider_launch_executor::{
    execute_provider_batch_launch_command, execute_provider_launch_command,
};
use crate::runtime::provider_process_control::execute_provider_process_request;
use crate::runtime::provider_run_control::execute_provider_run_request;
use crate::runtime::relay_config_control::execute_relay_config_request;
use crate::runtime::remote_machine_registry::execute_remote_machine_registry_request;
use crate::runtime::remote_relay_inventory::execute_remote_relay_inventory_request;
use crate::runtime::resource_telemetry::execute_kernel_resource_telemetry_request;
use crate::runtime::room_list_control::execute_room_list_request;
use crate::runtime::session_collaboration_executor::execute_session_collaboration_request;
use crate::runtime::session_read_control::execute_session_read_request;
use crate::runtime::slice_command_executor::execute_slice_request;
use crate::runtime::state::workflow_publication_endpoint_runtime::execute_register_workflow_publication_endpoint_request;
use crate::runtime::state::workflow_publication_runtime_lifecycle::{
    execute_bind_workflow_publication_deployment_request,
    execute_control_workflow_publication_runtime_request,
};
use crate::runtime::terminal_command_catalog::terminal_command_catalog_response;
use crate::runtime::terminal_output_executor::{
    execute_append_native_provider_output_batch_request,
    execute_append_native_provider_output_request,
};
use crate::runtime::user_config_executor::execute_user_config_request;
use crate::runtime::workflow_actor::is_workflow_command;
use crate::runtime::workspace_command_executor::execute_workspace_command_request;

use super::CommandRouter;

// Construct only the selected handler future in its own allocation frame.
// Otherwise a synchronous match reserves stack temporaries for every arm,
// including large unrelated futures, before it can select a small request.
#[inline(never)]
pub(super) fn boxed_handler<'a, F, Fut>(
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

impl CommandRouter {
    pub(super) async fn dispatch_interactive(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        dispatch_interactive_command(
            &self.session_runtime,
            &self.agent_runtime,
            &self.runtime_state,
            command,
            request,
        )
        .await
    }

    pub(super) fn dispatch_normal_or_background(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + Send + '_>,
    > {
        // Select the handler before polling. A single async match reserves
        // stack space for unrelated arms throughout every nested handler poll.
        match request {
            LocalDaemonRequest::Call(request) => boxed_handler(|| async move {
                let locked_screen =
                    self.is_device_screen_locked(&command.caller, command.same_computer);
                let texts = self
                    .runtime_state
                    .call_texts_for_request(&command, &request.command);
                texts.admit(&request.command)?;
                let mut result = self
                    .runtime_state
                    .call_request(&command, &command_caller_user_id(&command), request.command)
                    .await?;
                if locked_screen {
                    redact_call_result_for_lock(&mut result);
                }
                texts.redact(&mut result);
                self.runtime_state
                    .show_calls_read_by_request(&command.caller.caller_id, &result);
                Ok(LocalDaemonResponse::Call { result })
            }),
            LocalDaemonRequest::Dictation(request) => boxed_handler(|| async move {
                let from_device_screen =
                    self.is_device_screen_caller(&command.caller, command.same_computer);
                let result = self
                    .runtime_state
                    .dictation_request(
                        &command,
                        &command_caller_user_id(&command),
                        request.command,
                        from_device_screen,
                    )
                    .await?;
                Ok(LocalDaemonResponse::Dictation { result })
            }),
            LocalDaemonRequest::Device(request) => boxed_handler(|| async move {
                let from_device_screen =
                    self.is_device_screen_caller(&command.caller, command.same_computer);
                let sound_press = match &request.command {
                    crate::local::DeviceCommand::Lock(crate::local::LockCommand::PauseSound) => {
                        Some(false)
                    }
                    crate::local::DeviceCommand::Lock(crate::local::LockCommand::ResumeSound) => {
                        Some(true)
                    }
                    _ => None,
                };
                if let Some(plays) = sound_press {
                    self.runtime_state
                        .press_sound_on_lock_screen(&command.caller, from_device_screen, plays)
                        .await?;
                }
                // Only the person in front of the device's own screen can talk: starting talk from
                // the page requires the locked screen (unlocked talk starts only from the hardware
                // power key), while stopping/closing an active unlocked talk panel is allowed from
                // the device's own screen (row 2429). Remote clients are always refused.
                match request.command {
                    crate::local::DeviceCommand::Lock(crate::local::LockCommand::Talk {
                        on: true,
                    }) if !self.is_device_screen_locked(&command.caller, command.same_computer) => {
                        return Err(crate::voice::refuse(
                            "device_not_locked",
                            "Talking to the locked device starts on its own locked screen.",
                            false,
                        ));
                    }
                    crate::local::DeviceCommand::Lock(crate::local::LockCommand::Talk {
                        on: false,
                    }) if !from_device_screen => {
                        return Err(crate::voice::refuse(
                            "device_not_locked",
                            "Talking to the locked device starts on its own locked screen.",
                            false,
                        ));
                    }
                    _ => {}
                }
                // Which agent the person sees is said by the device's own screen, and only while they can use it.
                if matches!(
                    request.command,
                    crate::local::DeviceCommand::Lock(crate::local::LockCommand::TalkTo { .. })
                ) && !from_device_screen
                {
                    return Err(crate::voice::refuse(
                        "device_screen_only",
                        "Only the device's own screen says which agent is open on it.",
                        false,
                    ));
                }
                let mut result = self
                    .runtime_state
                    .device_request_for_caller_arc(
                        self.runtime_state.device_services_arc(),
                        &command,
                        from_device_screen,
                        request.command,
                    )
                    .await?;
                // The lock screen needs signal and service status only.
                if let crate::local::DeviceResult::Mobile { mobile } = &mut result {
                    if self.is_device_screen_locked(&command.caller, command.same_computer) {
                        mobile.own_number = None;
                    }
                }
                if let crate::local::DeviceResult::Lock { lock } = &mut result {
                    lock.enforced_for_client =
                        self.is_device_screen_caller(&command.caller, command.same_computer);
                    // Row 2429 / 3427: expose talk state and target to the phone's own screen both
                    // while locked and while unlocked; never to remote clients. Fill local target
                    // display name so the locked screen identifies the agent even while local
                    // room/assistant resources are withheld behind the lock.
                    if lock.enforced_for_client {
                        lock.talk = self.runtime_state.device_services().talk();
                        lock.talk_to =
                            self.runtime_state
                                .device_services()
                                .talk_to()
                                .map(|mut agent| {
                                    if agent.kernel_id.is_none()
                                        && agent
                                            .name
                                            .as_deref()
                                            .map(str::trim)
                                            .unwrap_or("")
                                            .is_empty()
                                    {
                                        if let Ok(session) = self
                                            .runtime_state
                                            .session_with_agents(&agent.session_id)
                                        {
                                            let resolved = match session.assistant() {
                                                Some(assistant) => Some(assistant.name.clone()),
                                                None => session.agent_display_name(&agent.agent_id),
                                            };
                                            if let Some(name) =
                                                resolved.filter(|value| !value.trim().is_empty())
                                            {
                                                agent.name = Some(name);
                                            }
                                        }
                                    }
                                    agent
                                });
                    }
                    if lock.locked && command.is_terminal_caller() {
                        let locked_since_ms =
                            self.runtime_state.device_services().locked_since_ms();
                        lock.notifications =
                            crate::runtime::person_inbox::lock_notification_summaries(
                                &self.runtime_state,
                                &command.caller,
                                locked_since_ms,
                            );
                    }
                    let is_owner_terminal = matches!(
                        command.caller.connection_class,
                        None | Some(crate::local::KernelConnectionClass::Terminal)
                    );
                    self.runtime_state
                        .populate_lock_screen_cards(lock, is_owner_terminal)
                        .await;
                    if lock.locked && from_device_screen {
                        lock.sound = self.runtime_state.lock_screen_sound(&command.caller);
                    }
                }
                Ok(LocalDaemonResponse::Device { result })
            }),
            LocalDaemonRequest::Messages(request) => boxed_handler(|| async move {
                let result = self
                    .runtime_state
                    .messages_for_caller(&command, request.command)
                    .await?;
                Ok(LocalDaemonResponse::Messages { result })
            }),
            LocalDaemonRequest::Voice(request) => boxed_handler(|| async move {
                let result = self
                    .runtime_state
                    .voice_request(&command, &command_caller_user_id(&command), request.command)
                    .await?;
                Ok(LocalDaemonResponse::Voice { result })
            }),
            LocalDaemonRequest::VoiceConversation(request) => boxed_handler(|| async move {
                let result = self
                    .voice_conversation_request(
                        &command,
                        &command_caller_user_id(&command),
                        request.command,
                    )
                    .await?;
                Ok(LocalDaemonResponse::VoiceConversation { result })
            }),
            LocalDaemonRequest::SetAgentParent(request) => boxed_handler(|| async move {
                self.runtime_state
                    .set_agent_parent(
                        &command_caller_user_id(&command),
                        command.caller.metaagent_id.as_deref(),
                        request,
                    )
                    .await
            }),
            LocalDaemonRequest::SetAgentDeadline(request) => boxed_handler(|| async move {
                self.runtime_state
                    .set_agent_deadline(&command_caller_user_id(&command), request)
                    .await
            }),
            LocalDaemonRequest::GetAgentDeadline(request) => boxed_handler(|| async move {
                self.runtime_state
                    .read_agent_deadline(&command_caller_user_id(&command), request)
            }),
            LocalDaemonRequest::ListDescendants(request) => boxed_handler(|| async move {
                self.runtime_state
                    .list_descendants(&command_caller_user_id(&command), request)
            }),
            LocalDaemonRequest::Notes(request) => boxed_handler(|| async move {
                let result = self
                    .runtime_state
                    .notes_terminal_request(&command, request.command)
                    .await?;
                Ok(LocalDaemonResponse::Notes { result })
            }),
            LocalDaemonRequest::CaptureVisibleRegion(request) => boxed_handler(|| async move {
                let capture = self
                    .runtime_state
                    .capture_visible_region(&command, request)
                    .await?;
                Ok(LocalDaemonResponse::VisibleRegionCaptured { capture })
            }),
            LocalDaemonRequest::KernelBrowser(request) => boxed_handler(|| async move {
                let result = self
                    .runtime_state
                    .kernel_browser_terminal_request(&command, request.command)
                    .await?;
                Ok(LocalDaemonResponse::KernelBrowser { result })
            }),
            LocalDaemonRequest::PreviewWorkflowSchedule(request) => {
                boxed_handler(
                    || async move { self.runtime_state.preview_workflow_schedule(request) },
                )
            }
            LocalDaemonRequest::GetTerminalCommandCatalog(_) => {
                boxed_handler(|| async move { terminal_command_catalog_response() })
            }
            LocalDaemonRequest::RespondToInteraction(_) => boxed_handler(|| async move {
                Err(DaemonError::LocalTransport {
                    operation: "dispatch normal or background",
                    message: "interaction responses must be dispatched through the session runtime"
                        .to_string(),
                })
            }),
            LocalDaemonRequest::ArmDeploymentCredentialEnrollment(request) => {
                boxed_handler(|| async move {
                    execute_arm_credential_enrollment(
                        &self.credential_enrollment_control,
                        &self.runtime_state,
                        &command,
                        request,
                    )
                    .await
                })
            }
            LocalDaemonRequest::RequestCredentialEnrollmentInteraction(request) => {
                boxed_handler(|| async move {
                    execute_credential_enrollment_interaction(
                        &self.credential_enrollment_control,
                        &self.runtime_state,
                        &command,
                        request,
                    )
                    .await
                })
            }
            LocalDaemonRequest::RequestNativeProviderTurnInteraction(request) => {
                boxed_handler(|| async move {
                    execute_native_provider_interaction_request(
                        &self.runtime_state,
                        &command_caller_user_id(&command),
                        request,
                    )
                    .await
                })
            }
            LocalDaemonRequest::NativeProviderServer(request) => boxed_handler(|| async move {
                self.runtime_state
                    .native_provider_server_for_client(&command_caller_user_id(&command), request)
                    .await
            }),
            LocalDaemonRequest::LaunchProviderRun(request) => boxed_handler(|| async move {
                execute_provider_launch_command(&self.runtime_state, &command, request).await
            }),
            LocalDaemonRequest::LaunchProviderRuns(request) => boxed_handler(|| async move {
                execute_provider_batch_launch_command(&self.runtime_state, &command, request).await
            }),
            LocalDaemonRequest::RoomTerminal(request) => boxed_handler(|| async move {
                self.runtime_state
                    .room_terminal_for_client(&command.caller, request)
                    .await
            }),
            LocalDaemonRequest::RunCommand(request) => {
                boxed_handler(|| async move { self.run_command(&command.caller, request).await })
            }
            LocalDaemonRequest::KernelTerminal(request) => boxed_handler(|| async move {
                self.runtime_state
                    .kernel_terminal_for_client(&command.caller, request)
                    .await
            }),
            LocalDaemonRequest::RoomBrowserArtifact(request) => boxed_handler(|| async move {
                let result = self
                    .runtime_state
                    .room_browser_artifact_for_client(&command.caller, request)
                    .await?;
                Ok(LocalDaemonResponse::RoomBrowserArtifact { result })
            }),
            LocalDaemonRequest::CaptureRoomEnvironmentScreenshot(request) => {
                boxed_handler(|| async move {
                    let artifact = self
                        .runtime_state
                        .capture_room_environment_screenshot(&command.caller, request)
                        .await?;
                    Ok(LocalDaemonResponse::RoomEnvironmentScreenshotCaptured { artifact })
                })
            }
            LocalDaemonRequest::ReadRoomEnvironmentScreenshotChunk(request) => {
                boxed_handler(|| async move {
                    let chunk = self
                        .runtime_state
                        .read_room_environment_screenshot_chunk(&command.caller, request)
                        .await?;
                    Ok(LocalDaemonResponse::RoomEnvironmentScreenshotChunk { chunk })
                })
            }
            LocalDaemonRequest::ListArchivedSessions(_) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                let sessions = self.runtime_state.list_archived_sessions(&caller_user_id)?;
                Ok(LocalDaemonResponse::ArchivedSessionsListed { sessions })
            }),
            request @ (LocalDaemonRequest::ListSessions(_)
            | LocalDaemonRequest::ResolveSession(_)
            | LocalDaemonRequest::GetSessionState(_)
            | LocalDaemonRequest::GetRoomEnvironmentState(_)
            | LocalDaemonRequest::GetRoomEnvironmentSlice(_)
            | LocalDaemonRequest::GetRoomEnvironmentResourceInventory(_)
            | LocalDaemonRequest::GetRoomEnvironmentTabAccessibility(_)
            | LocalDaemonRequest::GetRoomEnvironmentEvents(_)
            | LocalDaemonRequest::ListRoomEnvironmentActionHistory(_)
            | LocalDaemonRequest::ListAgents(_)) => boxed_handler(|| async move {
                execute_session_read_request(&self.runtime_state, request).await
            }),
            request @ (LocalDaemonRequest::SearchMetaagentCommands(_)
            | LocalDaemonRequest::GetMetaagentTurnOverview(_)
            | LocalDaemonRequest::GetMetaagentTurnBlob(_)
            | LocalDaemonRequest::ListMetaagentEvents(_)
            | LocalDaemonRequest::ReadMetaagentEvent(_)
            | LocalDaemonRequest::AckMetaagentEvents(_)) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_metaagent_event_request(&self.runtime_state, request, &caller_user_id).await
            }),
            request @ (LocalDaemonRequest::UpdateMetaagentTask(_)
            | LocalDaemonRequest::PauseMetaagentTask(_)
            | LocalDaemonRequest::ResumeMetaagentTask(_)
            | LocalDaemonRequest::AbortMetaagentTask(_)) => boxed_handler(|| async move {
                self.runtime_state
                    .execute_metaagent_task_request(&command_caller_user_id(&command), request)
                    .await
            }),
            request @ LocalDaemonRequest::GetDaemonHealth(_) => boxed_handler(|| async move {
                execute_daemon_health_request(
                    &self.daemon_health_cache,
                    self.daemon_health_projection_input(0),
                    request,
                )
                .await
            }),
            LocalDaemonRequest::GetKernelResourceTelemetry(_) => boxed_handler(|| async move {
                execute_kernel_resource_telemetry_request(self.config_projection.snapshot())
            }),
            LocalDaemonRequest::ExportDebugBundle(request) => boxed_handler(|| async move {
                if command.source == crate::runtime::command::KernelCommandSource::RelayClient
                    && !self.relay_caller_acts_for_owner(&command.caller)
                {
                    let owner_user_id = crate::runtime::self_host_terminal_grants::owner_user_id(
                        &self.config_projection.snapshot(),
                    );
                    return Err(DaemonError::OwnershipAccessDenied {
                        user_id: command.caller.user_id.clone().unwrap_or_default(),
                        owner_user_id,
                        resource: "this kernel".into(),
                        operation: "export debug bundle",
                    });
                }
                let runtime_state = self.runtime_state.clone();
                in_export_turn(move || {
                    // Listed once the export's turn has come: a profile added meanwhile counts.
                    let own_browser_scope =
                        crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                            "local",
                        );
                    let (browser_scopes, withhold_all) =
                        match runtime_state.owned.kernel_browser_host.profile_keys() {
                            Ok(mut scopes) => {
                                if !scopes.contains(&own_browser_scope) {
                                    scopes.push(own_browser_scope);
                                }
                                (scopes, false)
                            }
                            Err(_) => (vec![own_browser_scope], true),
                        };
                    let session_id = request.session_id.clone();
                    let mut scrubbers: Vec<(
                        &crate::runtime::state::room_secret_observation::RoomSecretObservations,
                        &str,
                    )> = Vec::with_capacity(1 + browser_scopes.len());
                    scrubbers.push((
                        &runtime_state.owned.room_secret_observations,
                        session_id.as_str(),
                    ));
                    for scope in &browser_scopes {
                        scrubbers.push((
                            &runtime_state.owned.kernel_browser_secret_observations,
                            scope.as_str(),
                        ));
                    }
                    execute_export_debug_bundle_request_with_scrubbers(
                        request,
                        &scrubbers,
                        withhold_all,
                    )
                })
                .await
            }),
            LocalDaemonRequest::GetAgentUsageSnapshot(request) => boxed_handler(|| async move {
                let (_, kernels) = self.remote_relay_inventory_projection.snapshot();
                let runtime_state = self.runtime_state.clone();
                let caller_user_id = command_caller_user_id(&command);
                tokio::task::spawn_blocking(move || {
                    runtime_state.agent_usage_snapshot_response(request, &kernels, &caller_user_id)
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "read agent usage snapshot",
                    message: format!("agent usage snapshot worker failed: {error}"),
                })?
            }),
            LocalDaemonRequest::SetUsageAlert(request) => boxed_handler(|| async move {
                let runtime_state = self.runtime_state.clone();
                let caller = command.caller.clone();
                tokio::task::spawn_blocking(move || {
                    crate::runtime::usage_alerts::execute_set_usage_alert(
                        &runtime_state,
                        request,
                        &caller,
                    )
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "set usage alert",
                    message: format!("set usage alert worker failed: {error}"),
                })?
            }),
            request @ (LocalDaemonRequest::GetProviderRun(_)
            | LocalDaemonRequest::UpdateProviderRunSelection(_)) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_provider_run_request(
                    &self.runtime_state,
                    &self.provider_catalog_projection,
                    &caller_user_id,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::GetPromptInputHistory(_)
            | LocalDaemonRequest::RecordPromptInputHistory(_)) => boxed_handler(|| async move {
                execute_prompt_input_request(
                    self.operational_history_store.clone(),
                    &self.runtime_state,
                    &command_caller_user_id(&command),
                    request,
                )
                .await
            }),
            request if super::slice_authorization::is_slice_request(&request) => {
                boxed_handler(|| async move {
                    execute_slice_request(
                        &self.runtime_state,
                        &self.config_projection,
                        Some(Arc::clone(&self.relay_state)),
                        &command.caller,
                        self.managed_kernel_registration.as_ref(),
                        request,
                    )
                    .await
                })
            }
            // The relay connection that holds the subscription answers it before the router.
            LocalDaemonRequest::RegisterUiSurface(_)
            | LocalDaemonRequest::UpdateUiState(_)
            | LocalDaemonRequest::AnswerUiAction(_)
            | LocalDaemonRequest::UnregisterUiSurface(_) => boxed_handler(|| async move {
                Err(DaemonError::MachineRequest {
                    code: "ui_surface_relay_only".into(),
                    message: "UI surface requests are answered over the relay link that holds the ui_surface subscription; send them there".into(),
                })
            }),
            LocalDaemonRequest::WatchKernelResources(_) => boxed_handler(|| async move {
                Err(DaemonError::MachineRequest {
                    code: "kernel_resources_subscription_required".into(),
                    message: "open a kernel_resources subscription with this id, then watch".into(),
                })
            }),
            request @ (LocalDaemonRequest::GetProviderCatalog(_)
            | LocalDaemonRequest::GetClientCatalogSnapshot(_)
            | LocalDaemonRequest::GetClientCatalogRevisions(_)
            | LocalDaemonRequest::GetProviderCommandCatalogs(_)) => boxed_handler(|| async move {
                if let LocalDaemonRequest::GetClientCatalogSnapshot(ref snapshot_request) = request
                {
                    self.maybe_record_owner_time_zone(
                        &command,
                        snapshot_request.client_time_zone.as_deref(),
                    );
                }
                execute_provider_catalog_request(
                    &self.provider_catalog_projection,
                    &self.config_projection,
                    self.runtime_state.provider_account_profile_registry(),
                    &command_caller_user_id(&command),
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::InstallMcpServer(_)
            | LocalDaemonRequest::UpdateMcpServer(_)
            | LocalDaemonRequest::UninstallMcpServer(_)
            | LocalDaemonRequest::ImportMcpServers(_)
            | LocalDaemonRequest::ImportProviderCapabilities(_)
            | LocalDaemonRequest::GetMcpServer(_)
            | LocalDaemonRequest::ListMcpServers(_)
            | LocalDaemonRequest::RegisterEnvironment(_)
            | LocalDaemonRequest::RemoveEnvironment(_)
            | LocalDaemonRequest::GetEnvironment(_)
            | LocalDaemonRequest::ListEnvironments(_)
            | LocalDaemonRequest::ValidateScript(_)
            | LocalDaemonRequest::RegisterScript(_)
            | LocalDaemonRequest::RemoveScript(_)
            | LocalDaemonRequest::GetScript(_)
            | LocalDaemonRequest::ListScripts(_)
            | LocalDaemonRequest::RegisterCredential(_)
            | LocalDaemonRequest::UpsertCredential(_)
            | LocalDaemonRequest::RemoveCredential(_)
            | LocalDaemonRequest::GetCredential(_)
            | LocalDaemonRequest::ListCredentials(_)
            | LocalDaemonRequest::RegisterConnector(_)
            | LocalDaemonRequest::UpsertConnector(_)
            | LocalDaemonRequest::RegisterConnectorAdapter(_)
            | LocalDaemonRequest::RemoveConnectorAdapter(_)
            | LocalDaemonRequest::GetConnectorAdapter(_)
            | LocalDaemonRequest::ListConnectorAdapters(_)
            | LocalDaemonRequest::RemoveConnector(_)
            | LocalDaemonRequest::GetConnector(_)
            | LocalDaemonRequest::ListConnectors(_)
            | LocalDaemonRequest::TestConnector(_)) => boxed_handler(|| async move {
                let credential_vault = self
                    .config_projection
                    .snapshot()
                    .user_config
                    .credential_vault;
                execute_capability_registry_request(&self.runtime_state, request, credential_vault)
                    .await
            }),
            request @ LocalDaemonRequest::RelayStatus(_) => boxed_handler(|| async move {
                execute_relay_config_request(
                    &self.runtime_state,
                    Arc::clone(&self.relay_state),
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ConfigureRelay(_)
            | LocalDaemonRequest::SetMachineName(_)) => boxed_handler(|| async move {
                execute_relay_config_request(
                    &self.runtime_state,
                    Arc::clone(&self.relay_state),
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::CloudRelayStatus(_)
            | LocalDaemonRequest::StartCloudRelayLogin(_)
            | LocalDaemonRequest::PollCloudRelayLogin(_)
            | LocalDaemonRequest::ApproveCloudRelayLogin(_)
            | LocalDaemonRequest::ListCloudRelayLoginApprovals(_)
            | LocalDaemonRequest::LogoutCloudRelay(_)
            | LocalDaemonRequest::ConnectCloudRelay(_)
            | LocalDaemonRequest::IssueCloudRelayClientToken(_)
            | LocalDaemonRequest::ResolveKernelClientConnection(_)) => {
                boxed_handler(|| async move {
                    execute_cloud_relay_request(
                        &self.runtime_state,
                        &self.config_projection,
                        &self.provider_catalog_projection,
                        &self.remote_relay_inventory_projection,
                        Arc::clone(&self.relay_state),
                        &command,
                        request,
                    )
                    .await
                })
            }
            request @ (LocalDaemonRequest::GetUserConfig(_)
            | LocalDaemonRequest::GetUserConfigSchema(_)
            | LocalDaemonRequest::SetUserConfigValue(_)
            | LocalDaemonRequest::SetWorkspaceLiveSyncMode(_)
            | LocalDaemonRequest::UnsetUserConfigValue(_)
            | LocalDaemonRequest::OwnerVault(_)
            | LocalDaemonRequest::SetCredentialSecret(_)
            | LocalDaemonRequest::DeleteCredentialSecret(_)
            | LocalDaemonRequest::SetProviderAccountCredential(_)
            | LocalDaemonRequest::GetCredentialVaultStatus(_)
            | LocalDaemonRequest::LockCredentialVault(_)
            | LocalDaemonRequest::UnlockCredentialVault(_)
            | LocalDaemonRequest::CreateCredentialVault(_)
            | LocalDaemonRequest::SealCredentialVaultKey(_)
            | LocalDaemonRequest::SetCredentialVaultUnlockAtStart(_)
            | LocalDaemonRequest::ManageCredentialVault(_)) => boxed_handler(|| async move {
                execute_user_config_request(
                    &self.config_projection,
                    &self.runtime_state,
                    &command,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListPromptSettings(_)
            | LocalDaemonRequest::GetPromptSetting(_)
            | LocalDaemonRequest::UpdatePromptSetting(_)
            | LocalDaemonRequest::PreviewPromptSetting(_)
            | LocalDaemonRequest::ResetPromptSetting(_)
            | LocalDaemonRequest::ResetAllPromptSettings(_)) => boxed_handler(|| async move {
                execute_prompt_settings_request(&self.config_projection, &command, request).await
            }),
            request @ LocalDaemonRequest::DeleteKernel(_) => boxed_handler(|| async move {
                execute_kernel_lifecycle_request(
                    &self.config_projection,
                    &self.runtime_state,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListRemoteMachines(_)
            | LocalDaemonRequest::ListRemoteMachineKernels(_)
            | LocalDaemonRequest::QueryFreshRemoteMachineKernels(_)) => {
                boxed_handler(|| async move {
                    execute_remote_relay_inventory_request(
                        Arc::clone(&self.relay_state),
                        self.config_projection.clone(),
                        self.remote_relay_inventory_projection.clone(),
                        request,
                    )
                    .await
                })
            }
            LocalDaemonRequest::ReadAgentTriggerTranscript(request) => {
                boxed_handler(|| async move {
                    // Gateway startup waits for this read before creation can settle.
                    // Keep it outside the session command lane, like ordinary history reads.
                    let caller = command_caller_user_id(&command);
                    self.runtime_state
                        .read_agent_trigger_transcript(request, &caller)
                        .await
                })
            }
            LocalDaemonRequest::ReadAgentTriggerReply(request) => boxed_handler(|| async move {
                // A sync response polls this while the firing's turn runs on the session lane.
                let caller = command_caller_user_id(&command);
                self.runtime_state
                    .read_agent_trigger_reply(request, &caller)
                    .await
            }),
            LocalDaemonRequest::ReadAgentVisitorAccess(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                self.runtime_state
                    .read_agent_visitor_access(request, &caller)
            }),
            LocalDaemonRequest::OpenAgentTriggerVisitor(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                self.runtime_state
                    .open_agent_trigger_visitor(request, &caller)
            }),
            LocalDaemonRequest::ReadAgentTriggerPicture(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                self.runtime_state
                    .read_agent_trigger_picture(request, &caller)
                    .await
            }),
            LocalDaemonRequest::ReadAgentTriggerHttpOptions(request) => {
                boxed_handler(|| async move {
                    let caller = command_caller_user_id(&command);
                    self.runtime_state
                        .read_agent_trigger_http_options(request, &caller)
                })
            }
            LocalDaemonRequest::OwnerView(request) => {
                boxed_handler(
                    || async move { self.runtime_state.owner_view_request(&command, request) },
                )
            }
            LocalDaemonRequest::GetPersonInbox(_) => boxed_handler(|| async move {
                let mut response = crate::runtime::person_inbox::execute_person_inbox_request(
                    &self.runtime_state,
                    &command.caller,
                )?;
                if let LocalDaemonResponse::PersonInbox { cards, .. } = &mut response {
                    self.runtime_state.redact_calls_in_inbox(
                        self.runtime_state.call_texts_for(&command),
                        cards.iter_mut(),
                    );
                }
                Ok(response)
            }),
            LocalDaemonRequest::ListInboxCards(request) => boxed_handler(|| async move {
                let mut response = crate::runtime::person_inbox::listing::execute_list_inbox_cards(
                    &self.runtime_state,
                    request,
                    &command.caller,
                    self.local_daemon_id(),
                    self.kernel_gateway.own_name(),
                )?;
                if let LocalDaemonResponse::InboxCards { entries, .. } = &mut response {
                    self.runtime_state.redact_calls_in_inbox(
                        self.runtime_state.call_texts_for(&command),
                        entries.iter_mut().map(|entry| &mut entry.card),
                    );
                }
                Ok(response)
            }),
            LocalDaemonRequest::PersonContacts(request) => {
                boxed_handler(
                    || async move { self.person_contacts(&command, request.command).await },
                )
            }
            LocalDaemonRequest::SyncPersonDoc(request) => {
                boxed_handler(|| async move { self.sync_person_doc(&command, request) })
            }
            LocalDaemonRequest::ReadLocalUiState(_) => {
                boxed_handler(|| async move { self.read_local_ui_state(&command) })
            }
            LocalDaemonRequest::SaveLocalUiState(request) => {
                boxed_handler(|| async move { self.save_local_ui_state(&command, request) })
            }
            LocalDaemonRequest::ReadPersonAsset(request) => {
                boxed_handler(|| async move { self.read_person_asset(&command, request).await })
            }
            LocalDaemonRequest::WritePersonAsset(request) => {
                boxed_handler(|| async move { self.write_person_asset(&command, request).await })
            }
            LocalDaemonRequest::SetInboxCardState(request) => boxed_handler(|| async move {
                crate::runtime::person_inbox::phone_sign_in::set_inbox_card_state(
                    &self.runtime_state,
                    request,
                    &command.caller,
                )
                .await
            }),
            LocalDaemonRequest::SetInboxMute(request) => boxed_handler(|| async move {
                crate::runtime::person_inbox::execute_set_inbox_mute(
                    &self.runtime_state,
                    request,
                    &command.caller,
                )
            }),
            LocalDaemonRequest::SetAppNotificationRule(request) => boxed_handler(|| async move {
                crate::runtime::person_inbox::execute_set_app_notification_rule(
                    &self.runtime_state,
                    request,
                    &command.caller,
                )
            }),
            LocalDaemonRequest::ListComponentUpdates(request) => {
                boxed_handler(|| async move { self.list_component_updates(request).await })
            }
            LocalDaemonRequest::SkipComponentUpdate(request) => {
                boxed_handler(|| async move { self.skip_component_update(request).await })
            }
            LocalDaemonRequest::ApplyComponentUpdate(request) => {
                boxed_handler(|| async move { self.apply_component_update(request).await })
            }
            LocalDaemonRequest::ListNotificationSubscriptions(_) => boxed_handler(|| async move {
                self.runtime_state
                    .list_notification_subscriptions(&command_caller_user_id(&command))
            }),
            LocalDaemonRequest::UpdateNotificationSubscription(request) => {
                boxed_handler(|| async move {
                    self.runtime_state
                        .update_notification_subscription(
                            request,
                            &command_caller_user_id(&command),
                        )
                        .await
                })
            }
            LocalDaemonRequest::RemoveNotificationSubscription(request) => {
                boxed_handler(|| async move {
                    self.runtime_state
                        .remove_notification_subscription(
                            &request.subscription_id,
                            &command_caller_user_id(&command),
                        )
                        .await
                })
            }
            LocalDaemonRequest::TestNotificationSubscription(request) => {
                boxed_handler(|| async move {
                    self.runtime_state.test_notification_subscription(
                        &request.subscription_id,
                        &command_caller_user_id(&command),
                    )
                })
            }
            LocalDaemonRequest::ReadNotificationTrace(request) => boxed_handler(|| async move {
                self.runtime_state.read_notification_trace(
                    &request.subscription_id,
                    &command_caller_user_id(&command),
                )
            }),
            request @ (LocalDaemonRequest::GetRoomListSnapshot(_)
            | LocalDaemonRequest::ListRoomListSessions(_)) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                let directory = if crate::runtime::cloud_relay_authorization::kernel_cloud_owner(
                    &self.config_projection.snapshot(),
                    &command,
                ) {
                    self.remote_relay_inventory_projection.clone()
                } else {
                    Default::default()
                };
                execute_room_list_request(
                    &self.runtime_state,
                    &self.session_projection,
                    &self.room_list_session_summaries,
                    Arc::clone(&self.relay_state),
                    self.config_projection.clone(),
                    directory,
                    request,
                    &caller_user_id,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListExternalProviderSessions(_)
            | LocalDaemonRequest::RefreshExternalProviderSessions(_)
            | LocalDaemonRequest::ImportExternalProviderSession(_)
            | LocalDaemonRequest::ImportExternalProviderAgent(_)) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_external_provider_session_request(
                    &self.app,
                    Some(&self.runtime_state),
                    request,
                    &caller_user_id,
                )
                .await
            }),
            LocalDaemonRequest::RegisterWorkflowPublicationEndpoint(request) => {
                boxed_handler(|| async move {
                    let caller_user_id = command_caller_user_id(&command);
                    let relay_peer_client =
                        crate::transport::relay_client::relay_peer_client_port_for_state(
                            Arc::clone(&self.relay_state),
                        );
                    execute_register_workflow_publication_endpoint_request(
                        &self.runtime_state,
                        &self.config_projection,
                        relay_peer_client.as_ref(),
                        request,
                        &caller_user_id,
                    )
                    .await
                })
            }
            LocalDaemonRequest::ControlWorkflowPublicationRuntime(request) => {
                boxed_handler(|| async move {
                    let caller_user_id = command_caller_user_id(&command);
                    execute_control_workflow_publication_runtime_request(
                        &self.runtime_state,
                        request,
                        &caller_user_id,
                    )
                    .await
                })
            }
            LocalDaemonRequest::BindWorkflowPublicationDeployment(request) => {
                boxed_handler(|| async move {
                    let caller_user_id = command_caller_user_id(&command);
                    let relay_peer_client =
                        crate::transport::relay_client::relay_peer_client_port_for_state(
                            Arc::clone(&self.relay_state),
                        );
                    execute_bind_workflow_publication_deployment_request(
                        &self.runtime_state,
                        &self.config_projection,
                        relay_peer_client.as_ref(),
                        request,
                        &caller_user_id,
                    )
                    .await
                })
            }
            request @ (LocalDaemonRequest::SearchWorkspaceDirectories(_)
            | LocalDaemonRequest::CreateWorkspaceDirectory(_)
            | LocalDaemonRequest::ListWorkspaceWorktrees(_)
            | LocalDaemonRequest::CreateWorkspaceWorktree(_)
            | LocalDaemonRequest::DeleteWorkspaceWorktree(_)
            | LocalDaemonRequest::GetWorkspaceGitOverview(_)
            | LocalDaemonRequest::ListWorkspaceFiles(_)
            | LocalDaemonRequest::GetWorkspaceFileContent(_)
            | LocalDaemonRequest::CommitWorkspaceChanges(_)) => boxed_handler(|| async move {
                execute_workspace_command_request(
                    &self.runtime_state,
                    &self.session_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::RunAgentUtility(_)
            | LocalDaemonRequest::GenerateWorkspaceCommitMessage(_)) => {
                boxed_handler(|| async move {
                    execute_agent_utility_request(
                        &self.runtime_state,
                        &self.config_projection,
                        &command_caller_user_id(&command),
                        request,
                    )
                    .await
                })
            }
            request @ (LocalDaemonRequest::ApproveRemoteMachine(_)
            | LocalDaemonRequest::ForgetRemoteMachine(_)) => boxed_handler(|| async move {
                execute_remote_machine_registry_request(
                    &self.runtime_state,
                    &self.app,
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    &self.remote_relay_inventory_projection,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::ListSessionMembers(_)
            | LocalDaemonRequest::CreateSessionInvite(_)
            | LocalDaemonRequest::JoinSessionInvite(_)
            | LocalDaemonRequest::RevokeSessionInvite(_)
            | LocalDaemonRequest::CreateWorkspaceLink(_)
            | LocalDaemonRequest::ListWorkspaceLinks(_)
            | LocalDaemonRequest::ShowWorkspaceLink(_)
            | LocalDaemonRequest::AttachWorkspaceLink(_)
            | LocalDaemonRequest::DetachWorkspaceLink(_)
            | LocalDaemonRequest::GetWorkspaceLiveSyncStatus(_)) => boxed_handler(|| async move {
                execute_session_collaboration_request(
                    &self.runtime_state,
                    &self.config_projection,
                    &command,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::RelayIssuerStatus(_)
            | LocalDaemonRequest::ConfigureRelayIssuer(_)
            | LocalDaemonRequest::IssueRelayClientToken(_)) => boxed_handler(|| async move {
                crate::runtime::relay_issuer::execute_relay_issuer_request(
                    &self.config_projection.snapshot(),
                    &command.caller,
                    request,
                )
            }),
            request @ (LocalDaemonRequest::CreatePairingInvite(_)
            | LocalDaemonRequest::JoinPairingInvite(_)
            | LocalDaemonRequest::CreateTerminalPairingLink(_)
            | LocalDaemonRequest::JoinTerminalPairingLink(_)
            | LocalDaemonRequest::ListTerminals(_)
            | LocalDaemonRequest::ListPairedClients(_)
            | LocalDaemonRequest::RecordPairedClient(_)
            | LocalDaemonRequest::RevokePairedClient(_)) => boxed_handler(|| async move {
                let approved_by = self.runtime_state.assistant_approval_origin(&command);
                execute_pairing_request(
                    &self.runtime_state,
                    &self.config_projection,
                    &self.provider_catalog_projection,
                    approved_by,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::GetProviderAuthStatus(_)
            | LocalDaemonRequest::StartProviderLogin(_)
            | LocalDaemonRequest::GetProviderLoginStatus(_)
            | LocalDaemonRequest::SendProviderLoginInput(_)
            | LocalDaemonRequest::SendProviderLoginVaultEntry(_)
            | LocalDaemonRequest::CancelProviderLogin(_)) => boxed_handler(|| async move {
                execute_provider_auth_request(&self.runtime_state, &command, request).await
            }),
            LocalDaemonRequest::ListProviderAccountCopyOffers(_) => boxed_handler(|| async move {
                self.runtime_state
                    .list_provider_account_copy_offers(&command_caller_user_id(&command))
                    .await
                    .map(|list| LocalDaemonResponse::ProviderAccountCopyOffers {
                        offers: list.offers,
                        unavailable_peers: list.unavailable_peers,
                    })
            }),
            LocalDaemonRequest::CopyProviderAccountToKernel(request) => {
                boxed_handler(|| async move {
                    let caller = command_caller_user_id(&command);
                    self.runtime_state
                        .begin_provider_account_copy_to_kernel(&caller, request)
                        .await
                        .map(
                            crate::provider_account_copy::ProviderAccountCopyOutcome::into_response,
                        )
                })
            }
            LocalDaemonRequest::CopyVaultEntryToKernel(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                self.runtime_state
                    .copy_vault_entry_to_kernel(&caller, request)
                    .await
                    .map(|receipt| LocalDaemonResponse::VaultEntryCopied { receipt })
            }),
            request @ (LocalDaemonRequest::GetProviderUsageSnapshot(_)
            | LocalDaemonRequest::ListProviderAccountProfiles(_)
            | LocalDaemonRequest::GetProviderAccountProfile(_)
            | LocalDaemonRequest::CreateProviderAccountProfile(_)
            | LocalDaemonRequest::LinkProviderAccountProfile(_)
            | LocalDaemonRequest::ImportNativeProviderAccountProfile(_)
            | LocalDaemonRequest::RenameProviderAccountProfile(_)
            | LocalDaemonRequest::SetDefaultProviderAccountProfile(_)
            | LocalDaemonRequest::RefreshProviderAccountProfile(_)
            | LocalDaemonRequest::RemoveProviderAccountProfile(_)
            | LocalDaemonRequest::DeleteProviderAccountProfileData(_)) => {
                boxed_handler(|| async move {
                    let caller_user_id = command_caller_user_id(&command);
                    execute_provider_account_request(&self.runtime_state, &caller_user_id, request)
                        .await
                })
            }
            request @ LocalDaemonRequest::LogoutProvider(_) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_provider_run_request(
                    &self.runtime_state,
                    &self.provider_catalog_projection,
                    &caller_user_id,
                    request,
                )
                .await
            }),
            LocalDaemonRequest::StopSessionProcesses(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                use crate::runtime::process_resources::{
                    ProcessControlOutcome, ProcessControlResult, ProcessControlTarget,
                };
                let jobs: Vec<String> = match &request.target {
                    ProcessControlTarget::Process { process_id } => vec![process_id.clone()],
                    ProcessControlTarget::Agent { agent_id } => self
                        .runtime_state
                        .session_jobs(&request.session_id)
                        .into_iter()
                        .filter(|job| job.agent_id == *agent_id && job.result.is_none())
                        .map(|job| job.job_id)
                        .collect(),
                };
                let mut stopped_jobs = Vec::new();
                for id in jobs {
                    if self.runtime_state.cancel_session_job(
                        &request.session_id,
                        &command.caller,
                        &id,
                    )? {
                        stopped_jobs.push(id);
                    }
                }
                let result = if matches!(&request.target, ProcessControlTarget::Process { .. })
                    && !stopped_jobs.is_empty()
                {
                    ProcessControlResult {
                        outcome: ProcessControlOutcome::OutsideEnd,
                        process_ids: stopped_jobs,
                    }
                } else {
                    let mut result = self
                        .runtime_state
                        .stop_session_processes(&request.session_id, &caller, request.target)
                        .await?;
                    result.process_ids.extend(stopped_jobs);
                    result
                };
                Ok(LocalDaemonResponse::SessionProcessesStopped { result })
            }),
            LocalDaemonRequest::GetRemoteJobPolicy(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                let result = self.runtime_state.remote_job_policy(
                    &request.session_id,
                    request.agent_id.as_deref(),
                    request.project,
                    &caller,
                )?;
                Ok(LocalDaemonResponse::RemoteJobPolicy { result })
            }),
            LocalDaemonRequest::SetRemoteJobPolicy(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                let result = self.runtime_state.set_remote_job_policy(
                    &request.session_id,
                    request.agent_id.as_deref(),
                    request.project,
                    &caller,
                    request.policy,
                )?;
                Ok(LocalDaemonResponse::RemoteJobPolicy { result })
            }),
            LocalDaemonRequest::RunSessionProcessRemotely(request) => {
                boxed_handler(|| async move {
                    let job_id = self
                        .runtime_state
                        .with_job_router(self.clone())
                        .run_session_process_remotely(
                            &request.session_id,
                            &command.caller,
                            &request.process_id,
                            request.kernel.as_deref(),
                        )
                        .await?;
                    Ok(LocalDaemonResponse::SessionProcessRemoteStarted {
                        session_id: request.session_id,
                        process_id: request.process_id,
                        job_id,
                    })
                })
            }
            LocalDaemonRequest::StartSessionProcessNow(request) => boxed_handler(|| async move {
                let caller = command_caller_user_id(&command);
                if !self.runtime_state.start_session_job_now(
                    &request.session_id,
                    &command.caller,
                    &request.process_id,
                )? {
                    self.runtime_state
                        .start_session_process_now(
                            &request.session_id,
                            &caller,
                            &request.process_id,
                        )
                        .await?;
                }
                Ok(LocalDaemonResponse::SessionProcessStartedNow {
                    process_id: request.process_id,
                })
            }),
            request @ (LocalDaemonRequest::ListProviderProcesses(_)
            | LocalDaemonRequest::TeardownProviderProcesses(_)) => boxed_handler(|| async move {
                let caller_user_id = command_caller_user_id(&command);
                execute_provider_process_request(
                    &self.runtime_state,
                    &self.session_projection,
                    &self.agent_runtime_projection,
                    &self.provider_process_projection,
                    &self.provider_run_projection,
                    &caller_user_id,
                    request,
                )
                .await
            }),
            request @ (LocalDaemonRequest::GetSessionUsage(_)
            | LocalDaemonRequest::GetSessionHistoryOutline(_)
            | LocalDaemonRequest::GetSessionHistoryBlobContent(_)
            | LocalDaemonRequest::GetSessionHistoryBlobContents(_)
            | LocalDaemonRequest::PeekAgentTranscript(_)
            | LocalDaemonRequest::ReadAgentTranscriptEntry(_)
            | LocalDaemonRequest::QueryRecall(_)
            | LocalDaemonRequest::SearchRecall(_)
            | LocalDaemonRequest::SemanticSearchRecall(_)) => boxed_handler(|| async move {
                let request = authorize_history_request(
                    &self.runtime_state,
                    &command_caller_user_id(&command),
                    request,
                )
                .await?;
                execute_history_request(
                    self.history_store.clone(),
                    self.operational_history_store.clone(),
                    &self.runtime_state,
                    &self.config_projection,
                    request,
                )
                .await
            }),
            LocalDaemonRequest::PumpTerminalOutput(request) => {
                boxed_handler(
                    || async move { self.terminal_output_executor.execute(request).await },
                )
            }
            LocalDaemonRequest::AppendNativeProviderOutput(request) => {
                boxed_handler(|| async move {
                    execute_append_native_provider_output_request(
                        &self.runtime_state,
                        &self.session_projection,
                        &self.agent_runtime_projection,
                        request,
                    )
                    .await
                })
            }
            LocalDaemonRequest::AppendNativeProviderOutputBatch(request) => {
                boxed_handler(|| async move {
                    execute_append_native_provider_output_batch_request(
                        &self.runtime_state,
                        &self.session_projection,
                        &self.agent_runtime_projection,
                        request,
                    )
                    .await
                })
            }
            request @ (LocalDaemonRequest::ReadDirectoryTree(_)
            | LocalDaemonRequest::ReadFile(_)
            | LocalDaemonRequest::EditFile(_)
            | LocalDaemonRequest::InspectGit(_)
            | LocalDaemonRequest::CaptureScreenshot(_)
            | LocalDaemonRequest::StoreTransferredFile(_)) => boxed_handler(|| async move {
                execute_required_capability_request(
                    &self.capability_runtime,
                    self.capability_health.clone(),
                    request,
                )
                .await
            }),
            LocalDaemonRequest::SkillsV2(request) => boxed_handler(|| async move {
                let caller = crate::runtime::session_membership::command_session_user_id(&command)
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "skills.v2.authorize",
                        message: "an authenticated user identity is required for Skills".into(),
                    })?;
                self.dispatch_skills_v2(&command, request, &caller).await
            }),
            LocalDaemonRequest::SubmitPrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_submit(&command, request)
                    .await
            }),
            LocalDaemonRequest::SubmitPrompts(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_submit_batch(&command, request)
                    .await
            }),
            LocalDaemonRequest::CompletePrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_complete(&command, request)
                    .await
            }),
            LocalDaemonRequest::CancelActivePrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_cancel(&command, request)
                    .await
            }),
            LocalDaemonRequest::SteerActivePrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_steer_active(&command, request)
                    .await
            }),
            LocalDaemonRequest::SteerQueuedPrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_steer_queued(&command, request)
                    .await
            }),
            LocalDaemonRequest::CancelQueuedPrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_cancel_queued(&command, request)
                    .await
            }),
            LocalDaemonRequest::UpdateQueuedPrompt(request) => boxed_handler(|| async move {
                self.agent_runtime
                    .dispatch_prompt_update_queued(&command, request)
                    .await
            }),
            request => boxed_handler(|| async move {
                if is_workflow_command(&request) {
                    self.workflow_runtime
                        .with_command_authority(&self.runtime_state)
                        .dispatch_workflow_command(command, request)
                        .await
                } else if is_interactive_command(&request) {
                    self.dispatch_interactive(command, request).await
                } else {
                    unreachable!("normal/background request should be handled before fallback")
                }
            }),
        }
    }
}

pub(crate) use crate::runtime::state::call_texts::redact_call_result_for_lock;
