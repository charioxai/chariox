// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::{
    AcknowledgeAgentOutputSeenRequest, AliasSessionRequest, ArchiveProjectRequest,
    AttachToSessionRequest, CancelRoomEnvironmentActionRequest, CycleAgentFocusRequest,
    DeleteProjectRequest, DeleteSessionRequest, DetachFromSessionRequest, DismissRoomSetupRequest,
    EndSessionRequest, FocusAgentRequest, ListProjectsRequest, LocalDaemonRequest,
    LocalDaemonResponse, ReadRoomEnvironmentClipboardRequest, ReleaseRoomEnvironmentInputRequest,
    RenameProjectRequest, RequestRoomEnvironmentInputTakeoverRequest, RespondToInteractionRequest,
    RestoreProjectRequest, RestoreSessionRequest, RetryRoomEnvironmentRequest,
    RetryRoomSetupRequest, SetRoomBrowserBarRequest, StartRoomEnvironmentRequest,
    StopRoomEnvironmentRequest, SubmitRoomEnvironmentActionRequest,
    SubmitRoomEnvironmentBrowserActionRequest, SuggestSessionAliasRequest,
    UpdateProjectWorkspacesRequest, UpdateRoomEnvironmentPointerRequest,
    UpdateRoomEnvironmentViewportRequest, UpdateSessionConfigRequest,
};
use crate::runtime::state::KernelRuntimeState;
use crate::session::CreateSessionRequest;

use super::projection_policy::{
    session_id_for_projection_refresh, session_response_projection_action, SessionProjectionAction,
};

pub mod agent;
pub mod terminal;

#[derive(Clone)]
pub struct SessionRuntimeStore {
    state: KernelRuntimeState,
}

impl SessionRuntimeStore {
    /// The submitting turn of a sudo command, captured when it is enqueued.
    pub fn sudo_binding(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<(String, String)> {
        self.state
            .with_kernel_command_authority(command, request)
            .sudo_binding()
    }

    pub fn with_external_command_authority(
        &self,
        authority: Option<(&str, &LocalDaemonRequest)>,
        sudo_binding: Option<(String, String)>,
    ) -> Self {
        Self::new(
            self.state
                .with_external_command_authority(authority)
                .with_sudo_binding(sudo_binding),
        )
    }

    pub fn authorize_external_access(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.state
            .authorize_external_request(id, request)
            .map(|_| ())
    }

    pub fn bind_room_environment_slice(
        &self,
        request: crate::local::BindRoomEnvironmentSliceRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        (
            self.state
                .bind_room_environment_slice(request, &caller_user_id)
                .map(|binding| LocalDaemonResponse::RoomEnvironmentSlice {
                    binding: Some(binding),
                }),
            None,
        )
    }
    pub fn authorize_room_provider_epoch(
        &self,
        actor: Option<&str>,
        run: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.state.authorize_room_provider_epoch(actor, run)
    }

    pub fn with_interaction_answerer(
        &self,
        caller: &crate::runtime::command::KernelCaller,
        forwarded_assistant_origin: Option<String>,
    ) -> Self {
        let mut state = self.state.with_interaction_answerer(caller);
        state.forwarded_answering_assistant = forwarded_assistant_origin;
        Self::new(state)
    }

    pub(super) fn placements(&self) -> &super::placements::Placements {
        &self.state.placements
    }

    pub(super) fn borrow_origin(
        &self,
        room: &str,
        agent: Option<&str>,
        caller: &std::sync::Arc<()>,
    ) -> Result<super::placements::BorrowOrigin, DaemonError> {
        let turn = match agent {
            Some(id) => {
                let parent = self.state.owned.agent_store.get_agent(id)?;
                let room = parent.session_id();
                self.state
                    .running_agent_message_sender_prompt(room, id)?
                    .map(|prompt| (room.to_owned(), id.to_owned(), prompt))
            }
            None => None,
        };
        Ok(super::placements::BorrowOrigin {
            focus_generation: self
                .state
                .owned
                .session_store
                .read()
                .active_focus_generation(room),
            caller: std::sync::Arc::downgrade(caller),
            turn,
        })
    }

    pub(super) fn with_borrow_origin(
        &self,
        origin: Option<super::placements::BorrowOrigin>,
    ) -> Self {
        let mut state = self.state.clone();
        state.borrow_origin = origin;
        Self::new(state)
    }

    pub fn with_room_request_origin(
        &self,
        actor: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Self {
        Self::new(self.state.with_room_request_origin(actor, request))
    }

    pub fn with_room_provider_origin(&self, actor: Option<&str>, run: Option<&str>) -> Self {
        Self::new(self.state.with_room_provider_origin(actor, run))
    }

    pub fn new(state: KernelRuntimeState) -> Self {
        Self { state }
    }

    pub async fn resolve_session_ref_id_for_delete(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<String, DaemonError> {
        self.state
            .resolve_session_ref_id_for_delete(session_ref, workspace_id)
            .await
    }

    pub async fn attachment_session_id(&self, attachment_id: &str) -> Result<String, DaemonError> {
        self.state.attachment_session_id(attachment_id).await
    }

    pub async fn start_room_environment(
        &self,
        request: StartRoomEnvironmentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self
            .state
            .ensure_room_control(&request.session_id, &caller_user_id)
        {
            return (Err(error), None);
        }
        let viewport = match self.state.room_environment_snapshot(&request.session_id) {
            Ok(environment) => Ok(environment.viewport),
            Err(crate::session::EnvironmentError::EnvironmentNotFound { .. }) => {
                crate::session::CanonicalViewport::new(
                    request.viewport.css_width,
                    request.viewport.css_height,
                    request.viewport.device_scale_factor,
                    request.viewport.desktop_pixel_width,
                    request.viewport.desktop_pixel_height,
                )
                .map(crate::session::CanonicalViewport::snapped_to_native_desktop)
            }
            Err(error) => Err(error),
        }
        .map_err(|error| room_environment_control_error("environment.start", error));
        let result = match viewport {
            Ok(viewport) => self
                .state
                .start_room_environment(&request.session_id, viewport)
                .map_err(|error| room_environment_control_error("environment.start", error)),
            Err(error) => Err(error),
        };
        let result = match result {
            Ok(_) => self
                .state
                .finish_room_environment_controller_start(&request.session_id, "environment.start")
                .await
                .and_then(|_| {
                    self.state
                        .reconcile_room_environment_actors(
                            &request.session_id,
                            Some(&caller_user_id),
                        )
                        .map_err(|error| room_environment_control_error("environment.start", error))
                })
                .map(|environment| LocalDaemonResponse::RoomEnvironmentUpdated { environment }),
            Err(error) => Err(error),
        };
        (result, None)
    }

    pub async fn stop_room_environment(
        &self,
        request: StopRoomEnvironmentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self
            .state
            .ensure_room_control(&request.session_id, &caller_user_id)
        {
            return (Err(error), None);
        }
        let result = if self
            .state
            .browser_controller_enabled_for_room(&request.session_id)
        {
            self.state
                .stop_managed_room_environment_runtime(&request.session_id)
                .await
        } else {
            self.state
                .stop_room_environment(&request.session_id)
                .map_err(|error| room_environment_control_error("environment.stop", error))
        }
        .map(|environment| LocalDaemonResponse::RoomEnvironmentUpdated { environment });
        (result, None)
    }

    pub async fn retry_room_environment(
        &self,
        request: RetryRoomEnvironmentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self
            .state
            .ensure_room_control(&request.session_id, &caller_user_id)
        {
            return (Err(error), None);
        }
        let result = self
            .state
            .retry_room_environment(&request.session_id)
            .map_err(|error| room_environment_control_error("environment.retry", error));
        let result = match result {
            Ok(_) => self
                .state
                .finish_room_environment_controller_start(&request.session_id, "environment.retry")
                .await
                .map(|environment| LocalDaemonResponse::RoomEnvironmentUpdated { environment }),
            Err(error) => Err(error),
        };
        (result, None)
    }

    /// The flag is kept first, then the Room browser applies it; a failed
    /// apply is reported and the next reconcile applies the kept flag.
    pub async fn set_room_browser_bar(
        &self,
        request: SetRoomBrowserBarRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = match self.state.set_room_browser_bar_visible_as_actor(
            &request.session_id,
            actor,
            request.visible,
        ) {
            Ok(_)
                if self
                    .state
                    .browser_controller_enabled_for_room(&request.session_id) =>
            {
                self.state
                    .reconcile_browser_controller_environment(&request.session_id)
                    .await
            }
            Ok(environment) => Ok(environment),
            Err(error) => Err(room_environment_control_error(
                "environment.browser_bar.set",
                error,
            )),
        };
        (
            result.map(|environment| LocalDaemonResponse::RoomEnvironmentUpdated { environment }),
            None,
        )
    }

    pub async fn update_room_environment_viewport(
        &self,
        request: UpdateRoomEnvironmentViewportRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let viewport = crate::session::CanonicalViewport::new(
            request.viewport.css_width,
            request.viewport.css_height,
            request.viewport.device_scale_factor,
            request.viewport.desktop_pixel_width,
            request.viewport.desktop_pixel_height,
        )
        .map(crate::session::CanonicalViewport::snapped_to_native_desktop)
        .map_err(|error| room_environment_control_error("environment.viewport.update", error));
        let result = async {
            let viewport = viewport?;
            let actor = crate::session::EnvironmentActor::new(
                crate::session::human_environment_actor_id(&caller_user_id),
                crate::session::EnvironmentActorKind::Human,
                crate::session::human_environment_actor_label(&caller_user_id),
            );
            // Preview validates the owner and revision without publishing a
            // new viewport or clearing pointers before physical application.
            let preview = self
                .state
                .preview_update_room_environment_viewport_as_actor(
                    &request.session_id,
                    actor.clone(),
                    request.expected_revision,
                    viewport.clone(),
                )
                .map_err(|error| {
                    room_environment_control_error("environment.viewport.update", error)
                })?;
            let controlled = self
                .state
                .browser_controller_enabled_for_room(&request.session_id);
            let reconciliation = if controlled {
                match self
                    .state
                    .apply_browser_controller_viewport(&request.session_id, &preview)
                    .await
                {
                    Ok(reconciliation) => Some(reconciliation),
                    Err(error) => {
                        // Physical failures roll back locally; this also restores
                        // CDP metrics after a later browser-layout failure.
                        let _ = self
                            .state
                            .restore_browser_controller_viewport(&request.session_id)
                            .await;
                        return Err(error);
                    }
                }
            } else {
                None
            };
            if let Some(reconciliation) = reconciliation {
                if let Err(error) = self
                    .state
                    .observe_browser_controller_reconciliation(&request.session_id, reconciliation)
                {
                    let _ = self
                        .state
                        .restore_browser_controller_viewport(&request.session_id)
                        .await;
                    return Err(error);
                }
                if let Err(error) = self.state.update_room_environment_component_health(
                    &request.session_id,
                    crate::session::EnvironmentComponent::Browser,
                    crate::session::EnvironmentComponentHealthState::Ready,
                    None,
                ) {
                    let _ = self
                        .state
                        .restore_browser_controller_viewport(&request.session_id)
                        .await;
                    return Err(room_environment_control_error(
                        "environment.viewport.update",
                        error,
                    ));
                }
            }
            let environment = match self.state.update_room_environment_viewport_as_actor(
                &request.session_id,
                actor,
                request.expected_revision,
                viewport,
            ) {
                Ok(environment) => environment,
                Err(error) => {
                    if controlled {
                        let _ = self
                            .state
                            .restore_browser_controller_viewport(&request.session_id)
                            .await;
                    }
                    return Err(room_environment_control_error(
                        "environment.viewport.update",
                        error,
                    ));
                }
            };
            Ok(LocalDaemonResponse::RoomEnvironmentUpdated { environment })
        }
        .await;

        (result, None)
    }

    pub async fn update_room_environment_pointer(
        &self,
        request: UpdateRoomEnvironmentPointerRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let position = request
            .pointer
            .map(|pointer| crate::session::EnvironmentPointerPosition {
                x: pointer.x,
                y: pointer.y,
            });
        let result = self
            .state
            .update_room_environment_pointer_as_actor(
                &request.session_id,
                actor,
                request.runtime_generation,
                request.viewport_revision,
                position,
            )
            .map_err(|error| room_environment_control_error("environment.pointer.update", error))
            .map(|environment| LocalDaemonResponse::RoomEnvironmentUpdated { environment });
        (result, None)
    }

    pub async fn request_room_environment_input_takeover(
        &self,
        request: RequestRoomEnvironmentInputTakeoverRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = self
            .state
            .request_room_environment_takeover_as_actor(&request.session_id, actor, request.target)
            .map(
                |(outcome, environment)| LocalDaemonResponse::RoomEnvironmentTakeoverUpdated {
                    outcome,
                    environment,
                },
            )
            .map_err(|error| room_environment_control_error("environment.input.takeover", error));
        (result, None)
    }

    pub async fn release_room_environment_input(
        &self,
        request: ReleaseRoomEnvironmentInputRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor_id = crate::session::human_environment_actor_id(&caller_user_id);
        let result = self
            .state
            .release_room_environment_input(&request.session_id, &actor_id, &request.target)
            .map(|environment| LocalDaemonResponse::RoomEnvironmentInputReleased { environment })
            .map_err(|error| room_environment_control_error("environment.input.release", error));
        (result, None)
    }

    pub async fn cancel_room_environment_action(
        &self,
        request: CancelRoomEnvironmentActionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = self
            .state
            .cancel_room_environment_action_as_actor(&request.session_id, actor, &request.action_id)
            .map(|(outcome, environment)| {
                LocalDaemonResponse::RoomEnvironmentActionCancellationUpdated {
                    outcome,
                    environment,
                }
            })
            .map_err(|error| room_environment_control_error("environment.action.cancel", error));
        (result, None)
    }

    pub async fn submit_room_environment_action(
        &self,
        request: SubmitRoomEnvironmentActionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = self
            .state
            .execute_human_room_environment_action(request, actor)
            .await
            .map(
                |(action_id, environment)| LocalDaemonResponse::RoomEnvironmentActionSubmitted {
                    action_id,
                    environment,
                },
            );
        (result, None)
    }

    pub async fn submit_room_environment_browser_action(
        &self,
        request: SubmitRoomEnvironmentBrowserActionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = self
            .state
            .execute_human_room_environment_browser_action(request, actor)
            .await
            .map(
                |(action_id, environment)| LocalDaemonResponse::RoomEnvironmentActionSubmitted {
                    action_id,
                    environment,
                },
            );
        (result, None)
    }

    pub async fn read_room_environment_clipboard(
        &self,
        request: ReadRoomEnvironmentClipboardRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let actor = crate::session::EnvironmentActor::new(
            crate::session::human_environment_actor_id(&caller_user_id),
            crate::session::EnvironmentActorKind::Human,
            crate::session::human_environment_actor_label(&caller_user_id),
        );
        let result = self
            .state
            .read_human_room_environment_clipboard(request, actor)
            .await
            .map(|content| LocalDaemonResponse::RoomEnvironmentClipboardRead { content });
        (result, None)
    }

    pub fn authorize_room_agent_request(
        &self,
        actor_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.state.authorize_room_agent_request(actor_id, request)
    }

    /// Cross-Room spawn, deletion, Room creation and Room deletion enter the destination command queue.
    /// The Room fence below checks the ownership and parent edge before either mutation.
    pub async fn verify_metaagent_caller(
        &self,
        session_id: &str,
        metaagent_id: &str,
        caller_user_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<String, DaemonError> {
        let Some(agent) = self.state.list_agents().into_iter().find(|agent| {
            agent.id() == metaagent_id
                && (agent.is_metaagent() || self.state.room_agent_tools_enabled())
                && if agent.session_id() == session_id {
                    agent.owner_user_id() == caller_user_id
                } else {
                    // Room admission below judges these operations on another Room's agents
                    // with the same ownership checks as operations in the caller's Room.
                    self.state.room_agent_tools_enabled()
                        && matches!(
                            request,
                            LocalDaemonRequest::SpawnAgent(_)
                                | LocalDaemonRequest::DestroyAgent(_)
                                | LocalDaemonRequest::DeleteFinishedAgents(_)
                                | LocalDaemonRequest::UpdateAgentConfig(_)
                                | LocalDaemonRequest::AliasAgent(_)
                                | LocalDaemonRequest::UpdateAgentProfile(_)
                                | LocalDaemonRequest::UpdateAgentSubstitutes(_)
                                | LocalDaemonRequest::CreateSession(_)
                                | LocalDaemonRequest::DeleteSession(_)
                        )
                        && self.state.same_owner(agent.owner_user_id(), caller_user_id)
                }
        }) else {
            return Err(DaemonError::LocalTransport {
                operation: "dispatch session metaagent command",
                message: format!(
                    "metaagent caller `{metaagent_id}` is not an owned metaagent in session `{session_id}`"
                ),
            });
        };
        if agent.session_id() != session_id {
            self.state
                .authorize_room_agent_request(agent.id(), request)?;
        }
        Ok(agent.id().to_string())
    }

    async fn with_session_projection_action_result(
        &self,
        result: Result<LocalDaemonResponse, DaemonError>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let projection_action = if let Ok(response) = result.as_ref() {
            if let Some(action) = session_response_projection_action(response) {
                Some(action)
            } else if let Some(session_id) = session_id_for_projection_refresh(&result) {
                self.state
                    .session_snapshot(&session_id)
                    .await
                    .ok()
                    .map(SessionProjectionAction::Update)
            } else {
                None
            }
        } else {
            None
        };
        (result, projection_action)
    }

    pub async fn create_session(
        &self,
        mut request: CreateSessionRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .create_session_response({
                request.created_by_agent_id = caller_metaagent_id;
                request.with_owner_user_id(caller_user_id)
            })
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn list_projects(
        &self,
        request: ListProjectsRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let projects = self
            .state
            .list_projects(&caller_user_id, request.include_archived)
            .await;
        (Ok(LocalDaemonResponse::ProjectsListed { projects }), None)
    }

    pub async fn set_room_pinned(
        &self,
        request: crate::local::SetRoomPinnedRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        match self
            .state
            .set_room_pinned(&request.session_id, request.pinned, &caller_user_id)
            .await
        {
            Ok(session) => (
                Ok(LocalDaemonResponse::RoomPinned {
                    session: session.clone(),
                }),
                Some(SessionProjectionAction::Update(session)),
            ),
            Err(error) => (Err(error), None),
        }
    }

    pub async fn set_project_pinned(
        &self,
        request: crate::local::SetProjectPinnedRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .set_project_pinned(&request.project_id, request.pinned, &caller_user_id)
            .await
            .map(|project| LocalDaemonResponse::ProjectPinned { project });
        (result, None)
    }

    pub async fn create_project(
        &self,
        request: crate::local::CreateProjectRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .create_project(request.name, &caller_user_id)
            .await
            .map(|project| LocalDaemonResponse::ProjectCreated { project });
        (result, None)
    }

    pub async fn rename_project(
        &self,
        request: RenameProjectRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .rename_project(&request.project_id, request.name, &caller_user_id)
            .await
            .map(|project| LocalDaemonResponse::ProjectRenamed { project });
        (result, None)
    }

    pub async fn update_project_workspaces(
        &self,
        request: UpdateProjectWorkspacesRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .update_project_workspaces(&request.project_id, request.workspace_ids, &caller_user_id)
            .await
            .map(|project| LocalDaemonResponse::ProjectWorkspacesUpdated { project });
        (result, None)
    }

    pub async fn archive_project(
        &self,
        request: ArchiveProjectRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .archive_project(&request.project_id, &caller_user_id)
            .await
            .map(|(project, sessions)| LocalDaemonResponse::ProjectArchived { project, sessions });
        (result, None)
    }

    pub async fn delete_project(
        &self,
        request: DeleteProjectRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .delete_project(&request.project_id, &caller_user_id)
            .await
            .map(|(project, sessions)| LocalDaemonResponse::ProjectDeleted { project, sessions });
        (result, None)
    }

    pub async fn restore_project(
        &self,
        request: RestoreProjectRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .restore_project(&request.project_id, &caller_user_id)
            .await
            .map(|(project, sessions)| LocalDaemonResponse::ProjectRestored { project, sessions });
        (result, None)
    }

    pub async fn restore_session(
        &self,
        request: RestoreSessionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .restore_session(&request.session_id, &caller_user_id)
            .await
            .map(|session| LocalDaemonResponse::SessionRestored { session });
        (result, None)
    }

    pub async fn attach_to_session(
        &self,
        request: AttachToSessionRequest,
        caller_user_id: String,
        terminal_caller: bool,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        // An attachment belongs to the room member the caller is, so its projections show the
        // caller what that member may see.
        let member_user_id = self
            .state
            .room_member_user_id(&request.session_id, &caller_user_id);
        let attach_request = crate::attachment::AttachRequest::for_user(
            request.session_id,
            request.client_id,
            request.capability_level,
            member_user_id,
        );
        let result = self
            .state
            .attach_for_caller(attach_request, terminal_caller)
            .await
            .map(|attachment| {
                self.state
                    .maybe_prewarm_assistant_session(attachment.session_id());
                LocalDaemonResponse::SessionAttached { attachment }
            });
        self.with_session_projection_action_result(result).await
    }

    pub async fn detach_from_session(
        &self,
        request: DetachFromSessionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self
            .ensure_attachment_owner(&request.attachment_id, &caller_user_id)
            .await
        {
            return (Err(error), None);
        }
        let result = self
            .state
            .detach_attachment(&request.attachment_id)
            .map(|attachment| LocalDaemonResponse::SessionDetached { attachment });
        (result, None)
    }

    pub async fn finish_attachment_detach(
        &self,
        attachment: &crate::attachment::RuntimeAttachment,
    ) -> Result<(), DaemonError> {
        self.state.refresh_kernel_browser_audience(attachment).await
    }

    /// MP-08 / MP-11: an attachment is one member's client, so only who acts for that member
    /// detaches it.
    async fn ensure_attachment_owner(
        &self,
        attachment_id: &str,
        caller_user_id: &str,
    ) -> Result<(), DaemonError> {
        let session_id = self.state.attachment_session_id(attachment_id).await?;
        let owner_user_id = self.state.attachment_owner_user_id(attachment_id).await?;
        if self
            .state
            .acts_for_owner(&session_id, caller_user_id, &owner_user_id)
        {
            return Ok(());
        }
        Err(DaemonError::OwnershipAccessDenied {
            user_id: caller_user_id.to_string(),
            owner_user_id,
            resource: format!("attachment `{attachment_id}`"),
            operation: "detach from session",
        })
    }

    pub async fn focus_agent(
        &self,
        request: FocusAgentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .focus_agent(&request.session_id, &request.agent_id, &caller_user_id)
            .await
            .map_err(|error| match error {
                DaemonError::AgentNotFound { agent_id } => DaemonError::AgentNotInSession {
                    session_id: request.session_id.clone(),
                    agent_id,
                },
                error => error,
            })
            .map(|agent| LocalDaemonResponse::AgentFocused { agent });
        self.with_session_projection_action_result(result).await
    }

    pub async fn acknowledge_agent_output_seen(
        &self,
        request: AcknowledgeAgentOutputSeenRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        let agent_id = request.agent_id.clone();
        match self
            .state
            .acknowledge_agent_output_seen(&request.session_id, &request.agent_id, &caller_user_id)
            .await
        {
            Ok(ack) => {
                let response = LocalDaemonResponse::AgentOutputSeenAcknowledged {
                    session_id,
                    agent_id,
                };
                let projection_action = ack
                    .changed
                    .then_some(SessionProjectionAction::Update(ack.session));
                (Ok(response), projection_action)
            }
            Err(DaemonError::AgentNotFound { agent_id }) => (
                Err(DaemonError::AgentNotInSession {
                    session_id,
                    agent_id,
                }),
                None,
            ),
            Err(error) => (Err(error), None),
        }
    }

    pub async fn cycle_agent_focus(
        &self,
        request: CycleAgentFocusRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .cycle_agent_focus(&request.session_id, &caller_user_id)
            .await
            .map(|agent| LocalDaemonResponse::AgentFocusCycled { agent });
        self.with_session_projection_action_result(result).await
    }

    pub async fn update_session_config(
        &self,
        request: UpdateSessionConfigRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        if let Err(error) = self.state.ensure_room_control(&session_id, &caller_user_id) {
            return (Err(error), None);
        }
        let result = match self
            .state
            .update_session_config(
                &request.session_id,
                &request.attachment_id,
                request.values,
                request.requires_idle,
            )
            .await
        {
            Ok(config) => self
                .state
                .session_snapshot(&session_id)
                .await
                .map(|session| LocalDaemonResponse::SessionConfigUpdated { config, session }),
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn create_agent_trigger(
        &self,
        request: crate::local::CreateAgentTriggerRequest,
        caller_user_id: &str,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .create_agent_trigger(request, caller_user_id)
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn update_agent_trigger(
        &self,
        request: crate::local::UpdateAgentTriggerRequest,
        caller_user_id: &str,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .update_agent_trigger(request, caller_user_id)
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn invoke_agent_trigger(
        &self,
        request: crate::local::InvokeAgentTriggerRequest,
        caller_user_id: &str,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .invoke_agent_trigger(request, caller_user_id)
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn delete_agent_trigger(
        &self,
        request: crate::local::DeleteAgentTriggerRequest,
        caller_user_id: &str,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .delete_agent_trigger(request, caller_user_id)
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn resend_trigger_delivery(
        &self,
        request: crate::local::ResendTriggerDeliveryRequest,
        caller_user_id: &str,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .resend_trigger_delivery(request, caller_user_id)
            .await;
        self.with_session_projection_action_result(result).await
    }

    pub async fn respond_to_interaction(
        &self,
        request: RespondToInteractionRequest,
        owner_user_id: Option<String>,
        connection_class: Option<crate::local::KernelConnectionClass>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let RespondToInteractionRequest {
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            username,
            passkey,
            passkey_remember_minutes,
            files,
        } = request;
        let custom_reply = custom_reply.map(zeroize::Zeroizing::new);
        let username = username.map(zeroize::Zeroizing::new);
        let outcome = match self
            .state
            .answer_terminal_runtime_interaction_with_files_and_username(
                &session_id,
                &interaction_id,
                &choice_id,
                custom_reply.as_deref().map(String::as_str),
                username.as_deref().map(String::as_str),
                files.as_deref(),
                owner_user_id.as_deref(),
                passkey.as_ref(),
                passkey_remember_minutes,
                connection_class,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => return (Err(error), None),
        };
        // The Room state reaches every client through the projection and its events; the
        // reply only says what happened to this answer. `answer_terminal_runtime_interaction`
        // already refreshed the session projection, so avoid rebuilding a duplicate snapshot.
        (
            Ok(LocalDaemonResponse::InteractionResponded {
                interaction_id,
                choice_id,
                outcome,
            }),
            None,
        )
    }

    pub async fn alias_session(
        &self,
        request: AliasSessionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = async {
            self.state
                .ensure_room_control(&request.session_id, &caller_user_id)?;
            self.state
                .alias_session(&request.session_id, request.alias)
                .await
        }
        .await
        .map(|session| LocalDaemonResponse::SessionAliased { session });
        self.with_session_projection_action_result(result).await
    }

    pub async fn suggest_session_alias(
        &self,
        request: SuggestSessionAliasRequest,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let alias = self.state.suggest_session_alias(&request.workspace_id);
        (
            Ok(LocalDaemonResponse::SessionAliasSuggested {
                workspace_id: request.workspace_id,
                alias,
            }),
            None,
        )
    }

    pub async fn retry_room_setup(
        &self,
        request: RetryRoomSetupRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .retry_room_setup(&request.session_id, &caller_user_id)
            .await
            .map(|session| LocalDaemonResponse::RoomSetupUpdated { session });
        self.with_session_projection_action_result(result).await
    }

    pub async fn dismiss_room_setup(
        &self,
        request: DismissRoomSetupRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .dismiss_room_setup(&request.session_id, &caller_user_id)
            .map(|session| LocalDaemonResponse::RoomSetupUpdated { session });
        self.with_session_projection_action_result(result).await
    }

    pub async fn end_session(
        &self,
        request: EndSessionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = async {
            self.state
                .ensure_room_control(&request.session_id, &caller_user_id)?;
            self.state.end_session(&request.session_id).await
        }
        .await
        .map(|session| LocalDaemonResponse::SessionEnded { session });
        self.with_session_projection_action_result(result).await
    }

    async fn delete_controlled_session(
        &self,
        request: DeleteSessionRequest,
        caller_user_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session_id = self
            .state
            .resolve_session_ref_id_for_delete(
                &request.session_ref,
                request.workspace_id.as_deref(),
            )
            .await?;
        if self
            .state
            .owned
            .session_store
            .get_session(&session_id)
            .is_ok()
        {
            self.state
                .ensure_room_control(&session_id, caller_user_id)?;
            self.state.delete_session_id(&session_id).await
        } else {
            let Some((tombstone, agent_ids)) = self
                .state
                .owned
                .durable_state_store
                .deleted_session_tombstone(&session_id)?
            else {
                return Err(DaemonError::SessionNotFound { session_id });
            };
            if !self.state.acts_for_room_owner(&tombstone, caller_user_id) {
                return Err(DaemonError::SessionAccessDenied {
                    session_id,
                    user_id: caller_user_id.to_string(),
                });
            }
            self.state
                .purge_previously_deleted_session(&session_id, tombstone, &agent_ids)
                .await
        }
    }

    pub async fn delete_session(
        &self,
        request: DeleteSessionRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .delete_controlled_session(request, &caller_user_id)
            .await
            .map(|session| LocalDaemonResponse::SessionDeleted { session });
        self.with_session_projection_action_result(result).await
    }
    fn reconcile_room_environment_actors_if_started(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        match self
            .state
            .reconcile_room_environment_actors(session_id, None)
        {
            Ok(_) | Err(crate::session::EnvironmentError::EnvironmentNotFound { .. }) => Ok(()),
            Err(error) => Err(room_environment_control_error(
                "environment.actors.reconcile",
                error,
            )),
        }
    }
}

fn room_environment_control_error(
    operation: &'static str,
    error: crate::session::EnvironmentError,
) -> DaemonError {
    match error {
        crate::session::EnvironmentError::RoomNotFound { session_id } => {
            DaemonError::SessionNotFound { session_id }
        }
        other => DaemonError::LocalTransport {
            operation,
            message: format!("{}: {other:?}", other.code()),
        },
    }
}
